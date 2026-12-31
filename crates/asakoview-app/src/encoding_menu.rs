//! 目标格式、磁盘解码和副本导出是三个独立操作。只有「重新打开」替换共享缓冲。
use super::*;
use asakoview_text::{LineEnding, TextEncoding};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingMode {
    Convert,
    Reopen,
    Copy,
}
impl WorkspaceWindow {
    pub fn encoding_menu(&self, mode: EncodingMode, w: &Window, cx: &Context<Self>) -> Div {
        let Some((id, s)) = self
            .nav
            .reading()
            .and_then(|id| Some((id, tab(cx, id).text()?)))
        else {
            return div();
        };
        let f = s.file.borrow();
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale.max(1.);
        let dims = w.viewport_size();
        let width = px(340. * scale);
        let bottom = if self.fixed_markdown_status(cx) {
            px(self.chrome.reader.bottom + 5.)
        } else if self.hud_visible(cx) {
            px(53.)
        } else {
            px(12.)
        };
        let center = if self.hud_visible(cx) {
            self.encoding_anchor.get().center().x
        } else {
            dims.width / 2.
        };
        let mut tabs = row()
            .w_full()
            .gap_1()
            .bg(t.chrome)
            .p(px(3.))
            .rounded(px(10.));
        for (key, label) in [
            (EncodingMode::Convert, tr("转换保存编码")),
            (EncodingMode::Reopen, tr("以编码重开")),
            (EncodingMode::Copy, tr("另存副本")),
        ] {
            tabs = tabs.child(
                self.text_chip(label, Cmd::Encoding(key), key == mode, cx)
                    .flex_1(),
            );
        }
        let info = match mode {
            EncodingMode::Convert => tr("只更改目标格式，按 Ctrl+S 写入原文件"),
            EncodingMode::Reopen if f.path.is_none() => tr("请先将草稿保存到磁盘"),
            EncodingMode::Reopen => tr("从磁盘重新解码，所有共享标签同步更新"),
            EncodingMode::Copy => tr("选择编码后另存为副本，当前文档保持不变"),
        };
        let mut list = col()
            .id("encoding-options")
            .overflow_y_scroll()
            .max_h((dims.height - bottom - px(158.)).max(px(100.)));
        for encoding in TextEncoding::ALL {
            let selected = mode != EncodingMode::Copy
                && encoding
                    == if mode == EncodingMode::Reopen {
                        f.saved_format.encoding
                    } else {
                        f.format.encoding
                    };
            let disabled = mode == EncodingMode::Reopen && f.path.is_none();
            list = list.child(
                row()
                    .id(encoding.short_label())
                    .h(px(30. * scale))
                    .flex_none()
                    .px_3()
                    .rounded(px(7.))
                    .when(selected, |d| d.bg(t.soft).text_color(t.accent))
                    .map(smoke_ui!(
                        app(cx).isolated() && encoding == TextEncoding::Utf16Be,
                        |d| { d.relative().child(self.probe(smoke::UTF16)) }
                    ))
                    .child(tr(encoding.label()))
                    .child(div().flex_1())
                    .when(selected, |d| {
                        d.child(icon("check", 14.).text_color(t.accent))
                    })
                    .when(disabled, |d| d.opacity(0.45))
                    .when(!disabled, |d| {
                        d.cursor_pointer()
                            .hover(move |r| r.bg(t.chrome).text_color(t.accent))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.choose_encoding(id, mode, encoding, w, cx)
                            }))
                    }),
            );
        }
        panel(t)
            .absolute()
            .w(width)
            .bottom(bottom)
            .left((center - width / 2.).clamp(px(8.), (dims.width - width - px(8.)).max(px(8.))))
            .p(px(9.))
            .gap(px(6.))
            .text_size(ui_size(13.))
            .child(tabs)
            .when(mode == EncodingMode::Convert, |d| {
                let mut endings = row()
                    .px_2()
                    .gap_1()
                    .child(tr("换行符"))
                    .child(div().flex_1());
                for ending in [LineEnding::Lf, LineEnding::CrLf] {
                    let selected =
                        f.format.line_ending == ending && f.format.mixed_endings.is_empty();
                    endings = endings.child(
                        row()
                            .id(ending.label())
                            .cursor_pointer()
                            .h(px(26.))
                            .px_3()
                            .rounded(px(7.))
                            .font_family(mono_family(cx))
                            .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                            .hover(move |r| r.bg(t.chrome))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .map(smoke_ui!(
                                app(cx).isolated() && ending == LineEnding::CrLf,
                                |d| { d.relative().child(self.probe(smoke::CRLF)) }
                            ))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.set_ending(id, ending, cx)),
                            )
                            .child(ending.label()),
                    );
                }
                d.child(endings)
            })
            .child(div().h(px(1.)).bg(t.line))
            .child(list)
            .child(
                div()
                    .text_color(t.muted)
                    .px_2()
                    .text_size(ui_size(12.))
                    .child(info),
            )
    }

    pub fn set_ending(&mut self, id: TabId, ending: LineEnding, cx: &mut Context<Self>) {
        if let Some(file) = tab(cx, id).text().map(|s| s.file.clone()) {
            let mut f = file.borrow_mut();
            f.format.line_ending = ending;
            f.format.mixed_endings.clear();
            drop(f);
            text_editor::notify_file(&file, cx);
        }
    }
    pub fn choose_encoding(
        &mut self,
        id: TabId,
        mode: EncodingMode,
        encoding: TextEncoding,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = tab(cx, id).text().map(|s| s.file.clone()) else {
            return;
        };
        self.modal = Modal::None;
        cx.notify();
        match mode {
            EncodingMode::Convert => {
                file.borrow_mut().format.encoding = encoding;
                text_editor::notify_file(&file, cx);
            }
            EncodingMode::Copy => self.save_as(id, true, Some(encoding), w, cx),
            EncodingMode::Reopen => {
                let f = file.borrow();
                let Some(path) = f.path.clone() else { return };
                if f.saving {
                    return self.notify(tr("请等待保存完成后再重新打开"), cx);
                }
                let revision = f.parse_key();
                let forced = f.forced_text;
                let format = f.format.clone();
                let saved = f.saved_format.clone();
                let confirm = f.is_dirty().then(|| {
                    w.prompt(
                        gpui::PromptLevel::Warning,
                        tr("放弃未保存的改动并重新打开？"),
                        Some(tr(
                            "所有打开此文件的标签都会重新读取磁盘，原有撤销记录将被清空。",
                        )),
                        &[tr("取消"), tr("放弃改动并重开")],
                        cx,
                    )
                });
                drop(f);
                cx.spawn(async move |this, cx| {
                    if let Some(answer) = confirm
                        && answer.await.ok() != Some(1)
                    {
                        return;
                    }
                    let target = path.clone();
                    let result = cx
                        .background_spawn(async move { TextFile::reload(target, encoding, forced) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let new = match result {
                            Ok(f) => f,
                            Err(e) => return this.notify(trf!("重新打开失败：{e:#}", [e]), cx),
                        };
                        // 等待确认或后台解码时，共享窗口可能继续打字、保存或另存。
                        let f = file.borrow();
                        if f.saving
                            || f.parse_key() != revision
                            || f.format != format
                            || f.saved_format != saved
                            || f.path.as_ref() != Some(&path)
                        {
                            return this.notify(tr("文档已变化，未替换正文，请重新选择编码"), cx);
                        }
                        drop(f);
                        *file.borrow_mut() = new;
                        for e in state(cx).sessions.values_mut() {
                            if let Some(s) = e.text_mut().filter(|s| Rc::ptr_eq(&s.file, &file)) {
                                let top = s.flow.list.logical_scroll_top().item_ix;
                                s.inline = None;
                                s.flow.clear_search();
                                // 重解码后版本号可同为 0，旧目录刻度不能跨文件内容复用。
                                s.flow.rail = Default::default();
                                s.flow.move_to(0, false);
                                s.flow.x = 0.;
                                s.flow.reveal = false;
                                s.flow.geometry.borrow_mut().clear();
                                s.reset_route();
                                s.flow.scroll(top);
                            }
                        }
                        this.notify(trf!("已按 {} 重新打开", encoding.short_label()), cx);
                        text_editor::notify_file(&file, cx);
                    });
                })
                .detach();
            }
        }
    }
}
