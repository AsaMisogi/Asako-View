//! 书桌只消费内存中的最近文件与书签；不在界面线程探测路径或打开 PDF。
//! 整个窗口共用根节点的文件投放逻辑。卡片内的次级按钮独立命中，避免一次开两份。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;

impl WorkspaceWindow {
    fn shortcut(
        &self,
        glyph: &'static str,
        label: &'static str,
        key: &'static str,
        cmd: Cmd,
        cx: &Cx,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let primary = cmd == Cmd::Open;
        let fg = if primary { t.elevated } else { t.ink };
        let color = if primary { t.elevated } else { t.accent };
        let open = primary || cmd == Cmd::OpenSeparate;
        row()
            .id(label)
            .flex_none()
            .cursor_pointer()
            .gap(px(8.))
            .justify_center()
            .h(px(if open { 38. } else { 32. }))
            .px(px(if open { 16. } else { 10. }))
            .rounded(px(10.))
            .text_color(fg)
            .text_size(px(if open { 14. } else { 13. }))
            .when(open, |r| {
                r.border_1()
                    .border_color(if primary { t.accent } else { t.line })
                    .bg(if primary { t.accent } else { t.elevated })
                    .shadow_sm()
            })
            .hover(move |r| {
                if primary {
                    r.bg(mix(t.accent, t.ink, 0.18))
                } else {
                    r.bg(t.soft).border_color(t.accent).text_color(t.accent)
                }
            })
            .active(move |r| r.opacity(0.84))
            .map(|r| self.icon_events(r, anim::IconId("welcome", glyph, 0), cx))
            .child(self.glyph(anim::IconId("welcome", glyph, 0), 16., false, color, cx))
            .child(label)
            .when(!key.is_empty(), |r| {
                r.child(
                    mono()
                        .text_size(px(12.))
                        .text_color(if primary { t.elevated } else { t.muted })
                        .opacity(0.9)
                        .child(key),
                )
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                this.act(cmd, w, cx)
            }))
    }

    fn recent(&self, i: usize, path: &Path, bookmark: Option<&Bookmark>, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
        let title = filename(path);
        let full = path.display().to_string();
        let open = path.to_owned();
        let separate = open.clone();
        row()
            .id(("book", i))
            .map(|r| self.icon_events(r, anim::IconId("recent", "file", i), cx))
            .flex_none()
            .gap(px(14.))
            .px(px(14.))
            .h(px(79.))
            .rounded(px(14.))
            .border_1()
            .border_color(t.line)
            .bg(t.surface)
            .cursor_pointer()
            .hover(move |s| {
                s.bg(t.elevated)
                    .border_color(mix(t.line, t.accent, 0.65))
                    .shadow_sm()
            })
            .active(move |s| s.bg(t.soft))
            .child(
                row()
                    .w(px(40.))
                    .h(px(48.))
                    .rounded(px(9.))
                    .justify_center()
                    .bg(t.soft)
                    .child(self.glyph(anim::IconId("recent", "file", i), 24., false, t.accent, cx)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(folder),
                    ),
            )
            .when_some(bookmark, |r, b| {
                let page = b.page.saturating_add(1);
                let total = b.page_count;
                let known = total >= page;
                let pages = if known {
                    format!("{page} / {total}")
                } else {
                    format!("第 {page} 页")
                };
                let badge = if known {
                    format!("{}%", (page * 100 / total).min(100))
                } else {
                    format!("缩放 {:.0}%", b.zoom * 100.)
                };
                r.child(
                    col()
                        .w(px(148.))
                        .gap(px(8.))
                        .flex_none()
                        .child(
                            row()
                                .justify_between()
                                .child(mono().text_color(t.muted).text_size(px(13.)).child(pages))
                                .child(
                                    mono()
                                        .text_size(px(12.))
                                        .text_color(t.accent)
                                        .bg(t.soft)
                                        .rounded(px(6.))
                                        .px(px(6.))
                                        .child(badge),
                                ),
                        )
                        .when(known, |c| {
                            c.child(
                                div().h(px(4.)).w_full().rounded_full().bg(t.line).child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(t.accent)
                                        .w(gpui::relative(page as f32 / total as f32)),
                                ),
                            )
                        }),
                )
            })
            .child(
                row()
                    .id(("separate", i))
                    .map(|r| self.icon_events(r, anim::IconId("recent", "tear", i), cx))
                    .justify_center()
                    .size(px(32.))
                    .rounded(px(9.))
                    .hover(move |s| s.bg(t.soft))
                    .active(move |s| s.bg(t.line))
                    .child(self.glyph(anim::IconId("recent", "tear", i), 16., false, t.accent, cx))
                    .tooltip(|_, cx| cx.new(|_| Tip("在独立窗口打开".into())).into())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        this.open_files(vec![separate.clone()], true, w, cx)
                    })),
            )
            .tooltip(move |_, cx| cx.new(|_| Tip(full.clone())).into())
            .on_click(
                cx.listener(move |this, _, w, cx| {
                    this.open_files(vec![open.clone()], false, w, cx)
                }),
            )
    }

    pub fn welcome(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = &app(cx).config;
        let width = (f32::from(w.viewport_size().width) - 64.).min(744.);
        let progress = self.ui.desk.value();
        let recent_enabled = c.show_recent_on_home && !c.recent_files.is_empty();
        let short = w.viewport_size().height < px(650.);
        let mut desk = col()
            .w(px(width))
            .flex_none()
            .py(px(if short { 10. } else { 32. }))
            .when(!self.nav.tabs.is_empty(), |d| {
                let id = anim::IconId("resume", "book", 0);
                let pose = self.ui.icons.borrow_mut().pose(id, false);
                d.child(
                    row()
                        .id("resume")
                        .map(|r| self.icon_events(r, anim::IconId("resume", "book", 0), cx))
                        .cursor_pointer()
                        .justify_center()
                        .gap(px(10.))
                        .mb(px(if short { 8. } else { 24. }))
                        .h(px(if short { 28. } else { 34. }))
                        .rounded(px(10.))
                        .text_size(px(12.))
                        .bg(t.soft)
                        .text_color(t.accent)
                        .hover(move |s| s.bg(t.elevated))
                        .active(move |s| s.bg(t.line))
                        .child(self.paint_glyph(id, 15., pose, t.accent, t.accent))
                        .child(format!(
                            "当前已打开 {} 个文档   ·   点击顶部标签或按 Esc 返回阅读",
                            self.nav.tabs.len()
                        ))
                        .child(self.paint_glyph(
                            anim::IconId("resume", "next", 0),
                            13.,
                            pose,
                            t.accent,
                            t.accent,
                        ))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Desk, w, cx))),
                )
            })
            .child(
                row()
                    .justify_center()
                    .gap(px(16.))
                    .child(logo(if short { 42. } else { 54. }))
                    .child(
                        col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_family("Georgia")
                                    .text_size(px(if short { 30. } else { 38. }))
                                    .line_height(px(if short { 32. } else { 42. }))
                                    .child("AsakoView"),
                            )
                            .child(div().text_color(t.muted).child("本地阅读，专注于每一页")),
                    ),
            )
            .child(
                col()
                    .id("drop")
                    .mt(px(if short { 12. } else { 30. }))
                    .bg(t.surface)
                    .p(px(7.))
                    .gap(px(6.))
                    .rounded(px(19.))
                    .border_1()
                    .border_color(t.line)
                    .shadow_sm()
                    .hover(move |s| s.border_color(mix(t.line, t.accent, 0.58)).shadow_md())
                    .child(
                        col()
                            .id("drop-zone")
                            .map(|r| self.icon_events(r, anim::IconId("drop", "book", 0), cx))
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .h(px(if short { 90. } else { 142. }))
                            .gap(px(if short { 9. } else { 17. }))
                            .rounded(px(13.))
                            .border_dashed()
                            .border_1()
                            .border_color(mix(t.line, t.accent, 0.38))
                            .cursor_pointer()
                            .bg(mix(t.elevated, t.soft, 0.28))
                            .hover(move |s| s.bg(t.soft).border_color(t.accent))
                            .child(
                                row()
                                    .gap(px(9.))
                                    .text_color(t.muted)
                                    .child(self.glyph(
                                        anim::IconId("drop", "book", 0),
                                        19.,
                                        false,
                                        t.accent,
                                        cx,
                                    ))
                                    .child("拖入 PDF 文件，可同时打开多本书"),
                            )
                            .child(
                                row()
                                    .gap(px(12.))
                                    .child(self.shortcut(
                                        "open",
                                        "打开 PDF",
                                        "Ctrl+O",
                                        Cmd::Open,
                                        cx,
                                    ))
                                    .child(self.shortcut(
                                        "tear",
                                        "在新窗口打开",
                                        "Ctrl+Shift+O",
                                        Cmd::OpenSeparate,
                                        cx,
                                    )),
                            )
                            .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Open, w, cx))),
                    )
                    .child(
                        row()
                            .justify_center()
                            .h(px(if short { 32. } else { 38. }))
                            .child(self.shortcut("keys", "命令面板", "Ctrl+K", Cmd::Palette, cx))
                            .child(line(t))
                            .child(self.shortcut("puzzle", "插件与 Mod", "", Cmd::Mods, cx))
                            .child(line(t))
                            .child(self.shortcut(
                                "settings",
                                "阅读设置",
                                "Ctrl+,",
                                Cmd::Settings,
                                cx,
                            )),
                    ),
            );
        if recent_enabled {
            desk = desk.child(
                row()
                    .mt(px(if short { 12. } else { 26. }))
                    .mb(px(if short { 6. } else { 12. }))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("最近阅读"),
                    )
                    .child(
                        mono()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(c.recent_files.len().to_string()),
                    )
                    .child(div().h(px(1.)).bg(t.line).flex_1()),
            );
            let bookmarks: HashMap<_, _> = c.bookmarks.iter().map(|b| (&b.path, b)).collect();
            for (i, path) in c.recent_files.iter().enumerate() {
                desk = desk.child(
                    self.recent(i, path, bookmarks.get(path).copied(), cx)
                        .mb(px(9.)),
                );
            }
        }
        // 只保留一个滚动容器，短屏与长书架都能从最上面滚到最后一本。
        div()
            .flex_1()
            .min_h_0()
            .bg(mix(t.canvas, t.surface, 0.42))
            .child(
                col()
                    .id("welcome")
                    .size_full()
                    .overflow_y_scroll()
                    .items_center()
                    .opacity(progress)
                    .child(div().flex_1())
                    .child(desk.mt(px((1. - progress) * 8.)))
                    .child(div().flex_1()),
            )
    }
}
