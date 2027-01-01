//! 顶栏始终保留常用动作。属性只在有活动对象时占第二行；窄窗可横向滚动。
use super::*;
use gpui::{Keystroke, Stateful};
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Menu {
    Pages,
    Header,
    Export,
    Fonts,
    Color,
    Fill,
}
/// PDF 编辑键位分发结果：Consumed 拦截传播；PassToIme 放行给系统字符/IME 输入且不落入下层单键快捷键；Ignored 交还窗口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyOutcome {
    Consumed,
    PassToIme,
    Ignored,
}
/// 文本框和导出页码框走同一个分流。Windows GPUI 0.3 在 KeyDown 返回 propagate 后
/// 才 TranslateMessage → WM_CHAR → replace_text_in_range。不要在这里再插入 key_char；
/// 即使小键盘/死键没有 key_char，字符也只能由系统提交。AltGr 可能表现为 Ctrl+Alt。
pub(super) fn box_key(k: &Keystroke, composing: bool) -> KeyOutcome {
    use KeyOutcome::*;
    let key = k.key.as_str();
    if composing || (k.modifiers.alt && k.key_char.is_some()) {
        PassToIme
    } else if k.modifiers.platform || k.modifiers.alt {
        Ignored
    } else if k.modifiers.control {
        if matches!(key, "a" | "c" | "v" | "x" | "enter" | "z" | "y" | "s") {
            Consumed
        } else {
            Ignored
        }
    } else if matches!(
        key,
        "escape"
            | "enter"
            | "tab"
            | "backspace"
            | "delete"
            | "left"
            | "right"
            | "home"
            | "end"
            | "up"
            | "down"
    ) {
        Consumed
    } else {
        PassToIme
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Action {
    Done,
    Tool(bool),
    Menu(Menu),
    History(bool),
    Save,
    Accept,
    Delete,
    Side,
    Blank(u8),
    Import(bool),
    Duplicate,
    Turn,
    Move(isize),
    Remove,
    Font(usize),
    Size(i8),
    Bold,
    Color([u8; 4], bool),
    CustomColor(bool),
    Align,
    Cover,
    Format(PdfExportFormat),
    Dpi(u32),
    Quality(i8),
    Notes,
    Images,
    Renumber(bool),
    Export,
    Stop,
}
type Cx<'a> = Context<'a, WorkspaceWindow>;
fn button(
    label: impl Into<String>,
    glyph: &'static str,
    action: Action,
    on: bool,
    cx: &Cx,
) -> Stateful<Div> {
    enabled_button(label, glyph, action, on, true, cx)
}
fn enabled_button(
    label: impl Into<String>,
    glyph: &'static str,
    action: Action,
    on: bool,
    enabled: bool,
    cx: &Cx,
) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    let hint = match action {
        Action::History(false) => tr("撤销"),
        Action::History(true) => tr("重做"),
        Action::Save => tr("保存"),
        Action::Accept => tr("确认 PDF 文字修改"),
        Action::Blank(0) => tr("空白页 · 同当前尺寸"),
        Action::Move(-1) => tr("上移一页"),
        Action::Move(_) => tr("下移一页"),
        Action::Duplicate => tr("复制当前页"),
        Action::Turn => tr("顺时针旋转 90°"),
        Action::Remove => tr("删除当前页"),
        Action::Bold => tr("粗体"),
        Action::Size(-1) => tr("减小字号"),
        Action::Size(_) => tr("增大字号"),
        _ => &label,
    }
    .to_owned();
    row()
        .id(gpui::SharedString::from(format!("pdf-{action:?}")))
        .flex_none()
        .whitespace_nowrap()
        .justify_center()
        .h(px(30.))
        .min_w(px(28.))
        .px(px(8.))
        .gap(px(5.))
        .rounded(px(7.))
        .text_size(ui_size(13.))
        .when(on, |d| {
            d.bg(t.soft)
                .text_color(t.accent)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!enabled, |d| d.opacity(0.38))
        .when(!glyph.is_empty(), |d| d.child(icon(glyph, 15.)))
        .when(!label.is_empty(), |d| d.child(label))
        .when(matches!(action, Action::Menu(_)), |d| {
            d.child(icon("down", 11.))
        })
        .tooltip(move |_, cx| {
            cx.new(|_| {
                if action == Action::Accept {
                    Tip::shortcut(hint.clone(), "Ctrl+Enter")
                } else {
                    Tip::text(hint.clone())
                }
            })
            .into()
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |d| d.bg(mix(t.soft, t.accent, 0.12)))
                .active(move |d| d.bg(t.line))
                .on_click(cx.listener(move |v, _, w, cx| {
                    if matches!(action, Action::Menu(_)) {
                        v.pdf_menu_x = Some((f32::from(w.mouse_position().x) - 42.).max(6.))
                    }
                    v.pdf_action(action, w, cx)
                }))
        })
}
fn fonts(cx: &App) -> &[font_index::Family] {
    if let font_index::Index::Ready(v) = &app(cx).font_index {
        v
    } else {
        &[]
    }
}
fn image(f: PdfExportFormat) -> bool {
    matches!(
        f,
        PdfExportFormat::Png | PdfExportFormat::Jpeg | PdfExportFormat::Webp
    )
}
impl WorkspaceWindow {
    pub fn pdf_toolbar_height(&self, cx: &App) -> Option<f32> {
        let e = session(cx, self.editing_pdf(cx)?);
        Some(if e.active.is_some() { 80. } else { 42. })
    }
    pub fn pdf_toolbar(&self, book: DocumentId, w: &Window, cx: &Cx) -> Div {
        use Action::*;
        let t = theme(cx);
        let e = session(cx, book);
        let slim = f32::from(w.viewport_size().width) < 800.;
        let mut bar = row().h(px(42.)).px_2().gap(px(3.)).flex_none();
        let actions = [
            (tr("返回"), "prev", Done, false),
            (tr("选择/改字"), "select", Tool(false), !e.add),
            (tr("添加文字"), "plus", Tool(true), e.add),
            (tr("页面"), "file", Menu(self::Menu::Pages), false),
            (tr("撤销"), "turn-left", History(false), false),
            (tr("重做"), "rotate", History(true), false),
            (tr("保存"), "save", Save, e.dirty()),
            (tr("另存与导出"), "expand", Menu(self::Menu::Export), false),
        ];
        if e.busy() {
            if e.exporting.is_some() {
                let n = e
                    .options
                    .ranges
                    .iter()
                    .map(|r| r.end() - r.start() + 1)
                    .sum::<usize>();
                let n = if n == 0 { e.snapshot.pages.len() } else { n };
                bar = bar
                    .child(icon("file", 16.))
                    .child(trf!("正在导出 {n} 页…", [n]))
                    .child(button(tr("取消"), "close", Stop, true, cx));
            } else {
                bar = bar.child(tr("正在写入并校验 PDF…"))
            }
        } else {
            for (i, (label, glyph, act, on)) in actions.into_iter().enumerate() {
                if matches!(i, 1 | 4 | 6) {
                    bar = bar.child(line(t));
                }
                let tiny = slim && matches!(i, 4..=6);
                let b = enabled_button(
                    if tiny { "" } else { label },
                    if !tiny && slim && i != 0 { "" } else { glyph },
                    act,
                    on,
                    !matches!(act,History(redo) if !e.can_history(redo)),
                    cx,
                );

                bar = bar.child(b);
            }
        }
        let mut out = col().w_full().bg(t.surface).text_color(t.ink).child(
            row()
                .w_full()
                .pr_2()
                .child(
                    row()
                        .id("pdf-main-tools")
                        .min_w_0()
                        .flex_1()
                        .overflow_x_scroll()
                        .child(bar),
                )
                .when(
                    self.surface_nodes(config::Surface::PdfToolbar, cx)
                        .iter()
                        .any(|n| n.id == "immersive_fullscreen" && n.visible),
                    |r| r.child(self.fullscreen_button(cx)),
                ),
        );
        if let Some(a) = &e.active {
            let b = &a.item.bx;
            let style = &b.style;
            let cover = matches!(a.item.mode, PdfReplaceMode::OverlayCover { .. });
            let tag = if a.item.anchor.is_none() {
                tr("新建文本框")
            } else if cover {
                tr("覆盖改字")
            } else {
                tr("编辑原文")
            };
            let mut p = row()
                .id("pdf-box-tools")
                .overflow_x_scroll()
                .h(px(38.))
                .w_full()
                .px_2()
                .gap_1()
                .bg(t.chrome)
                .border_t_1()
                .border_color(t.line)
                .child(
                    row()
                        .flex_none()
                        .h(px(24.))
                        .px(px(8.))
                        .mr_1()
                        .rounded_full()
                        .bg(t.soft)
                        .text_color(t.accent)
                        .text_size(ui_size(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tag),
                )
                .child(button(tr("确认"), "check", Accept, true, cx))
                .child(line(t))
                .child(button(
                    style.family.clone(),
                    "",
                    Menu(self::Menu::Fonts),
                    false,
                    cx,
                ))
                .child(button("", "minus", Size(-1), false, cx))
                .child(format!("{:.1} pt", style.size_pt))
                .child(button("", "plus", Size(1), false, cx))
                .child(line(t))
                .child(button("B", "", Bold, style.bold, cx).font_weight(FontWeight::BOLD))
                .child(
                    button(tr("文字颜色"), "", Menu(self::Menu::Color), false, cx).child(
                        div()
                            .size(px(14.))
                            .rounded_full()
                            .bg(rgba(u32::from_be_bytes(style.rgba))),
                    ),
                )
                .child(button(
                    match style.align {
                        PdfTextAlign::Left => tr("左对齐"),
                        PdfTextAlign::Center => tr("居中"),
                        PdfTextAlign::Right => tr("右对齐"),
                    },
                    "",
                    Align,
                    false,
                    cx,
                ));
            if a.item.anchor.is_some() {
                p = p
                    .child(line(t))
                    .child(button(tr("覆盖改字"), "", Cover, cover, cx));
                if cover {
                    p = p.child(button(
                        tr("遮罩底色"),
                        "",
                        Menu(self::Menu::Fill),
                        false,
                        cx,
                    ));
                }
            }
            out = out.child(p.child(line(t)).child(button(
                tr("删除框"),
                "delete",
                Delete,
                false,
                cx,
            )));
        }
        out.opacity(0.5 + 0.5 * self.ui.pdf_tools.value())
    }
    pub fn pdf_sidebar(&self, cx: &Cx) -> Div {
        use Action::*;
        let s = doc(cx, self.nav.reading().unwrap());
        let page = s.current();
        let count = s.meta.pages.len();
        let enabled = !session(cx, s.meta.id).busy();
        let mut bar = row().justify_center().gap_1().pb_2();
        for (icon, act, ok) in [
            ("plus", Blank(0), true),
            ("up", Move(-1), page > 0),
            ("down", Move(1), page + 1 < count),
            ("copy", Duplicate, true),
            ("rotate", Turn, true),
            ("delete", Remove, count > 1),
        ] {
            bar = bar.child(enabled_button("", icon, act, false, enabled && ok, cx));
        }
        bar
    }
    pub fn pdf_notice(&self, cx: &Cx) -> Option<Div> {
        if self.modal == Modal::PdfPanel(Menu::Header) {
            return None;
        }
        let e = session(cx, self.editing_pdf(cx)?);
        let text = if let Some(err) = &e.error {
            err.as_str()
        } else if let Some(r) = e.snapshot.header_footer.rule()
            && (r
                .ranges
                .last()
                .is_some_and(|v| *v.end() >= e.snapshot.pages.len())
                || r.count(e.snapshot.pages.len()) == 0)
        {
            // 删除物理页不擅自扩大或清空用户指定的范围；提示用户调整，撤销可直接恢复。
            tr("页眉和页脚范围越界")
        } else if e
            .active
            .as_ref()
            .is_some_and(|a| matches!(a.item.mode, PdfReplaceMode::OverlayCover { .. }))
        {
            tr("覆盖仅遮住原文，原文仍可能被搜索")
        } else if e.active.as_ref().is_some_and(|a| a.item.anchor.is_none()) {
            tr("拖动顶部把手移动 · 右侧手柄调宽 · Esc 取消")
        } else if !e.add && e.probe.as_ref().is_some_and(|p| p.overlay_recommended) {
            tr("未找到可安全修改的文字。点击页面使用覆盖改字，原文仍可能被搜索。")
        } else {
            return None;
        };
        let t = theme(cx);
        Some(
            div()
                .absolute()
                .left(px(self.chrome.content.x + 12.))
                .bottom(px(64.))
                .bg(t.elevated)
                .text_color(t.ink)
                .text_size(ui_size(13.))
                .rounded_md()
                .shadow_sm()
                .px_3()
                .py_2()
                .child(text.to_owned()),
        )
    }
    pub fn pdf_panel(&self, menu: Menu, w: &Window, cx: &Cx) -> Div {
        let Some(book) = self.editing_pdf(cx) else {
            return div();
        };
        let e = session(cx, book);
        let t = theme(cx);
        let wide = menu == Menu::Export;
        let width =
            (if wide { 414f32 } else { 250f32 }).min(f32::from(w.viewport_size().width) - 12.);
        let x = self.pdf_menu_x.unwrap_or(if wide {
            500.
        } else if menu == Menu::Pages {
            260.
        } else {
            64.
        });
        let mut d = col()
            .id("pdf-panel-scroll")
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .max_h(px((f32::from(w.viewport_size().height)
                - self.header(cx)
                - 20.)
                .max(90.)));
        match menu {
            Menu::Header => return self.header_panel(w, cx),
            Menu::Pages => {
                use Action::*;
                let page = doc(cx, self.nav.reading().unwrap()).current();
                for (name, glyph, act) in [
                    (tr("缩略图"), "side", Side),
                    (tr("页眉和页脚…"), "file", Menu(self::Menu::Header)),
                    (tr("空白页 · 同当前尺寸"), "plus", Blank(0)),
                    (tr("A4 竖向"), "file", Blank(1)),
                    (tr("A4 横向"), "file", Blank(2)),
                    (tr("从 PDF 插入页面"), "pdf", Import(false)),
                    (tr("插入图片为页"), "picture", Import(true)),
                    (tr("复制当前页"), "copy", Duplicate),
                    (tr("顺时针旋转 90°"), "rotate", Turn),
                    (tr("上移一页"), "up", Move(-1)),
                    (tr("下移一页"), "down", Move(1)),
                    (tr("删除当前页"), "delete", Remove),
                ] {
                    if !e.can_page(act, page) {
                        continue;
                    }
                    d = d.child(button(name, glyph, act, false, cx).justify_start());
                }
            }
            Menu::Fonts => {
                let list = fonts(cx);
                for (i, f) in list.iter().enumerate().filter(|(_, f)| {
                    matches!(
                        f.name.as_str(),
                        "Microsoft YaHei"
                            | "SimSun"
                            | "SimHei"
                            | "KaiTi"
                            | "FangSong"
                            | "LXGW WenKai GB"
                            | "Noto Sans SC"
                            | "Microsoft JhengHei"
                            | "Yu Gothic"
                            | "Meiryo"
                            | "Arial"
                            | "Calibri"
                            | "Times New Roman"
                            | "Segoe UI"
                            | "Consolas"
                            | "DengXian"
                    )
                }) {
                    d = d.child(
                        button(f.label.clone(), "", Action::Font(i), false, cx).justify_start(),
                    );
                }
            }
            Menu::Color | Menu::Fill => {
                let defaults = config::BrushColors::default().pdf_colors;
                let palette = app(cx).config.brushes.pdf_colors;
                let names = [
                    tr("黑色"),
                    tr("白色"),
                    tr("灰色"),
                    tr("米色"),
                    tr("蓝色"),
                    tr("红色"),
                    tr("绿色"),
                    tr("自定义色"),
                ];
                for (i, color) in palette.into_iter().enumerate() {
                    let custom = i + 1 == palette.len();
                    let name = if custom || color == defaults[i] {
                        names[i].to_owned()
                    } else {
                        format!("#{color:06X}")
                    };
                    let action = if custom {
                        Action::CustomColor(menu == Menu::Fill)
                    } else {
                        Action::Color((color << 8 | 255).to_be_bytes(), menu == Menu::Fill)
                    };
                    d = d.child(
                        button(name, "", action, false, cx)
                            .id(("pdf-color", i))
                            .justify_start()
                            .child(overlays::brush::dot(color, custom, 17., t)),
                    );
                }
            }
            Menu::Export => {
                use Action::*;
                let o = &e.options;
                let mut formats = row().gap_1().flex_wrap();
                for (f, name, _) in output::formats() {
                    formats = formats.child(button(name, "", Format(f), o.format == f, cx))
                }
                d = d
                    .p_4()
                    .gap_3()
                    .child(
                        row()
                            .gap_2()
                            .child(icon("save", 17.))
                            .child(tr("另存与导出")),
                    )
                    .child(formats)
                    .child(
                        row().gap_2().child(tr("页码范围")).child(
                            row()
                                .flex_1()
                                .bg(t.chrome)
                                .rounded_md()
                                .px_2()
                                .py_1()
                                .child(self.editor(tr("留空为全部，如 1-3,5"), cx)),
                        ),
                    );
                if e.snapshot.header_footer.rule().is_some() {
                    d = d.child(
                        row()
                            .gap_1()
                            .flex_wrap()
                            .child(button(
                                tr("沿用文档页码"),
                                "",
                                Renumber(false),
                                !o.renumber,
                                cx,
                            ))
                            .child(button(
                                tr("按导出顺序重新编号"),
                                "",
                                Renumber(true),
                                o.renumber,
                                cx,
                            )),
                    );
                }
                if image(o.format) {
                    let mut dpi = row().gap_1().child("DPI");
                    for i in [150, 200, 300] {
                        dpi = dpi.child(button(i.to_string(), "", Dpi(i), i == o.dpi, cx))
                    }
                    d = d.child(dpi).child(
                        div()
                            .text_color(t.muted)
                            .child(tr("多页图片将保存到新建文件夹")),
                    );
                    if o.format != PdfExportFormat::Png {
                        d = d.child(
                            row()
                                .gap_2()
                                .child(tr("质量"))
                                .child(button("", "minus", Quality(-5), false, cx))
                                .child(format!("{}%", o.quality))
                                .child(button("", "plus", Quality(5), false, cx)),
                        );
                    }
                }
                if matches!(o.format, PdfExportFormat::Markdown | PdfExportFormat::Docx) {
                    d = d.child(button(
                        tr("包含图片"),
                        if o.include_images { "check" } else { "" },
                        Images,
                        o.include_images,
                        cx,
                    ));
                }
                if image(o.format) || o.format == PdfExportFormat::Pdf {
                    d = d.child(button(
                        tr("包含标注"),
                        if o.include_annotations { "check" } else { "" },
                        Notes,
                        o.include_annotations,
                        cx,
                    ));
                }
                d = d.child(button(tr("选择保存位置…"), "save", Export, true, cx));
            }
        }
        panel(t)
            .absolute()
            .left(px(x.clamp(
                6.,
                (f32::from(w.viewport_size().width) - width - 6.).max(6.),
            )))
            .top(px(self.header(cx) + 4.))
            .w(px(width))
            .child(d)
    }

    pub(crate) fn set_pdf_color(&mut self, color: u32, fill: bool, w: &mut Window, cx: &mut Cx) {
        self.pdf_action(Action::Color((color << 8 | 255).to_be_bytes(), fill), w, cx);
    }

    fn pdf_action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        use Action::*;
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        if app(cx).blocked() || self.closing.is_some() {
            return;
        }
        let e = session(cx, book);
        if action == Stop {
            if let Some(c) = &e.exporting {
                c.store(true, Ordering::Relaxed)
            }
            return;
        }
        if e.busy() {
            return;
        }
        if let History(redo) = action
            && !e.can_history(redo)
        {
            return;
        }
        if matches!(action, Move(_) | Remove) {
            let i = doc(cx, self.nav.reading().unwrap()).current();
            if !e.can_page(action, i) {
                return;
            }
        }
        if e.active.as_ref().is_some_and(Active::composing) {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        if let CustomColor(fill) = action {
            return self.open_brush(overlays::brush::Target::Pdf(fill), w, cx);
        }
        if !matches!(
            action,
            Format(_) | Dpi(_) | Quality(_) | Notes | Images | Renumber(_) | Export
        ) {
            self.modal = Modal::None;
        }
        match action {
            Done => self.close_plan(save::Target::FinishPdf(book), w, cx),
            Tool(add) => {
                accept(book, false, cx);
                session_mut(cx, book).add = add;
            }
            History(redo) => self.history_pdf(book, redo, cx),
            Save => self.commit_pdf_edit(book, w, cx),
            Menu(self::Menu::Header) => return self.open_header(book, w, cx),
            Menu(m) => {
                if m == self::Menu::Export {
                    self.field = Default::default();
                    self.field.set(&e.page_range);
                    w.focus(&self.focus, cx);
                    accept(book, false, cx);
                }
                self.modal = Modal::PdfPanel(m);
            }
            Accept | Delete => accept(book, action == Delete, cx),
            Side => self.act(Cmd::Drawer(1), w, cx),
            Import(img) => self.import_pdf_pages(book, img, w, cx),
            Blank(_) | Duplicate | Turn | Move(_) | Remove => {
                self.pages_pdf(book, action, vec![], None, cx)
            }
            Export => self.export_pdf(book, cx),
            Renumber(value) => session_mut(cx, book).options.renumber = value,
            Format(f) => session_mut(cx, book).options.format = f,
            Dpi(i) => session_mut(cx, book).options.dpi = i,
            Quality(i) => {
                let o = &mut session_mut(cx, book).options;
                o.quality = o.quality.saturating_add_signed(i).max(1).min(100);
            }
            Notes => {
                let o = &mut session_mut(cx, book).options;
                o.include_annotations = !o.include_annotations;
            }
            Images => {
                let o = &mut session_mut(cx, book).options;
                o.include_images = !o.include_images;
            }
            _ => {
                let font = if let Font(i) = action {
                    fonts(cx).get(i).map(|f| f.name.clone())
                } else {
                    None
                };
                let Some(a) = &mut session_mut(cx, book).active else {
                    return;
                };
                a.update(|item| {
                    let s = &mut item.bx.style;
                    match action {
                        Font(_) => {
                            if let Some(f) = font {
                                s.family = f
                            }
                        }
                        Size(i) => s.size_pt = (s.size_pt + f32::from(i)).clamp(4., 288.),
                        Bold => s.bold = !s.bold,
                        Color(c, false) => s.rgba = c,
                        Color(c, true) => item.mode = PdfReplaceMode::OverlayCover { fill_rgba: c },
                        Align => {
                            s.align = match s.align {
                                PdfTextAlign::Left => PdfTextAlign::Center,
                                PdfTextAlign::Center => PdfTextAlign::Right,
                                _ => PdfTextAlign::Left,
                            }
                        }
                        Cover => {
                            item.mode = match item.mode {
                                PdfReplaceMode::OverlayCover { .. } if item.safe => {
                                    Default::default()
                                }
                                _ => PdfReplaceMode::OverlayCover {
                                    fill_rgba: [255; 4],
                                },
                            }
                        }
                        _ => {}
                    }
                });
                input::preview(book, cx);
            }
        }
        cx.notify();
    }
    pub fn pdf_command(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editing_pdf(cx).is_none() {
            return false;
        }
        let action = match cmd {
            Cmd::SavePdf(false) => Action::Save,
            Cmd::SavePdf(true) => Action::Menu(Menu::Export),
            Cmd::Undo(r) => Action::History(r),
            Cmd::Mark(annotations::Annotate::Undo) => Action::History(false),
            Cmd::Mark(annotations::Annotate::Redo) => Action::History(true),
            _ => return false,
        };
        self.pdf_action(action, w, cx);
        true
    }
    pub fn pdf_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> KeyOutcome {
        let Some(book) = self.editing_pdf(cx) else {
            return KeyOutcome::Ignored;
        };
        let key = k.key.as_str();
        if matches!(self.modal, Modal::PdfPanel(_)) {
            if self.typing() && box_key(k, self.field.is_composing()) == KeyOutcome::PassToIme {
                return KeyOutcome::PassToIme;
            }
            if self.modal == Modal::PdfPanel(Menu::Header) {
                return self.header_key(k, w, cx);
            }
            if key == "escape" {
                self.modal = Modal::None;
                cx.notify();
                return KeyOutcome::Consumed;
            }
            if !self.typing() {
                return KeyOutcome::Consumed;
            }
            if key == "enter" {
                self.pdf_action(Action::Export, w, cx);
                return KeyOutcome::Consumed;
            }
            self.edit_key(key, k.modifiers.control, w, cx);
            return KeyOutcome::Consumed;
        }
        if self.modal != Modal::None {
            return KeyOutcome::Ignored;
        }
        let e = session(cx, book);
        if self.app_fullscreen() && key == "escape" && e.active.is_none() {
            return KeyOutcome::Ignored;
        }
        if e.busy() {
            return if k.modifiers.control {
                KeyOutcome::Ignored
            } else {
                KeyOutcome::Consumed
            };
        }
        if let Some(a) = e
            .active
            .as_ref()
            .filter(|a| Some(a.owner) == self.nav.reading())
        {
            let outcome = box_key(k, a.composing());
            if outcome != KeyOutcome::Consumed {
                return outcome;
            }
            if k.modifiers.control && !k.modifiers.alt && key == "enter" {
                self.pdf_action(Action::Accept, w, cx);
                return KeyOutcome::Consumed;
            }
        }
        if key == "escape" {
            if e.active.is_some() {
                let e = session_mut(cx, book);
                e.active = None;
                e.cursor = CursorHint::Default;
                e.touch();
                cx.refresh_windows()
            } else {
                self.pdf_action(Action::Done, w, cx)
            }
            return KeyOutcome::Consumed;
        }
        if k.modifiers.control && matches!(key, "z" | "y" | "s") {
            let act = match key {
                "s" if k.modifiers.shift => Action::Menu(Menu::Export),
                "s" => Action::Save,
                _ => Action::History(key == "y" || k.modifiers.shift),
            };
            self.pdf_action(act, w, cx);
            return KeyOutcome::Consumed;
        }
        self.edit_box_key(book, k, w, cx)
    }
}
