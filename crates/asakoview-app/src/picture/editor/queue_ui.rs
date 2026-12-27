//! 批量页的三栏各管一件事：输入顺序与结果、按当前文件重放的画面、整批共享的参数。
//! 顶栏始终保留执行/停止，只有右侧参数与左侧长列表各自滚动。
use super::*;
use gpui::{Stateful, uniform_list};
use queue::Command::*;
use ui::{Action, Action::Queue, Controls};

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn detail(key: &'static str, text: String, t: Theme) -> Stateful<Div> {
    div()
        .id(key)
        .min_w_0()
        .truncate()
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .child(text.clone())
        .tooltip(move |_, cx| cx.new(|_| Tip::text(text.clone())).into())
}

impl Controls<'_, '_> {
    pub(super) fn batch_editor(&self, view: &WorkspaceWindow, b: &Batch, w: &Window) -> Div {
        let Self { id, t, cx, e, .. } = *self;
        let width = f32::from(w.viewport_size().width);
        let scale = prefs(cx).ui_font_scale;
        let compact = width < 870. * scale;
        let files = if compact {
            (width * 0.26).clamp(165., 238.)
        } else {
            (256. * scale).clamp(230., 320.)
        };
        let panel = (275. * scale).clamp(240., 340.).min(width * 0.39);
        let mut bar = row()
            .flex_none()
            .h(px(48.))
            .px_3()
            .gap_1()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line);
        if view.modal == Modal::PictureText {
            bar = bar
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
                        .child(view.editor(tr("输入文字后按 Enter"), cx)),
                )
                .child(self.button(tr("取消"), Action::Text(false)))
                .child(self.button(tr("放置文字"), Action::Text(true)));
        } else {
            bar = bar
                .child(self.button(tr("返回看图"), Action::Back))
                .when(!compact, |r| {
                    r.child(line(t))
                        .child(icon("workspace", 17.).text_color(t.accent))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.accent)
                                .mr_2()
                                .child(tr("批量编辑")),
                        )
                });
            if let Some(p) = &e.progress {
                bar = bar
                    .child(
                        div().flex_1().min_w_0().truncate().mx_2().child(
                            b.items
                                .get(p.current)
                                .map(|i| name(&i.path))
                                .unwrap_or_default(),
                        ),
                    )
                    .child(mono(cx).text_size(ui_size(12.)).child(trf!(
                        "导出中  {} / {}",
                        p.done,
                        p.total
                    )))
                    .child(self.button(
                        if p.cancel {
                            tr("正在停止")
                        } else {
                            tr("停止批量")
                        },
                        Action::Cancel,
                    ));
            } else {
                bar = bar
                    .child(self.button(tr("撤销"), Action::Undo))
                    .child(self.button(tr("重做"), Action::Redo));
                let info = if e.rendering {
                    tr("正在准备预览…").into()
                } else if b.finished {
                    e.notice.clone()
                } else if b.plan.is_some() {
                    tr("正在检查输出…").into()
                } else if b.ready < b.count {
                    trf!("可处理 {} 张 · {} 张有问题", b.ready, b.count - b.ready)
                } else {
                    trf!("{} 步编辑 · 应用到 {} 张", e.history.ops.len(), b.count)
                };
                bar = bar
                    .child(detail("batch-summary", info, t).mx_2().flex_1())
                    .when(!b.finished, |r| {
                        r.child(self.button(
                            if b.options.overwrite {
                                tr("覆盖原图…")
                            } else {
                                tr("开始批量导出")
                            },
                            Action::Export,
                        ))
                    })
                    .when(b.finished && !b.locked(), |r| {
                        r.child(self.button(tr("重新预览"), Queue(Refresh)))
                    })
                    .when(b.finished && b.incomplete, |r| {
                        let label = if b.pending_rows().any(|(_, i)| i.result.is_none()) {
                            tr("重试未完成项")
                        } else {
                            tr("重试失败项")
                        };
                        r.child(self.button(label, Queue(Retry)).when(app(cx).test, |b| {
                            b.relative().child(view.probe_exact(smoke::BATCH_RETRY))
                        }))
                    });
            }
        }
        let mut right = col()
            .h_full()
            .flex_none()
            .w(px(panel))
            .bg(t.surface)
            .border_l_1()
            .border_color(t.line)
            .child(div().p_3().flex_none().child(self.pair([
                (tr("编辑与裁剪"), Queue(Page(false))),
                (tr("输出设置"), Queue(Page(true))),
            ])));
        let content = if b.output_page {
            self.settings(view, b)
        } else {
            col()
                .child(
                    div()
                        .text_size(ui_size(12.))
                        .mx_3()
                        .text_color(t.accent)
                        .child(tr("在预览上拖框裁剪，所有图片按比例应用。")),
                )
                .child(self.tools())
        };
        right = right.child(
            div()
                .id(("batch-tools", id))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(content),
        );
        let mut body = col().w_full().flex_1().min_h_0().child(bar);
        if let Some(p) = &e.progress {
            body = body.child(
                div().h(px(4.)).w_full().bg(t.soft).flex_none().child(
                    div()
                        .h_full()
                        .w(gpui::relative(p.done as f32 / p.total as f32))
                        .bg(t.accent),
                ),
            );
        }
        body.child(
            row()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.files(b, files))
                .child(self.center(view, b, compact))
                .child(right),
        )
    }

    fn name_button(&self, field: NameField, apply: bool) -> Stateful<Div> {
        let Self { cx, t, id, .. } = *self;
        let label = if apply { tr("应用") } else { tr("取消") };
        row()
            .id((label, id))
            .h(px(29.))
            .px_3()
            .rounded_md()
            .cursor_pointer()
            .text_size(ui_size(12.))
            .bg(if apply { t.accent } else { t.chrome })
            .hover(move |s| {
                s.bg(if apply {
                    mix(t.accent, t.ink, 0.12)
                } else {
                    t.soft
                })
            })
            .active(move |s| {
                s.bg(if apply {
                    mix(t.accent, t.ink, 0.26)
                } else {
                    t.line
                })
            })
            .text_color(if apply { t.elevated } else { t.ink })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if apply {
                    this.apply_name(id, field, cx)
                } else {
                    this.modal = Modal::None;
                    cx.notify();
                }
            }))
    }

    fn files(&self, b: &Batch, width: f32) -> Div {
        let Self { id, t, cx, .. } = *self;
        let compact = width < 220.;
        let list = uniform_list(
            ("batch-files", id),
            b.items.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                if compact {
                    // 窄列不挂载封面，连已经排队等重槽的请求也一起撤销。
                    if let Some(b) = pic_mut(cx, id).editor.batch.as_mut() {
                        b.loading = None;
                    }
                } else {
                    queue::thumbnails(id, range.clone(), cx);
                }
                range
                    .map(|i| {
                        let e = &pic(cx, id).editor;
                        let b = e.batch.as_ref().unwrap();
                        let item = &b.items[i];
                        let selected = b.focus == Some(i);
                        let working = e.progress.as_ref().is_some_and(|p| p.current == i);
                        let out = if !item.checked {
                            tr("不导出").into()
                        } else if b.plan.is_some() {
                            tr("正在检查输出…").to_string()
                        } else if let Some(error) = item.error() {
                            format!("!  {error}")
                        } else if let Ok(target) = &item.target {
                            let mark = if item.saved() {
                                "✓"
                            } else if working {
                                "…"
                            } else if b.options.overwrite {
                                "↻"
                            } else {
                                "→"
                            };
                            format!("{mark}  {}", name(&target.path))
                        } else {
                            String::new()
                        };
                        let mut tip = item.path.display().to_string();
                        if item.checked && b.plan.is_none() {
                            tip.push('\n');
                            if let Some(error) = item.error() {
                                tip.push_str(error);
                            } else if let Ok(target) = &item.target {
                                tip.push_str(&target.path.display().to_string());
                            }
                        }
                        let mut thumb = row()
                            .size(px(if compact { 32. } else { 44. }))
                            .flex_none()
                            .rounded_md()
                            .overflow_hidden()
                            .justify_center()
                            .bg(t.chrome);
                        thumb = if let Some(Some(img)) = b.thumbs.get(&item.path) {
                            thumb.child(
                                gpui::img(img.clone())
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Contain),
                            )
                        } else {
                            thumb.child(icon("picture", 17.).text_color(t.muted))
                        };
                        let accent = if item.checked && b.plan.is_none() && item.error().is_some() {
                            rgb(0xcb5746)
                        } else if selected || working || item.saved() {
                            t.accent
                        } else {
                            t.muted
                        };
                        row()
                            .id(("batch-row", i))
                            .on_mouse_down(
                                MouseButton::Right,
                                WorkspaceWindow::popup_row(
                                    overlays::context::Source::Batch,
                                    item.path.clone(),
                                    item.target
                                        .as_ref()
                                        .ok()
                                        .filter(|_| item.saved())
                                        .map(|target| target.path.clone()),
                                    cx,
                                ),
                            )
                            .h(px(68. * prefs(cx).ui_font_scale.max(1.)))
                            .w_full()
                            .border_l_2()
                            .border_color(if selected { t.accent } else { t.surface })
                            .bg(if selected { t.soft } else { t.surface })
                            .px_2()
                            .gap_2()
                            .cursor_pointer()
                            .hover(move |r| r.bg(if selected { t.soft } else { t.chrome }))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .child(
                                row()
                                    .id(("batch-check", i))
                                    .hover(move |s| s.bg(t.soft))
                                    .active(move |s| s.bg(t.line))
                                    .h_full()
                                    .w(px(22.))
                                    .flex_none()
                                    .justify_center()
                                    .child(
                                        row()
                                            .size(px(16.))
                                            .rounded(px(4.))
                                            .justify_center()
                                            .border_1()
                                            .border_color(if item.checked {
                                                t.accent
                                            } else {
                                                t.muted
                                            })
                                            .bg(if item.checked { t.accent } else { t.surface })
                                            .text_color(t.elevated)
                                            .text_size(px(12.))
                                            .when(item.checked, |d| d.child("✓")),
                                    )
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui::ClickEvent, w, cx| {
                                            cx.stop_propagation();
                                            this.queue_action(
                                                id,
                                                Check(i, ev.modifiers().shift),
                                                w,
                                                cx,
                                            );
                                        },
                                    )),
                            )
                            .when(!compact, |r| r.child(thumb))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(ui_size(13.))
                                            .when(selected, |r| r.font_weight(FontWeight::SEMIBOLD))
                                            .child(name(&item.path)),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(ui_size(12.))
                                            .text_color(accent)
                                            .child(out),
                                    ),
                            )
                            .when(!b.locked() && e.progress.is_none(), |r| {
                                r.child(
                                    row()
                                        .id(("batch-remove", i))
                                        .size(px(21.))
                                        .flex_none()
                                        .justify_center()
                                        .rounded_md()
                                        .text_color(t.muted)
                                        .hover(move |d| d.bg(t.line))
                                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                        .child("×")
                                        .tooltip(|_, cx| {
                                            cx.new(|_| Tip::text(tr("仅从列表移除").into())).into()
                                        })
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            cx.stop_propagation();
                                            this.queue_action(id, Remove(Some(i)), w, cx);
                                        })),
                                )
                            })
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, w, cx| {
                                if ev.modifiers().shift {
                                    this.queue_action(id, Check(i, true), w, cx);
                                } else {
                                    if let Some(b) = &mut pic_mut(cx, id).editor.batch {
                                        b.anchor = Some((i, true));
                                    }
                                    this.focus_item(id, i, cx);
                                }
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&b.list)
        .flex_1()
        .min_h_0()
        .w_full();
        col()
            .h_full()
            .w(px(width))
            .flex_none()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .child(
                row()
                    .h(px(52.))
                    .px_3()
                    .justify_between()
                    .flex_none()
                    .child(
                        div()
                            .text_size(ui_size(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("待处理文件"))
                            .id(("batch-tip", id))
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    Tip::text(
                                        tr("勾选第一张，按住 Shift 点击最后一张可连续勾选或取消")
                                            .into(),
                                    )
                                })
                                .into()
                            }),
                    )
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .px_2()
                            .rounded_md()
                            .bg(t.soft)
                            .text_color(t.accent)
                            .child(format!("{}/{}", b.count, b.items.len())),
                    ),
            )
            .child(div().px_2().pb_2().flex_none().child(self.pair([
                (
                    if b.count > 0 && b.count == b.items.len() {
                        tr("全不选")
                    } else {
                        tr("全选")
                    },
                    Queue(Select(Some(b.count != b.items.len()))),
                ),
                (tr("反选"), Queue(Select(None))),
            ])))
            .when(b.items.is_empty(), |c| {
                c.child(
                    div()
                        .p_3()
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .child(tr("拖入图片开始批量编辑")),
                )
            })
            .child(list)
            .child(
                col()
                    .p_2()
                    .flex_none()
                    .gap_1()
                    .border_t_1()
                    .border_color(t.line)
                    .child(self.pair([
                        (tr("添加文件"), Action::ChooseBatch),
                        (tr("重新选择…"), Queue(Reselect)),
                    ]))
                    .child(
                        self.button(tr("移除勾选项"), Queue(Remove(None)))
                            .tooltip(|_, cx| {
                                cx.new(|_| Tip::action(tr("仅从列表移除|Delete"))).into()
                            }),
                    ),
            )
    }

    fn center(&self, view: &WorkspaceWindow, b: &Batch, compact: bool) -> Div {
        let Self { id, t, cx, e, .. } = *self;
        let current = b.current();
        let title = if b.items.is_empty() && e.preview.is_none() {
            tr("批量编辑").into()
        } else {
            current.map_or_else(|| tr("样板 · 不导出").to_string(), |i| name(&i.path))
        };
        let mut top = row().h(px(52.)).px_3().flex_none().gap_2().child(
            div()
                .truncate()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        if !e.history.ops.is_empty() && !b.locked() {
            top = top.child(self.button(
                if e.original() {
                    tr("看效果")
                } else {
                    tr("对比原图")
                },
                Queue(Compare),
            ));
        }
        if !b.locked() {
            top = top.child(self.button(
                if Proof.selected(e) {
                    tr("返回编辑")
                } else {
                    tr("成片预览")
                },
                Queue(Proof),
            ));
        }
        let mut center = col().flex_1().min_w_0().h_full().child(top);
        if let (Some(p), Some(mut dims)) = (&e.preview, e.size()) {
            if e.tool == Tool::Crop {
                dims = e.stage.crop_size(dims);
            }
            let original = p.original_size;
            let mut sizes = format!("{} × {}", dims.0, dims.1);
            if e.original() {
                sizes = format!("{} × {}", original.0, original.1);
            } else if original != dims && !compact {
                sizes = format!("{} × {}  →  {sizes}", original.0, original.1);
            }
            let bytes = e.comparison.as_ref().and_then(|c| c.bytes);
            let size = bytes.map(|n| {
                if n >= 1_000_000 {
                    format!("{:.2} MB", n as f64 / 1e6)
                } else {
                    format!("{:.1} KB", n as f64 / 1e3)
                }
            });
            center = center.child(view.edit_stage(id, cx)).child(
                row()
                    .flex_none()
                    .h(px(42.))
                    .px_3()
                    .gap_2()
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .truncate()
                            .flex_1()
                            .min_w_0()
                            .child(sizes),
                    )
                    .when_some(size, |r, s| {
                        r.child(
                            mono(cx)
                                .text_size(ui_size(12.))
                                .text_color(t.accent)
                                .child(s),
                        )
                    })
                    .when(!compact && e.comparison.is_none() && !b.locked(), |r| {
                        r.child(
                            div()
                                .text_size(ui_size(12.))
                                .text_color(t.muted)
                                .child(e.tool.hint()),
                        )
                    })
                    .child(self.button(tr("适应"), Action::Fit)),
            );
        } else if b.items.is_empty() && !e.rendering && e.notice.is_empty() {
            center = center.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .text_color(t.muted)
                    .child(icon("picture", 34.).text_color(t.accent))
                    .child(tr("拖入图片开始批量编辑"))
                    .child(self.button(tr("选择图片…"), Action::ChooseBatch)),
            );
        } else {
            center = center.child(
                row()
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .justify_center()
                    .text_color(t.muted)
                    .child(if e.rendering {
                        tr("正在准备编辑预览…").into()
                    } else {
                        e.notice.clone()
                    }),
            );
        }
        let preview = if b.plan.is_some() {
            tr("正在检查输出…").to_string()
        } else if let Some(i) = current {
            if !i.checked {
                tr("不导出").to_string()
            } else if let Some(err) = i.error() {
                err.to_string()
            } else {
                i.target
                    .as_ref()
                    .map(|t| t.path.display().to_string())
                    .unwrap_or_default()
            }
        } else {
            tr("点左侧文件查看输出效果").into()
        };
        center.child(
            row()
                .flex_none()
                .h(px(43.))
                .gap_2()
                .bg(t.chrome)
                .px_3()
                .child(icon("open", 15.).text_color(t.accent))
                .child(detail("planned-file", preview, t).flex_1())
                .when(current.is_some_and(batch::Item::saved), |r| {
                    r.child(self.button(tr("定位文件"), Queue(Reveal)))
                }),
        )
    }

    fn settings(&self, view: &WorkspaceWindow, b: &Batch) -> Div {
        let Self { t, cx, id, .. } = *self;
        let o = &b.options;
        let mut panel = col()
            .w_full()
            .px_3()
            .pb_3()
            .gap(px(7.))
            .text_size(ui_size(12.))
            .child(self.heading(tr("输出位置")))
            .child(self.pair([
                (tr("原图文件夹"), Queue(Source)),
                (tr("选择文件夹…"), Queue(Folder)),
            ]));
        let field = NameField::Folder;
        let active = view.modal == Modal::BatchName(field);
        let mut input = row()
            .id(("batch-folder", id))
            .h(px(32.))
            .px_2()
            .gap_1()
            .rounded_md()
            .bg(t.elevated)
            .border_1()
            .border_color(if active { t.accent } else { t.line });
        if active {
            input = input.child(view.editor(tr("粘贴文件夹路径"), cx));
            panel = panel.child(input).child(
                row()
                    .justify_end()
                    .gap_1()
                    .child(self.name_button(field, false))
                    .child(self.name_button(field, true)),
            );
        } else if !o.overwrite {
            let value = o.folder.as_ref().map_or_else(
                || tr("粘贴文件夹路径").to_owned(),
                |p| p.display().to_string(),
            );
            input = input
                .child(icon("open", 15.).text_color(t.muted))
                .child(detail("target-dir", value, t).flex_1());
            if Name(field).enabled(self.e, self.typing) {
                input =
                    input
                        .cursor_text()
                        .hover(move |r| r.border_color(t.accent))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.queue_action(id, Name(field), w, cx)
                        }));
            }
            panel = panel.child(input);
            if b.folder_error {
                panel = panel.child(
                    div()
                        .text_color(rgb(0xcb5746))
                        .child(tr("文件夹不存在或不可访问")),
                );
            }
        }
        panel = panel.child(self.button(tr("直接覆盖原图"), Queue(Overwrite)));
        if o.overwrite {
            return panel
                .child(div().text_color(t.muted).child(tr(
                    "保留文件名和格式。仅可覆盖静态 PNG、JPEG、WebP、BMP，元数据会丢失。",
                )))
                .child(self.quality(true));
        }
        panel = panel
            .child(self.heading(tr("批量重命名")))
            .child(self.pair([
                (tr("原文件名"), Queue(Sequence(false))),
                (tr("连续编号"), Queue(Sequence(true))),
            ]));
        for (field, label) in [
            (NameField::Start, tr("起始编号")),
            (NameField::Prefix, tr("前缀")),
            (NameField::Base, tr("文件名")),
            (NameField::Suffix, tr("后缀")),
        ] {
            if (field == NameField::Start && !o.sequence)
                || (field == NameField::Base && o.sequence)
            {
                continue;
            }
            if view.modal == Modal::BatchName(field) {
                panel = panel
                    .child(
                        row()
                            .h(px(32.))
                            .px_2()
                            .gap_2()
                            .rounded_md()
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.accent)
                            .child(label)
                            .child(view.editor(tr("留空可清除"), cx)),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap_1()
                            .child(self.name_button(field, false))
                            .child(self.name_button(field, true)),
                    );
                continue;
            }
            let value = o.text(field);
            let enabled = Name(field).enabled(self.e, self.typing);
            let mut line = row()
                .id((label, id))
                .h(px(31.))
                .gap_2()
                .px_2()
                .rounded_md()
                .bg(t.elevated)
                .border_1()
                .border_color(t.line)
                .child(div().text_color(t.muted).child(label))
                .child(div().flex_1().min_w_0().truncate().child(
                    if field == NameField::Base && value.is_empty() {
                        tr("原文件名").into()
                    } else if value.is_empty() {
                        tr("无").to_string()
                    } else {
                        value
                    },
                ))
                .child(icon("ink", 13.).text_color(t.accent));
            if enabled {
                line =
                    line.cursor_pointer()
                        .hover(move |s| s.border_color(t.accent))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.queue_action(id, Name(field), w, cx)
                        }));
            }
            panel = panel.child(line);
        }
        if o.sequence {
            panel = panel.child(
                row()
                    .justify_between()
                    .child(self.button(tr("编号位数"), Queue(Digits)))
                    .child(mono(cx).child(format!("{:0width$}", o.start, width = o.digits))),
            );
        }
        // 正在输入时只在内存组合示例，不逐键访问磁盘；应用后显示校重后的实际计划。
        let preview_item = b
            .current()
            .filter(|i| i.checked)
            .or_else(|| b.items.iter().find(|i| i.checked));
        let example = if let Modal::BatchName(field) = view.modal
            && field != NameField::Folder
        {
            let mut draft = o.clone();
            let source = preview_item.map_or(Path::new("IMG_001"), |i| i.path.as_path());
            let index = b
                .items
                .iter()
                .take_while(|i| i.path != source)
                .filter(|i| i.checked)
                .count();
            draft
                .set(field, &view.field.value)
                .and_then(|_| draft.stem(source, index))
                .map(|stem| format!("{stem}.{}", self.e.format.extension()))
                .unwrap_or_else(|err| err.to_string())
        } else if let Some(i) = preview_item {
            i.target
                .as_ref()
                .map(|v| name(&v.path))
                .unwrap_or_else(|s| {
                    if s.is_empty() {
                        "…".into()
                    } else {
                        s.clone()
                    }
                })
        } else {
            o.stem(Path::new("IMG_001"), 0)
                .map(|s| format!("{s}.{}", self.e.format.extension()))
                .unwrap_or_else(|err| err.to_string())
        };
        panel = panel.child(
            col()
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(t.soft)
                .child(div().text_color(t.accent).child(tr("命名预览")))
                .child(detail("naming-preview", example, t)),
        );
        panel
            .child(
                div()
                    .text_color(t.muted)
                    .child(tr("重名自动加编号，不覆盖已有文件。")),
            )
            .child(self.output())
    }
}
