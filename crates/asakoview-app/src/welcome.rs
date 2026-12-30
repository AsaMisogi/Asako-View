//! 书桌只消费内存中的最近文件与书签；不在界面线程探测路径或打开文档。
//! 整个窗口共用根节点的文件投放逻辑。卡片内的次级按钮独立命中，避免一次开两份。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;

/// 主页和「关于」共用品牌、外链与可访问提示。退场时仅绘制，不保留链接热区。
pub fn signature(live: bool, about: bool, cx: &Cx) -> Div {
    let t = theme(cx);
    let mut bar = row()
        .justify_center()
        .gap(px(8.))
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .when(about, |r| r.child(logo(38.)))
        .child(if about {
            col()
                .flex_1()
                .gap(px(4.))
                .child(
                    div()
                        .text_color(t.ink)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(ui_size(15.))
                        .child(concat!("AsakoView v", env!("CARGO_PKG_VERSION"))),
                )
                .child(tr("作者：朝禊ASOGI"))
        } else {
            div().child(format!(
                "AsakoView v{}{}",
                env!("CARGO_PKG_VERSION"),
                tr("  ·  作者 朝禊ASOGI")
            ))
        });
    for (glyph, label, url) in [
        (
            "bilibili",
            tr("B站空间"),
            "https://space.bilibili.com/315312",
        ),
        (
            "github",
            "GitHub",
            "https://github.com/AsaMisogi/Asako-View",
        ),
    ] {
        bar = bar.child(
            row()
                .id(gpui::SharedString::from(format!("author-{about}-{glyph}")))
                .h(px(32.))
                .rounded(px(8.))
                .px(px(8.))
                .gap(px(6.))
                .text_color(t.accent)
                .child(icon(glyph, 17.).text_color(t.accent))
                .child(label)
                .when(live, |r| {
                    r.cursor_pointer()
                        .hover(move |s| s.bg(t.soft).text_color(t.ink).underline())
                        .active(move |s| s.bg(t.line).text_color(t.ink))
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(url.into())).into())
                        .on_click(move |_, _, cx| cx.open_url(url))
                }),
        );
    }
    bar
}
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
        let fg = if primary { t.on_accent() } else { t.ink };
        let color = if primary { t.on_accent() } else { t.accent };
        let open = primary || matches!(cmd, Cmd::OpenSeparate | Cmd::OpenDirectory);
        row()
            .id(label)
            .flex_none()
            .cursor_pointer()
            .gap(px(8.))
            .justify_center()
            .h(px(if open { 38. } else { 32. }))
            .px(px(if open { 11. } else { 9. }))
            .rounded(px(10.))
            .text_color(fg)
            .text_size(ui_size(if open { 14. } else { 13. }))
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
            .when(open && key.is_empty() && cmd != Cmd::OpenDirectory, |r| {
                let keys = match cmd {
                    Cmd::Open => "Ctrl+O",
                    _ => "Ctrl+Shift+O",
                };
                r.tooltip(move |_, cx| cx.new(|_| Tip::shortcut(label, keys)).into())
            })
            .when(!key.is_empty(), |r| {
                r.child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .text_color(if primary { t.on_accent() } else { t.muted })
                        .opacity(0.9)
                        .child(keymap::hint(key)),
                )
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                this.act(cmd, w, cx)
            }))
    }

    pub(crate) fn forget_recent(&mut self, all: bool, cx: &mut Cx) {
        self.modal = Modal::None;
        if app(cx).blocked() {
            return;
        }
        let a = state(cx);
        if all {
            a.config.recent_files.clear();
        } else {
            // 菜单打开后另一窗口可能重排最近记录，始终按右击时的路径移除。
            a.config.recent_files.retain(|p| p != &self.recent_target);
        }
        a.save();
        cx.refresh_windows();
    }

    fn recent(
        &self,
        i: usize,
        path: &Path,
        bookmark: Option<&Bookmark>,
        text: Option<&TextBookmark>,
        cx: &Cx,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
        let q = self.searches.query(SearchTarget::Home);
        let title = if q.is_empty() {
            filename(path)
        } else {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let open = path.to_owned();
        let separate = open.clone();
        let remove = open.clone();
        let glyph = icons::path_icon(path);
        // 同一路径两套坐标都保留；主页只展示默认打开引擎的进度，缺失时沿用另一份。
        let (bookmark, text) = if glyph == "book" && text.is_some() && bookmark.is_some() {
            let notes = &app(cx).notes;
            let key = notes
                .book_key(&file_key(path))
                .unwrap_or_else(|| path.to_owned());
            let annotated =
                notes.dirty(&key) || notes.layer(&key).is_some_and(|l| !l.pages.is_empty());
            if ebook::use_native(path, prefs(cx).ebook_engine, annotated) {
                (None, text)
            } else {
                (bookmark, None)
            }
        } else {
            (bookmark, text)
        };
        let kind = match glyph {
            "pdf" => "PDF",
            "book" => tr("电子书"),
            "presentation" => tr("演示文稿"),
            _ if DocumentKind::from_path(path) == Some(DocumentKind::Word) => "Word",
            _ if DocumentKind::from_path(path) == Some(DocumentKind::Workbook) => "Excel",
            "markdown" => "MD",
            "code"
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("json")) =>
            {
                "JSON"
            }
            "code" => "CODE",
            _ => "TXT",
        };
        row()
            .id(("book", i))
            .map(smoke_ui!(app(cx).isolated() && i == 0, |r| {
                r.relative().child(self.probe_exact(smoke::FIRST_RECENT))
            }))
            .map(|r| self.icon_events(r, anim::IconId("recent", glyph, i), cx))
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
                    .child(self.glyph(anim::IconId("recent", glyph, i), 24., false, t.accent, cx)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(
                        div()
                            .truncate()
                            .text_size(ui_size(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(search_input::highlighted(
                                title,
                                self.searches.query(SearchTarget::Home),
                                t,
                            )),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .child(search_input::highlighted(
                                folder,
                                self.searches.query(SearchTarget::Home),
                                t,
                            )),
                    ),
            )
            .child(
                mono(cx)
                    .flex_none()
                    .text_size(ui_size(11.))
                    .text_color(t.accent)
                    .rounded(px(5.))
                    .bg(t.soft)
                    .px(px(6.))
                    .py(px(2.))
                    .child(kind),
            )
            .when_some(text.filter(|_| glyph != "pdf"), |r, b| {
                let progress = b.scroll_ratio.clamp(0., 1.) as f32;
                let labels = {
                    let kind = DocumentKind::from_path(path).unwrap_or(DocumentKind::PlainText);
                    RichViewKind::classify(path, kind, false).labels(kind)
                };
                let mode = labels[usize::from(b.view_mode == ViewMode::Source)];
                r.child(
                    col()
                        .w(px(134.))
                        .gap(px(8.))
                        .child(
                            row()
                                .justify_between()
                                .child(div().text_color(t.muted).child(mode))
                                .child(
                                    mono(cx)
                                        .text_color(t.accent)
                                        .child(format!("{:.0}%", 100. * progress)),
                                ),
                        )
                        .child(
                            div().h(px(3.)).rounded_full().bg(t.line).child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(t.accent)
                                    .w(gpui::relative(progress)),
                            ),
                        ),
                )
            })
            .when_some(
                bookmark.filter(|_| matches!(glyph, "pdf" | "book")),
                |r, b| {
                    let page = b.page.saturating_add(1);
                    let total = b.page_count;
                    let known = total >= page;
                    let pages = if known {
                        format!("{page} / {total}")
                    } else {
                        trf!("第 {page} 页", [page])
                    };
                    let badge = if known {
                        format!("{}%", (page * 100 / total).min(100))
                    } else {
                        trf!("缩放 {:.0}%", b.zoom * 100.)
                    };
                    r.child(
                        col()
                            .w(px(148.))
                            .gap(px(8.))
                            .flex_none()
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        mono(cx)
                                            .text_color(t.muted)
                                            .text_size(ui_size(13.))
                                            .child(pages),
                                    )
                                    .child(
                                        mono(cx)
                                            .text_size(ui_size(12.))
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
                },
            )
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
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("在新窗口打开").into())).into())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        this.open_files(vec![separate.clone()], true, w, cx)
                    })),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.show_popup(
                        overlays::context::Source::Recent,
                        e.position,
                        Some(remove.clone()),
                        None,
                        cx,
                    );
                }),
            )
            .on_click(
                cx.listener(move |this, _, w, cx| {
                    this.open_files(vec![open.clone()], false, w, cx)
                }),
            )
    }

    pub fn welcome(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        let width = (self.chrome.pane_host.w - 64.).clamp(1., 744.);
        let progress = self.ui.desk.value();
        let recent_enabled = c.show_recent_on_home && !app(cx).config.recent_files.is_empty();
        let short = w.viewport_size().height < px(650.);
        let count = self
            .nav
            .tabs
            .iter()
            .filter(|&&id| !tab(cx, id).is_surface())
            .count();
        let keys = width > 630. * c.ui_font_scale;
        let key = |s| if keys { s } else { "" };
        let update = app(cx).updates.reminder();
        let has_update = update.is_some();
        let mut desk = col()
            .w(px(width))
            .flex_none()
            .py(px(if short { 10. } else { 32. }))
            .when(count > 0 && !self.app_fullscreen(), |d| {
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
                        .text_size(ui_size(12.))
                        .bg(t.soft)
                        .text_color(t.accent)
                        .hover(move |s| s.bg(t.elevated))
                        .active(move |s| s.bg(t.line))
                        .child(self.paint_glyph(id, 15., pose, t.accent, t.accent, cx))
                        .child(if self.nav.home_overlay(cx) {
                            trf!("已打开 {} 个文档   ·   按 Esc 返回阅读", count)
                        } else {
                            trf!("已打开 {} 个文档   ·   点击返回阅读", count)
                        })
                        .child(self.paint_glyph(
                            anim::IconId("resume", "next", 0),
                            13.,
                            pose,
                            t.accent,
                            t.accent,
                            cx,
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
                                    .font_family(text_view::family(
                                        &c.fonts.heading_font,
                                        "Georgia",
                                    ))
                                    .text_size(ui_size(if short { 30. } else { 38. }))
                                    .line_height(ui_size(if short { 36. } else { 46. }))
                                    .child("AsakoView"),
                            )
                            .child(div().text_color(t.muted).child(tr("阅读与书写"))),
                    ),
            )
            .when_some(update, |d, (_, label)| {
                d.child(
                    row()
                        .id("home-update")
                        .cursor_pointer()
                        .justify_center()
                        .gap(px(8.))
                        .mt(px(if short { 8. } else { 18. }))
                        .h(px(if short { 30. } else { 36. }))
                        .px(px(14.))
                        .rounded(px(10.))
                        .text_size(ui_size(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(t.soft)
                        .border_1()
                        .border_color(mix(t.accent, t.line, 0.45))
                        .text_color(t.accent)
                        .hover(move |s| s.bg(t.elevated).border_color(t.accent))
                        .active(move |s| s.bg(t.line))
                        .child(div().size(px(7.)).rounded_full().bg(t.accent))
                        .child(label)
                        .child(icon("next", 13.))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::About, w, cx))),
                )
            })
            .child(
                col()
                    .id("drop")
                    .mt(px(if short {
                        10.
                    } else if has_update {
                        16.
                    } else {
                        30.
                    }))
                    .bg(t.surface)
                    .p(px(7.))
                    .gap(px(6.))
                    .rounded(px(19.))
                    .border_1()
                    .border_color(t.line)
                    .shadow_sm()
                    .hover(move |s| s.border_color(mix(t.line, t.accent, 0.58)).shadow_md())
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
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
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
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
                                    .child(tr(
                                        "拖入文件或文件夹，支持图片、PDF、电子书、Office 和文本",
                                    )),
                            )
                            .child(
                                row()
                                    .gap(px(12.))
                                    .child(self.shortcut(
                                        "open",
                                        tr("打开文档"),
                                        key("Ctrl+O"),
                                        Cmd::Open,
                                        cx,
                                    ))
                                    .child(self.shortcut(
                                        "tree",
                                        tr("打开文件夹"),
                                        "",
                                        Cmd::OpenDirectory,
                                        cx,
                                    ))
                                    .child(self.shortcut(
                                        "tear",
                                        tr("在新窗口打开"),
                                        key("Ctrl+Shift+O"),
                                        Cmd::OpenSeparate,
                                        cx,
                                    )),
                            )
                            .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Open, w, cx))),
                    )
                    // 默认工具留在卡片里；编排后的工具已在顶部，沉浸模式不渲染工具行。
                    .when(!self.app_fullscreen() && !self.toolbar_allowed(cx), |r| {
                        r.child(
                            self.workbench_tools((width - 16.).max(0.), cx)
                                .justify_center()
                                .border_b_0(),
                        )
                    }),
            );
        // 新建是独立操作，放在拖放区外。点击卡片不会冒泡成“打开文件”。
        // 窄窗或大字号用两行三列，各格式保留完整名称和文件后缀。
        let formats = [
            ("Markdown", "md", 0x765baa),
            (tr("纯文本"), "txt", 0x516677),
            ("Word", "docx", 0x2d66b0),
            ("Excel", "xlsx", 0x247550),
            ("CSV", "csv", 0x208081),
            ("JSON", "json", 0xa96d29),
        ];
        let columns = if width < 650. * c.ui_font_scale { 3 } else { 6 };
        desk = desk
            .child(
                row()
                    .mt(px(if short { 10. } else { 24. }))
                    .mb(px(10.))
                    .gap_3()
                    .child(
                        div()
                            .text_size(ui_size(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("新建文件")),
                    )
                    .child(div().h(px(1.)).bg(t.line).flex_1())
                    .child(mono(cx).text_color(t.muted).text_size(ui_size(12.)).child({
                        let key = keymap::hint("Ctrl+N");
                        if key.is_empty() {
                            "Markdown".to_owned()
                        } else {
                            format!("{key}  ·  Markdown")
                        }
                    })),
            )
            .child(col().gap_2().children(formats.chunks(columns).map(|chunk| {
                row()
                    .gap_2()
                    .children(chunk.iter().map(|&(label, ext, ink)| {
                        let ink = mix(rgb(ink), t.ink, 0.18);
                        col()
                            .id(ext)
                            .flex_1()
                            .min_w_0()
                            .justify_center()
                            .items_center()
                            .h(px(if short { 58. } else { 76. }))
                            .gap(px(4.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(t.line)
                            .bg(t.surface)
                            .cursor_pointer()
                            .hover(move |d| {
                                d.border_color(ink)
                                    .bg(mix(t.surface, ink, 0.06))
                                    .shadow_sm()
                            })
                            .active(move |d| d.bg(t.soft))
                            .child(
                                mono(cx)
                                    .text_size(ui_size(12.))
                                    .text_color(ink)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!(".{ext}")),
                            )
                            .child(
                                div()
                                    .text_size(ui_size(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(label),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.act(Cmd::NewDraft(ext), w, cx)
                            }))
                    }))
            })));
        if recent_enabled {
            let k = SearchTarget::Home;
            let q = self.searches.query(k);
            let recent = &app(cx).config.recent_files;
            let ids = search_input::recent(recent, q, false);
            let wide = width >= 550. * c.ui_font_scale;
            desk = desk.child(
                row()
                    .mt(px(if short { 12. } else { 26. }))
                    .mb(px(if short { 6. } else { 12. }))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(ui_size(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("最近阅读")),
                    )
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .child(format!("{} / {}", ids.len(), recent.len())),
                    )
                    .when(wide, |r| r.child(self.search_box(k, cx)))
                    .when(!wide, |r| r.child(div().h(px(1.)).bg(t.line).flex_1()))
                    .child(
                        row()
                            .id("clear-recent")
                            .h(px(30.))
                            .px_2()
                            .rounded_md()
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft).text_color(t.accent))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .child(tr("清空最近列表"))
                            .on_click(cx.listener(|this, _, w, cx| {
                                let answer = w.prompt(
                                    gpui::PromptLevel::Warning,
                                    tr("清空最近列表？"),
                                    Some(tr(
                                        "仅清除列表记录，不删除原文件，也不影响阅读进度和收藏。",
                                    )),
                                    &[tr("取消"), tr("清空最近列表")],
                                    cx,
                                );
                                cx.spawn(async move |view, cx| {
                                    if answer.await.ok() == Some(1) {
                                        let _ = view
                                            .update(cx, |this, cx| this.forget_recent(true, cx));
                                    }
                                })
                                .detach();
                                this.modal = Modal::None;
                            })),
                    ),
            );
            let bookmarks: HashMap<_, _> = app(cx)
                .config
                .bookmarks
                .iter()
                .map(|b| (&b.path, b))
                .collect();
            // 旧配置可能重复，保留原 iter().find 的首次命中，不复制路径。
            let mut text = HashMap::new();
            for b in &app(cx).config.text_bookmarks {
                text.entry(&b.path).or_insert(b);
            }
            if !wide {
                desk = desk.child(row().w_full().mb_2().child(self.search_box(k, cx)));
            }
            if ids.is_empty() {
                desk = desk.child(search_input::empty(t));
            }
            for (j, i) in ids.into_iter().enumerate() {
                let path = &recent[i];
                desk = desk.child(
                    self.recent(
                        i,
                        path,
                        bookmarks.get(path).copied(),
                        text.get(path).copied(),
                        cx,
                    )
                    .when(
                        self.searches.active == Some(k) && self.searches.get(k).cursor == j,
                        |r| r.bg(t.soft),
                    )
                    .mb(px(9.)),
                );
            }
        }
        let desk = col()
            .flex_none()
            .min_h_full()
            .items_center()
            .justify_center()
            .opacity(progress)
            .child(desk.mt(px((1. - progress) * 8.)));
        col()
            .flex_1()
            .min_h_0()
            .bg(mix(t.canvas, t.surface, 0.42))
            .child(self.scroll_box(scroll::Area::Books, desk, cx))
            .child(
                signature(true, false, cx)
                    .flex_none()
                    .h(px(if short { 40. } else { 56. }))
                    .border_t_1()
                    .border_color(t.line),
            )
    }
}
