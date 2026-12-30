//! 选项按目标和来源组合。保留固定页时不会显示重排字号，照片也不假设有 OCR。
use super::*;
use gpui::{ClickEvent, Window};
type Cx<'a> = Context<'a, WorkspaceWindow>;
fn action(
    id: impl Into<gpui::ElementId>,
    name: impl Into<String>,
    active: bool,
    cx: &Cx,
    go: impl Fn(&mut WorkspaceWindow, &mut Window, &mut Cx) + 'static,
) -> gpui::Stateful<Div> {
    let t = theme(cx);
    row()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .text_color(if active { t.accent } else { t.ink })
        .when(active, |b| {
            b.bg(t.soft).font_weight(gpui::FontWeight::SEMIBOLD)
        })
        .hover(move |b| b.bg(mix(t.soft, t.accent, 0.09)).text_color(t.ink))
        .child(name.into())
        .on_click(cx.listener(move |v, _: &ClickEvent, w, cx| {
            go(v, w, cx);
            cx.notify()
        }))
}
fn label(t: Theme, name: &'static str) -> Div {
    div()
        .text_color(t.muted)
        .text_size(ui_size(12.))
        .child(name)
}
fn card(t: Theme) -> Div {
    col()
        .flex_none()
        .gap_3()
        .rounded(px(10.))
        .border_1()
        .border_color(t.line)
        .bg(t.elevated)
        .p_3()
}
fn line(t: Theme, name: &'static str, control: impl IntoElement) -> Div {
    row()
        .flex_none()
        .flex_wrap()
        .gap_1()
        .justify_between()
        .child(label(t, name))
        .child(control)
}
fn choice<T: Copy + PartialEq + 'static>(
    name: &'static str,
    values: impl IntoIterator<Item = (T, String)>,
    field: fn(&mut Options) -> &mut T,
    cx: &Cx,
    current: T,
) -> Div {
    let mut controls = row().flex_wrap().gap_1();
    for (i, (v, s)) in values.into_iter().enumerate() {
        controls = controls.child(action((name, i), s, current == v, cx, move |view, _, _| {
            *field(&mut view.output.o) = v;
            let o = &mut view.output.o;
            if view.output.source.md() && !o.pixels() && o.target != Pdf {
                view.output.chapter = true;
            }
            if o.codec != Codec::Gif && o.layout == Layout::Animation {
                o.layout = Layout::Files;
            }
            if o.codec == Codec::Jpeg && o.matte == 0 {
                o.matte = 1;
            }
        }));
    }
    line(theme(cx), name, controls)
}
fn spin(
    name: &'static str,
    n: u32,
    min: u32,
    max: u32,
    step: u32,
    set: fn(&mut Options, u32),
    cx: &Cx,
) -> Div {
    let mut controls = row().gap_1();
    for (k, delta) in [-(step as i32), -1, 0, 1, step as i32]
        .into_iter()
        .enumerate()
    {
        if delta == 0 {
            controls = controls.child(div().w(px(48.)).text_center().child(n.to_string()));
        } else if step > 1 || k == 1 || k == 3 {
            let value = n.saturating_add_signed(delta).clamp(min, max);
            controls = controls.child(action(
                (name, k),
                format!("{delta:+}"),
                false,
                cx,
                move |v, _, _| set(&mut v.output.o, value),
            ));
        }
    }
    line(theme(cx), name, controls)
}
fn toggle(name: &'static str, value: bool, cx: &Cx, field: fn(&mut Options) -> &mut bool) -> Div {
    div().child(action(
        name,
        format!("{}  {name}", if value { "✓" } else { "○" }),
        value,
        cx,
        move |v, _, _| *field(&mut v.output.o) = !value,
    ))
}
fn title(t: Target, s: Source) -> &'static str {
    match t {
        Pdf if s.count > 0 => tr("原版 PDF"),
        Pdf => tr("可编辑 PDF"),
        Scan => tr("纯图片 PDF"),
        Word => "Word",
        Slides => "PowerPoint",
        Excel => "Excel",
        Csv => "CSV / TSV",
        Json => "JSON / JSONL",
        Txt => "TXT",
        Markdown => "Markdown",
        Image => tr("图片与动画"),
        Original => tr("复制原件"),
    }
}
impl WorkspaceWindow {
    fn output_controls(&self, cx: &Cx) -> Div {
        let st = &self.output;
        let o = &st.o;
        let s = st.source;
        let t = theme(cx);
        let target = o.target;
        let mut basic = card(t);
        let mut more = card(t);
        let mut advanced = 0;
        macro_rules! option {
            ($field:ident,$label:expr,$values:expr) => {
                choice($label, $values, |o| &mut o.$field, cx, o.$field)
            };
        }
        macro_rules! flag {
            ($field:ident,$label:expr) => {
                toggle($label, o.$field, cx, |o| &mut o.$field)
            };
        }
        macro_rules! add {
            ($v:expr) => {{
                advanced += 1;
                more = more.child($v);
            }};
        }
        if st.has_range() {
            let name = if st.chapter {
                tr("章节范围")
            } else if s.photo() {
                tr("帧范围")
            } else {
                tr("页码范围")
            };
            let mut head = row().gap_1().child(label(t, name));
            if s.md() && (o.pixels() || target == Pdf) {
                head = head.child(action(
                    "range-kind",
                    if st.chapter {
                        tr("按页")
                    } else {
                        tr("按章节")
                    },
                    false,
                    cx,
                    |v, _, _| {
                        v.output.chapter = !v.output.chapter;
                        v.field = Default::default();
                    },
                ));
            }
            basic = basic.child(
                row().flex_wrap().gap_2().child(head).child(
                    row()
                        .min_w(px(130.))
                        .flex_1()
                        .h(px(32.))
                        .px_2()
                        .border_1()
                        .border_color(t.line)
                        .rounded(px(6.))
                        .child(self.editor(tr("全部，如 1-3, 5"), cx)),
                ),
            );
        }
        if st.save {
            return basic;
        }
        if s.book() {
            basic = basic.child(option!(
                all,
                tr("工作表"),
                [
                    (false, tr("当前工作表").into()),
                    (true, tr("全部可见工作表").into())
                ]
            ));
        }
        if matches!(target, Word | Slides) && !s.photo() {
            basic = basic.child(option!(
                fixed,
                tr("导出模式"),
                [
                    (false, tr("可编辑重排").into()),
                    (true, tr("保持版式（整页图片）").into())
                ]
            ));
        }
        if target == Slides {
            basic = basic.child(option!(
                wide,
                tr("画幅比例"),
                [(true, "16:9".into()), (false, "4:3".into())]
            ));
        }
        if s.kind == Some(DocumentKind::Presentation)
            && (matches!(target, Word | Slides) || target == Json && o.shape == Shape::Document)
        {
            basic = basic.child(flag!(notes, tr("附带讲者备注")));
        }
        if s.count > 0 {
            basic = basic.child(flag!(
                marks,
                if o.pixels() || target == Pdf {
                    tr("包含标注")
                } else {
                    tr("附带便签文字")
                }
            ));
        }
        let flow =
            s.rich.is_some() && !s.photo() && !(s.rich == Some(RichViewKind::Svg) && o.pixels());
        let typeset = flow && (o.pixels() || target == Pdf);
        if target == Image {
            basic = basic.child(option!(
                codec,
                tr("图片格式"),
                Codec::ALL.map(|c| (c, c.extension().to_uppercase()))
            ));
            if s.photo() || s.rich == Some(RichViewKind::Svg) {
                basic = basic.child(option!(
                    scale,
                    tr("缩放倍率"),
                    [25, 50, 75, 100, 150, 200, 300, 400].map(|n| (n, format!("{n}%")))
                ));
            }
            if o.codec == Codec::Webp {
                basic = basic.child(flag!(lossless, tr("无损压缩")));
            }
            if o.codec == Codec::Ico {
                let mut sizes = row().gap_1().flex_wrap();
                for (i, n) in ICONS.into_iter().enumerate() {
                    sizes = sizes.child(action(
                        ("icon-size", i),
                        n.to_string(),
                        o.icons & (1 << i) != 0,
                        cx,
                        move |v, _, _| v.output.o.icons ^= 1 << i,
                    ));
                }
                basic = basic.child(line(t, tr("图标尺寸"), sizes));
            }
        }
        if !s.photo()
            && !(s.rich == Some(RichViewKind::Svg) && target == Image)
            && (o.pixels()
                || s.count > 0
                    && (target == Word || target == Markdown && o.assets != Assets::Skip))
        {
            basic = basic.child(option!(
                dpi,
                "DPI",
                [72, 150, 200, 300, 600].map(|n| (n, n.to_string()))
            ));
        }
        if typeset || target == Word || target == Scan {
            let mut sheets = vec![(1, "A4".into()), (2, "A5".into()), (3, "Letter".into())];
            if target == Scan && !typeset {
                sheets.insert(0, (0, tr("保持原页尺寸").into()));
            }
            basic = basic.child(option!(paper, tr("纸张"), sheets));
            if o.paper != 0 {
                basic = basic.child(option!(
                    landscape,
                    tr("方向"),
                    [(false, tr("纵向").into()), (true, tr("横向").into())]
                ));
                add!(spin(
                    tr("边距 (mm)"),
                    o.margin,
                    0,
                    50,
                    5,
                    |o, n| o.margin = n,
                    cx
                ));
            }
        }
        if typeset || target == Word && !o.fixed {
            add!(spin(
                tr("正文字号 (pt)"),
                o.size,
                6,
                36,
                2,
                |o, n| o.size = n,
                cx
            ));
        }
        if typeset {
            add!(option!(
                leading,
                tr("行距"),
                [110, 125, 150, 175, 200].map(|n| (n, format!("{n}%")))
            ));
            add!(flag!(numbers, tr("显示页码")));
            if s.kind == Some(DocumentKind::Code)
                || s.native()
                || matches!(
                    s.rich,
                    Some(RichViewKind::Html | RichViewKind::Css | RichViewKind::Svg)
                )
            {
                add!(flag!(wrap, tr("代码折行")));
            }
        }
        if target == Scan {
            if s.photo() {
                basic = basic.child(option!(
                    dpi,
                    "DPI",
                    [72, 150, 200, 300, 600].map(|n| (n, n.to_string()))
                ));
            }
            basic = basic
                .child(option!(
                    jpeg,
                    tr("压缩方式"),
                    [(false, tr("无损 Flate").into()), (true, "JPEG".into())]
                ))
                .child(option!(
                    gray,
                    tr("色彩模式"),
                    [(false, tr("彩色").into()), (true, tr("灰度").into())]
                ));
        }
        if target == Scan && o.jpeg
            || target == Image && (o.codec == Codec::Jpeg || o.codec == Codec::Webp && !o.lossless)
        {
            basic = basic.child(spin(
                tr("质量"),
                o.quality as u32,
                1,
                100,
                10,
                |o, n| o.quality = n as u8,
                cx,
            ));
        }
        if target == Image {
            let mut modes = vec![
                (Layout::Files, tr("逐页新文件夹").into()),
                (Layout::Vertical, tr("纵向拼接").into()),
                (Layout::Horizontal, tr("横向拼接").into()),
            ];
            if o.codec == Codec::Gif {
                modes.push((Layout::Animation, tr("动画").into()));
            }
            if !s.photo() || !s.edit {
                basic = basic.child(option!(layout, tr("多页输出"), modes));
            }
            if matches!(o.layout, Layout::Horizontal | Layout::Vertical) {
                add!(spin(
                    tr("间距 (px)"),
                    o.gap,
                    0,
                    500,
                    10,
                    |o, n| o.gap = n,
                    cx
                ));
                add!(option!(
                    align,
                    tr("对齐"),
                    [
                        (0, tr("起始").into()),
                        (1, tr("居中").into()),
                        (2, tr("末尾").into())
                    ]
                ));
            }
            if o.codec == Codec::Gif && o.layout == Layout::Animation {
                add!(spin(
                    tr("帧间隔 (ms)"),
                    o.delay,
                    10,
                    60000,
                    50,
                    |o, n| o.delay = n,
                    cx
                ));
                add!(flag!(repeat, tr("无限循环")));
            }
            let mut colors = vec![
                (1, tr("白色").into()),
                (2, tr("黑色").into()),
                (3, tr("米色").into()),
            ];
            if o.codec != Codec::Jpeg {
                colors.insert(0, (0, tr("透明").into()));
            }
            add!(option!(matte, tr("背景"), colors));
        }
        if target == Markdown {
            basic = basic.child(option!(
                simple,
                tr("语法"),
                [(false, "GFM".into()), (true, tr("简洁").into())]
            ));
            let mut modes = vec![(Assets::Copy, tr("同级 .assets 目录").into())];
            if !s.photo() {
                modes.push((Assets::Skip, tr("跳过").into()));
            }
            if s.md() && s.kind != Some(DocumentKind::Epub) {
                modes.push((Assets::Link, tr("保留引用").into()));
            }
            basic = basic.child(option!(assets, tr("图片资源"), modes));
        }
        if matches!(target, Excel | Csv) {
            basic = basic.child(flag!(headers, tr("包含首行表头")));
            if target == Excel {
                basic = basic.child(flag!(numeric, tr("识别数值，保留前导零")));
                add!(flag!(freeze, tr("冻结首行")));
                add!(flag!(filter, tr("自动筛选")));
                add!(flag!(width, tr("列宽自适应")));
            } else {
                basic = basic.child(option!(
                    sep,
                    tr("分隔符"),
                    [
                        (',', ",".into()),
                        ('\t', "Tab".into()),
                        (';', ";".into()),
                        ('|', "|".into())
                    ]
                ));
                add!(option!(
                    quotes,
                    tr("引号"),
                    [(false, tr("最少").into()), (true, tr("全部").into())]
                ));
            }
        }
        if target == Json {
            if !s.photo() {
                let mut shapes = vec![
                    (Shape::Document, tr("页面与内容块").into()),
                    (Shape::Records, tr("对象数组").into()),
                    (Shape::Matrix, tr("二维数组").into()),
                ];
                if s.native() {
                    shapes.insert(
                        0,
                        (
                            Shape::Native,
                            if s.rich == Some(RichViewKind::XmlTree) {
                                tr("有序 XML 节点")
                            } else {
                                tr("保留原结构")
                            }
                            .into(),
                        ),
                    );
                }
                basic = basic.child(option!(shape, tr("数据结构"), shapes));
            }
            basic = basic.child(flag!(jsonl, "JSON Lines (.jsonl)"));
            if !o.jsonl {
                basic = basic.child(option!(
                    indent,
                    tr("缩进"),
                    [(0, tr("紧凑").into()), (2, "2".into()), (4, "4".into())]
                ));
            }
            if o.shape == Shape::Records {
                add!(flag!(headers, tr("首行为字段名")));
            }
            if o.shape == Shape::Document || s.book() {
                add!(flag!(meta, tr("包含页码或元信息")));
            }
        }
        if target == Txt {
            if matches!(
                s.rich,
                Some(
                    RichViewKind::Markdown
                        | RichViewKind::JsonTree
                        | RichViewKind::XmlTree
                        | RichViewKind::Delimited(_)
                        | RichViewKind::Html
                        | RichViewKind::Svg
                )
            ) {
                basic = basic.child(flag!(source, tr("直接导出源码")));
            }
            if !o.source && (s.md() || s.count > 0 || s.book()) {
                add!(option!(
                    split,
                    tr("分页分隔"),
                    [
                        (0, tr("空行").into()),
                        (1, tr("换页符").into()),
                        (2, tr("页码标题").into())
                    ]
                ));
            }
        }
        if matches!(target, Txt | Csv | Markdown) {
            let enc = TextEncoding::ALL
                .into_iter()
                .take(if target == Markdown { 2 } else { 9 })
                .map(|v| (v, v.short_label().into()));
            basic = basic
                .child(option!(encoding, tr("编码"), enc))
                .child(option!(
                    crlf,
                    tr("换行符"),
                    [(false, "LF".into()), (true, "CRLF".into())]
                ));
        }
        let mut out = col().gap_2().child(basic);
        if advanced != 0 {
            out = out.child(div().child(action(
                "more-output",
                format!("{}  {}", if st.more { "▾" } else { "▸" }, tr("更多选项")),
                false,
                cx,
                |v, _, _| v.output.more = !v.output.more,
            )));
            if st.more {
                out = out.child(more);
            }
        }
        out
    }
    pub(crate) fn output_sheet(&self, w: &Window, cx: &Cx) -> Div {
        let st = &self.output;
        let s = st.source;
        let o = &st.o;
        let t = theme(cx);
        let size = w.viewport_size();
        let width = px(760.).min(size.width - px(24.));
        let height = px(if st.save { 344. } else { 610. }).min(size.height - px(24.));
        let compact = width < px(570.);
        let mut nav = col()
            .flex_none()
            .gap_1()
            .w(px(if compact { 137. } else { 180. }))
            .p_2();
        let groups = if st.save {
            vec![(
                tr("另存为"),
                vec![Original, if s.fragment { Txt } else { Pdf }],
            )]
        } else {
            vec![
                (tr("文档"), vec![Pdf, Scan, Word, Slides]),
                (tr("数据"), vec![Excel, Csv, Json]),
                (tr("文本"), vec![Markdown, Txt]),
                (tr("图片"), vec![Image]),
            ]
        };
        for (group, targets) in groups {
            nav = nav.child(label(t, group).mt_2().ml_2());
            for target in targets {
                let name = if st.save && target == Txt {
                    tr("当前片段 TXT")
                } else if st.save && target == Pdf {
                    if s.marked {
                        tr("带标注 PDF 副本")
                    } else {
                        tr("当前版式 PDF 副本")
                    }
                } else {
                    title(target, s)
                };
                nav = nav.child(
                    action(
                        ("target", target as usize),
                        name,
                        target == o.target,
                        cx,
                        move |v, _, _| {
                            if v.output.o.target != target {
                                v.output.switch(target);
                                v.field = Default::default();
                            }
                        },
                    )
                    .w_full(),
                );
            }
        }
        let reason = s.issue(o.target);
        let hint = reason.unwrap_or_else(|| match o.target {
            Original => tr("完整复制原文件，不含阅读批注或未保存的修改"),
            Pdf if st.save => tr("保留当前版式与标注，原件不变"),
            Txt if st.save => tr("仅输出当前片段"),
            Pdf if s.count > 0 => tr("保留原页对象，扫描页不会自动识别文字"),
            Pdf => tr("嵌入字体，文字可搜索和复制"),
            Scan => tr("纯图片，不可选择文字"),
            Json if s.photo() => tr("图像清单：帧号和像素尺寸，不含原路径"),
            Word | Slides if o.fixed => tr("每页一张图片，页内文字不可编辑"),
            Word | Slides => tr("重新排版为可编辑内容，布局可能变化"),
            Excel | Csv => tr("优先提取表格；没有表格时按页、行、正文输出"),
            Image if o.layout == Layout::Files => tr("单页生成文件，多页放入同名新文件夹"),
            _ if s.fragment => tr("仅输出当前片段"),
            _ => tr("只新建副本，不改变原文件"),
        });
        let summary = if o.target == Original {
            tr("复制原件").to_string()
        } else {
            let pages = if s.count > 0 {
                select(&self.field.value, s.count)
                    .map(|ids| format!(" · {} / {}", ids.len(), s.count))
                    .unwrap_or_else(|_| format!(" · {}", tr("页码超出范围")))
            } else {
                String::new()
            };
            let mut detail = String::new();
            if matches!(o.target, Txt | Csv | Markdown) {
                detail = format!(
                    " · {} · {}",
                    o.encoding.short_label(),
                    if o.crlf { "CRLF" } else { "LF" }
                );
            } else if o.target == Json && !o.jsonl {
                detail = format!(" · {} {}", tr("缩进"), o.indent);
            } else if o.target == Excel {
                detail = format!(
                    " · {}",
                    if o.all {
                        tr("全部可见工作表")
                    } else {
                        tr("当前工作表")
                    }
                );
            } else if o.target == Slides {
                detail = format!(" · {}", if o.wide { "16:9" } else { "4:3" });
            } else if (s.rich.is_some() && o.target == Pdf)
                || matches!(o.target, Word | Scan)
                || o.target == Image && s.rich.is_some() && s.rich != Some(RichViewKind::Svg)
            {
                let p = o.paper();
                if o.paper != 0 {
                    detail = format!(
                        " · {} · {} × {} mm",
                        ["", "A4", "A5", "Letter"][o.paper],
                        (p.width * 25.4 / 72.).round(),
                        (p.height * 25.4 / 72.).round()
                    );
                }
            }
            if o.pixels() {
                if s.photo() && o.target == Image
                    || s.rich == Some(RichViewKind::Svg) && o.target == Image
                {
                    detail.push_str(&format!(" · {}%", o.scale));
                } else {
                    detail.push_str(&format!(" · {} DPI", o.dpi));
                }
            }
            format!(".{}{pages}{detail}", o.ext())
        };
        let mut config = col()
            .gap_3()
            .p_4()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(ui_size(16.))
                    .child(title(o.target, s)),
            )
            .child(div().text_color(t.muted).child(hint));
        if reason.is_none() && !st.save {
            config = config.child(self.output_controls(cx));
        }
        if s.fragment && !st.save {
            config = config.child(label(t, tr("仅输出当前片段")));
        }
        let mut footer = row()
            .flex_none()
            .h(px(62.))
            .border_t_1()
            .border_color(t.line)
            .gap_2()
            .px_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.muted)
                    .child(summary),
            )
            .child(action(
                "cancel-output",
                tr("取消"),
                false,
                cx,
                |v, w, cx| v.close_export(w, cx),
            ));
        if reason.is_none() {
            footer = footer.child(
                action(
                    "submit-output",
                    if st.save {
                        tr("另存为…")
                    } else {
                        tr("选择位置并导出…")
                    },
                    false,
                    cx,
                    |v, w, cx| v.submit_output(w, cx),
                )
                .bg(t.accent)
                .px_3()
                .py_2()
                .text_color(on_color(t.accent)),
            );
        }
        let name = app(cx)
            .sessions
            .get(&st.id)
            .map(|e| e.title())
            .unwrap_or_default();
        sheet_panel(t, true)
            .absolute()
            .top((size.height - height) / 2.)
            .left((size.width - width) / 2.)
            .w(width)
            .h(height)
            .overflow_hidden()
            .child(
                row()
                    .flex_none()
                    .px_4()
                    .h(px(54.))
                    .gap_3()
                    .border_b_1()
                    .border_color(t.line)
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(ui_size(16.))
                            .child(if st.save {
                                tr("另存为")
                            } else {
                                tr("导出")
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.muted)
                            .child(name),
                    )
                    .child(action("close-output", "×", false, cx, |v, w, cx| {
                        v.close_export(w, cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("output-nav")
                            .overflow_y_scroll()
                            .flex_none()
                            .child(nav),
                    )
                    .child(
                        div()
                            .id(("output-fields", o.target as usize))
                            .overflow_y_scroll()
                            .bg(t.surface)
                            .flex_1()
                            .min_w_0()
                            .child(config),
                    ),
            )
            .child(footer)
    }
    pub(crate) fn output_bar(&self, cx: &Cx) -> Option<Div> {
        let st = &self.output;
        let t = theme(cx);
        let mut bar = row()
            .absolute()
            .right(px(14.))
            .bottom(px(40.))
            .max_w(gpui::relative(0.94))
            .rounded(px(10.))
            .shadow_lg()
            .bg(t.elevated)
            .occlude()
            .border_1()
            .border_color(t.line)
            .p_2()
            .gap_2()
            .child(action(
                "fold-output",
                if st.collapsed { "▸" } else { "▾" },
                true,
                cx,
                |v, _, _| v.output.collapsed = !v.output.collapsed,
            ));
        let msg = match &st.status {
            Status::Running(_, i, n) => {
                if *n == 0 {
                    tr("正在准备导出…").into()
                } else {
                    let fraction = (*i as f32 / *n as f32).clamp(0., 1.);
                    bar = bar.child(
                        div().w(px(85.)).h(px(4.)).rounded_full().bg(t.line).child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(t.accent)
                                .w(gpui::relative(fraction)),
                        ),
                    );
                    format!("{}  {i} / {n}", tr("正在导出"))
                }
            }
            Status::Failed(e) => e.clone(),
            Status::Done(p) => format!(
                "{} · {}",
                if st.save {
                    tr("已另存副本")
                } else {
                    tr("导出完成")
                },
                crate::filename(p)
            ),
            _ => return None,
        };
        if st.collapsed {
            return Some(bar.child(tr("导出")));
        }
        bar = bar.child(div().max_w(px(380.)).min_w_0().child(msg));
        match &st.status {
            Status::Running(stop, ..) => {
                let stop = stop.clone();
                bar = bar.child(action(
                    "stop-output",
                    tr("取消"),
                    false,
                    cx,
                    move |_, _, _| stop.store(true, Ordering::Release),
                ));
                return Some(bar);
            }
            Status::Done(path) => {
                let p = path.clone();
                let dir = path.clone();
                bar = bar
                    .child(action(
                        "open-output",
                        tr("打开文件"),
                        true,
                        cx,
                        move |_, _, cx| cx.open_with_system(&p),
                    ))
                    .child(action(
                        "reveal-output",
                        tr("打开所在目录"),
                        false,
                        cx,
                        move |_, _, cx| cx.reveal_path(&dir),
                    ));
            }
            Status::Failed(_) if self.nav.reading() == Some(st.id) => {
                bar = bar.child(action(
                    "retry-output",
                    tr("修改选项并重试"),
                    true,
                    cx,
                    |v, w, cx| {
                        v.output.status = Status::Idle;
                        let current = Source::read(v.output.id, cx);
                        if v.output.save
                            || current.kind != v.output.source.kind
                            || current.edit != v.output.source.edit
                            || current.rich != v.output.source.rich
                        {
                            return v.begin_output(v.output.save, w, cx);
                        }
                        v.output.source = current;
                        v.field.set(if v.output.chapter {
                            &v.output.o.chapters
                        } else {
                            &v.output.o.range
                        });
                        v.modal = Modal::Export;
                        w.focus(&v.focus, cx);
                    },
                ));
            }
            _ => {}
        }
        Some(
            bar.child(action("dismiss-output", "×", false, cx, |v, _, _| {
                v.output.status = Status::Idle
            })),
        )
    }
}
