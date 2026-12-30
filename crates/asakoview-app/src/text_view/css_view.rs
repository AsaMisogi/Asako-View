//! 原生 CSS 浏览器。索引归文件，折叠、选择和草稿归标签；WebView 只占右侧预览区。
//! 所有跳转与改色都用同一次解析的 UTF-8 范围，点击时再次核对修订。
use super::*;
#[cfg(all(test, windows))]
mod tests;
use asakoview_text::css_doc::{CssDoc, Rgba};
use document_preview::resources;
use gpui::uniform_list;
use overlays::studio::Hsv;

#[derive(Default, PartialEq, Clone, Copy)]
enum Panel {
    #[default]
    Colors,
    Vars,
    Rules,
    Expressions,
}
#[derive(Default)]
pub(crate) struct Browser {
    panel: Panel,
    closed: HashSet<usize>,
    frequency: bool,
    selected: usize,
    hit: usize,
    picker: Option<Picker>,
    projection: Option<(ParseKey, String, Vec<Item>)>,
}
struct Picker {
    key: ParseKey,
    range: Range<usize>,
    hsv: Hsv,
    alpha: u8,
    drag: Option<usize>,
}

impl TextSession {
    /// 先撤销最上层的临时操作，再允许 Esc 退出无边框或查找。
    /// 取色只改草稿，取消绝不产生文档撤销记录；收起列表后允许重新挂载原生预览。
    pub(crate) fn dismiss_css_layer(&mut self) -> bool {
        self.css.picker.take().is_some() || std::mem::take(&mut self.page.selecting)
    }

    /// 切换源码时丢弃尚未确认的临时交互，保留已选网页、面板和滚动状态。
    pub(super) fn reset_css_layers(&mut self) {
        self.css.picker = None;
        self.page.selecting = false;
    }
}
#[derive(Clone, Copy)]
enum Item {
    Color(usize),
    Rule(usize),
    Decl(usize),
    Var(usize),
    Expression(usize),
}
fn session(cx: &App, id: TabId) -> &TextSession {
    tab(cx, id).text().unwrap()
}
fn session_mut(cx: &mut App, id: TabId) -> &mut TextSession {
    tab_mut(cx, id).text_mut().unwrap()
}
fn hex([r, g, b, a]: Rgba) -> String {
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}
fn rgb_text([r, g, b, a]: Rgba) -> String {
    if a == 255 {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {:.3})", a as f32 / 255.)
    }
}
fn color(rgba: Rgba) -> gpui::Rgba {
    gpui::rgba(u32::from_be_bytes(rgba))
}
fn chip(rgba: Rgba) -> Div {
    // 透明色以实际 alpha 合成，棋盘不改变剪贴板和写回的颜色。
    div().rounded_md().overflow_hidden().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                if rgba[3] != 255 {
                    for y in 0..(f32::from(b.size.height) / 8.).ceil() as usize {
                        for x in 0..(f32::from(b.size.width) / 8.).ceil() as usize {
                            let origin = b.origin + point(px(x as f32 * 8.), px(y as f32 * 8.));
                            w.paint_quad(gpui::fill(
                                Bounds::new(origin, size(px(8.), px(8.))),
                                rgb(if (x + y) % 2 == 0 { 0xdadce1 } else { 0xfafafa }),
                            ));
                        }
                    }
                }
                w.paint_quad(gpui::fill(b, color(rgba)));
            },
        )
        .size_full(),
    )
}
fn copy(label: &'static str, value: String, cx: &Context<WorkspaceWindow>) -> gpui::Stateful<Div> {
    tool(label, false, cx, move |v, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
        v.notify(tr("已复制"), cx);
    })
}
fn jump(
    id: TabId,
    key: ParseKey,
    at: usize,
    label: String,
    cx: &Context<WorkspaceWindow>,
) -> gpui::Stateful<Div> {
    let t = theme(cx);
    div()
        .id(("css-jump", at))
        .min_w_0()
        .truncate()
        .cursor_pointer()
        .hover(move |d| d.text_color(t.accent).underline())
        .child(label)
        .on_click(cx.listener(move |v, _, w, cx| {
            if session(cx, id).file.borrow().parse_key() == key {
                v.show_source_at(id, at, w, cx);
            }
        }))
}
impl Browser {
    pub(crate) fn showing_vars(&self) -> bool {
        self.panel == Panel::Vars
    }
    /// 只在修订、搜索词或展开集合发生变化时重建行索引。滚动帧只构建屏幕内的行。
    fn project(&mut self, f: &TextFile, doc: &CssDoc, query: &str) -> usize {
        let key = f.parse_key();
        if let Some((k, q, rows)) = &self.projection
            && *k == key
            && q == query
        {
            return rows.len();
        }
        let mut rows = vec![];
        match self.panel {
            Panel::Colors => {
                let mut ids = (0..doc.palette.len()).collect::<Vec<_>>();
                if self.frequency {
                    ids.sort_by_key(|&i| std::cmp::Reverse(doc.palette[i].hits.len()));
                }
                rows.extend(ids.into_iter().map(Item::Color));
            }
            Panel::Vars => rows.extend((0..doc.variables.len()).map(Item::Var)),
            Panel::Expressions => rows.extend((0..doc.expressions.len()).map(Item::Expression)),
            Panel::Rules => {
                for i in doc.visible(f.buf.text(), &self.closed, query) {
                    rows.push(Item::Rule(i));
                    if !self.closed.contains(&i) || !query.is_empty() {
                        rows.extend(doc.rules[i].declarations.iter().copied().map(Item::Decl));
                    }
                }
            }
        }
        let n = rows.len();
        self.projection = Some((key, query.into(), rows));
        n
    }
}
impl WorkspaceWindow {
    fn discover_css(&mut self, id: TabId, cx: &mut Context<Self>) {
        let s = session_mut(cx, id);
        if s.page.discovering {
            return;
        } // 同一文件的发现任务只排一次。
        let Some(path) = s.file.borrow().path.clone() else {
            return;
        };
        s.page.discovering = true;
        let file = Rc::downgrade(&s.file);
        cx.spawn(async move |_, cx| {
            let target = path.clone();
            let list = cx
                .background_spawn(async move { resources::discover(&target) })
                .await;
            cx.update(|cx| {
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                let Some(s) = e.text_mut() else {
                    return;
                };
                if !file.ptr_eq(&Rc::downgrade(&s.file))
                    || s.file.borrow().path.as_ref() != Some(&path)
                {
                    return;
                }
                // 自动选择不会擅自启动浏览器或运行脚本。无引用、无同名时让用户决定。
                if s.page.selected.is_none() {
                    s.page.selected = list
                        .first()
                        .filter(|c| c.linked || c.path.file_stem() == path.file_stem())
                        .map(|c| c.path.clone());
                }
                s.page.options = list;
                cx.notify(owner);
            });
        })
        .detach();
    }
    fn choose_html(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("选择 HTML 文件…").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |v, cx| {
                    if !resources::html(&path) {
                        v.notify(tr("请选择 HTML 网页"), cx);
                        return;
                    }
                    if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut) {
                        s.page.select(path);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
    pub(crate) fn css_body(
        &mut self,
        id: TabId,
        width: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.discover_css(id, cx);
        let t = theme(cx);
        let s = session(cx, id);
        let web = s.page.enabled && s.page.selected.is_some();
        let mut head = strip("css-nav", t);
        for (label, which) in [
            (tr("调色板"), Panel::Colors),
            (tr("变量"), Panel::Vars),
            (tr("选择器"), Panel::Rules),
            (tr("动态颜色"), Panel::Expressions),
        ] {
            head = head.child(tool(label, s.css.panel == which, cx, move |_, _, cx| {
                let b = &mut session_mut(cx, id).css;
                b.panel = which;
                b.projection = None;
                b.picker = None;
            }));
        }
        let title = s
            .page
            .selected
            .as_ref()
            .map(|p| filename(p))
            .unwrap_or_else(|| tr("关联网页").into());
        head = head
            .child(div().flex_1())
            .child(
                row()
                    .id("css-link")
                    .flex_none()
                    .max_w(px(232.))
                    .h(px(26.))
                    .rounded_md()
                    .bg(t.soft)
                    .cursor_pointer()
                    .px_2()
                    .gap_1()
                    .child(div().min_w_0().truncate().child(title))
                    .child("⌄")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let p = &mut session_mut(cx, id).page;
                        p.selecting = !p.selecting;
                        cx.notify();
                    })),
            )
            .child(tool(
                tr("选择 HTML 文件…"),
                false,
                cx,
                move |v, w, cx| v.choose_html(id, w, cx),
            ))
            .child(
                tool(
                    if web {
                        tr("网页：开")
                    } else {
                        tr("网页：关")
                    },
                    web,
                    cx,
                    move |v, w, cx| {
                        let p = &mut session_mut(cx, id).page;
                        if p.selected.is_none() {
                            v.choose_html(id, w, cx);
                        } else {
                            p.enabled = !web;
                            p.selecting = false;
                            if web {
                                p.detach();
                            }
                        }
                    },
                )
                .rounded_full(),
            );
        let mut page = col()
            .relative()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .h_full()
            .bg(t.canvas)
            .overflow_hidden()
            .text_size(ui_size(13.))
            .text_color(t.ink)
            .when(!self.app_fullscreen(), |r| r.child(head));
        if s.page.selecting {
            let mut list = col()
                .id("html-options")
                .max_h(px(196.))
                .overflow_y_scroll()
                .bg(t.surface)
                .flex_none()
                .p_2();
            for (i, c) in s.page.options.iter().enumerate() {
                let path = c.path.clone();
                list = list.child(
                    row()
                        .id(("web-option", i))
                        .h(px(31.))
                        .px_2()
                        .rounded_md()
                        .flex_none()
                        .gap_2()
                        .cursor_pointer()
                        .hover(move |d| d.bg(t.soft))
                        .child(filename(&path))
                        .when(c.linked, |r| {
                            r.child(div().text_color(t.accent).child(tr("已引用")))
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            session_mut(cx, id).page.select(path.clone());
                            cx.notify();
                        })),
                );
            }
            if s.page.options.is_empty() {
                list = list.child(tr("未找到同目录网页"));
            }
            page = page.child(list);
        }
        let stacked = web && width < 720.;
        let native = self.css_native(id, if !web || stacked { width } else { width * 0.5 }, cx);
        let mut body = if stacked { col() } else { row() }
            .w_full()
            .min_h_0()
            .flex_1()
            .child(native);
        if web {
            body = body.child(self.document_body(id, w, cx));
        }
        page.child(body)
    }
    fn css_native(&self, id: TabId, width: f32, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let mut body = col()
            .relative()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .border_r_1()
            .border_color(t.line);
        let s = session_mut(cx, id);
        let f = s.file.borrow();
        let Some(doc) = f.preview.css.as_ref().filter(|_| f.fresh()) else {
            return body.child(div().p_4().child(tr("正在解析…")));
        };
        let b = &mut s.css;
        let query = if s.find.is_some() {
            s.flow.query.as_str()
        } else {
            ""
        };
        let n = b.project(&f, doc, query);
        if b.picker.as_ref().is_some_and(|d| d.key != f.parse_key()) {
            b.picker = None;
        }
        let panel = b.panel;
        let key = f.parse_key();
        drop(f);
        let s = session(cx, id);
        let f = s.file.borrow();
        let doc = f.preview.css.as_ref().unwrap();
        let (cols, scale) = css_metrics(
            width,
            s.flow.zoom_mode,
            s.flow.zoom as f32,
            panel == Panel::Colors,
        );
        let mut bar = strip("css-tools", t);
        match panel {
            Panel::Colors => {
                let by = s.css.frequency;
                bar = bar
                    .child(format!("{} · {n}", tr("颜色")))
                    .child(div().flex_1());
                for (label, frequency) in [(tr("源码顺序"), false), (tr("使用频率"), true)]
                {
                    bar = bar.child(tool(label, by == frequency, cx, move |_, _, cx| {
                        let b = &mut session_mut(cx, id).css;
                        b.frequency = frequency;
                        b.projection = None;
                    }));
                }
            }
            Panel::Vars => {
                bar = bar
                    .child(format!("{} · {n}", tr("变量")))
                    .child(div().flex_1())
                    .child(tr("作用域 / 解析值"));
            }
            Panel::Expressions => {
                bar = bar.child(tr("由页面上下文决定")).child(format!(" · {n}"));
            }
            Panel::Rules => {
                bar = bar.child(tool(tr("搜索"), s.find.is_some(), cx, move |v, w, cx| {
                    v.act(Cmd::Search, w, cx)
                }));
                let total = doc.rules.len();
                for (label, fold) in [(tr("全部展开"), false), (tr("全部折叠"), true)] {
                    bar = bar.child(tool(label, false, cx, move |_, _, cx| {
                        let b = &mut session_mut(cx, id).css;
                        b.closed.clear();
                        if fold {
                            b.closed.extend(0..total);
                        }
                        b.projection = None;
                    }));
                }
                bar = bar.child(format!("{total}")).child(query_label(s));
            }
        }
        body = body.when(!self.app_fullscreen(), |r| r.child(bar));
        if n == 0 {
            return body.child(div().p_4().text_color(t.muted).child(tr("没有匹配的内容")));
        }
        let reading = reading_theme(cx);
        let list = uniform_list(
            ("css-content", id),
            n.div_ceil(cols),
            cx.processor(move |_, range: Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let s = session(cx, id);
                        let f = s.file.borrow();
                        // 相同“复制”按钮在每条变量上都会出现；行号参与 GPUI 状态及无障碍节点身份。
                        let mut line = row()
                            .id(("css-row", i))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .w_full()
                            .px_2()
                            .gap_2()
                            .text_size(px(13. * scale))
                            .h(px(scale
                                * match panel {
                                    Panel::Colors => 133.,
                                    Panel::Vars => 84.,
                                    _ => 37.,
                                }));
                        let Some(doc) = f.preview.css.as_ref().filter(|_| f.parse_key() == key)
                        else {
                            return line;
                        };
                        let Some((_, _, rows)) = &s.css.projection else {
                            return line;
                        };
                        for k in i * cols..(i + 1) * cols {
                            if let Some(&item) = rows.get(k) {
                                line = line.child(item_view(id, item, &f, doc, scale, reading, cx));
                            } else {
                                line = line.child(div().flex_1());
                            }
                        }
                        line
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full();
        body = body.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, e, _, cx| v.reading_press(id, e, cx)),
                )
                .child(list.bg(reading.surface).text_color(reading.ink)),
        );
        if panel == Panel::Colors
            && let Some(swatch) = doc.palette.get(s.css.selected)
        {
            let hit = s.css.hit.min(swatch.hits.len() - 1);
            let selected = &swatch.hits[hit];
            let decl = &doc.declarations[selected.declaration];
            let value = f.buf.text()[selected.span.clone()].to_owned();
            let mut info = strip("swatch-detail", t)
                .child(chip(swatch.rgba).size(px(21.)))
                .child(jump(id, key, selected.span.start, value.clone(), cx))
                .child(copy(tr("原值"), value, cx))
                .child(copy("HEX", hex(swatch.rgba), cx))
                .child(copy("RGB", rgb_text(swatch.rgba), cx));
            if let Some(name) = swatch
                .hits
                .iter()
                .map(|h| &doc.declarations[h.declaration].name)
                .find(|n| n.starts_with("--"))
            {
                info = info.child(copy("var(…)", format!("var({name})"), cx));
            }
            let rgba = swatch.rgba;
            let span = selected.span.clone();
            info = info
                .child(tool(
                    tr("调色"),
                    s.css.picker.is_some(),
                    cx,
                    move |_, _, cx| open_picker(id, key, span.clone(), rgba, cx),
                ))
                .child(rgb_text(rgba))
                .child(decl.name.clone());
            let mut refs =
                strip("css-refs", t).child(format!("{} · {}", tr("引用位置"), swatch.hits.len()));
            // 压缩样式表可能在一行重复同一色上万次。按实际栏宽翻页，
            // 不让每次鼠标悬停都创建所有引用或反复计算整行字符列。
            let per_page = ((width - 160.) / 112.).max(1.) as usize;
            let start = hit / per_page * per_page;
            let count = swatch.hits.len();
            if count > per_page {
                for (label, target) in [
                    ("‹", start.saturating_sub(per_page)),
                    ("›", (start + per_page).min(count - 1)),
                ] {
                    refs = refs.child(tool(label, false, cx, move |_, _, cx| {
                        let b = &mut session_mut(cx, id).css;
                        b.hit = target;
                        b.picker = None;
                    }));
                }
                refs = refs.child(format!(
                    "{}/{}",
                    1 + start / per_page,
                    count.div_ceil(per_page)
                ));
            }
            for (i, h) in swatch.hits.iter().enumerate().skip(start).take(per_page) {
                let at = h.span.start;
                let line = f.buf.line_of(at);
                let label = format!(
                    "{}:{}  {}",
                    line + 1,
                    f.buf.text()[f.buf.line_start(line).unwrap_or(0)..at]
                        .chars()
                        .count()
                        + 1,
                    doc.declarations[h.declaration].name
                );
                refs = refs.child(
                    row()
                        .id(("ref", i))
                        .flex_none()
                        .rounded_md()
                        .px_1()
                        .gap_1()
                        .when(hit == i, |r| r.bg(t.soft).text_color(t.accent))
                        .child(jump(id, key, at, label, cx))
                        .child(
                            div()
                                .id(("pick-hit", i))
                                .px_1()
                                .cursor_pointer()
                                .child("◉")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let b = &mut session_mut(cx, id).css;
                                    b.hit = i;
                                    b.picker = None;
                                    cx.notify();
                                })),
                        ),
                );
            }
            body = body.child(info).child(refs);
            if let Some(draft) = &s.css.picker {
                body = body.child(picker(id, draft, cx));
            }
        }
        body
    }
}
fn query_label(s: &TextSession) -> String {
    if s.find.is_some() {
        s.flow.query.clone()
    } else {
        String::new()
    }
}
fn css_metrics(
    w: f32,
    mode: Option<config::PictureZoomMode>,
    manual: f32,
    colors: bool,
) -> (usize, f32) {
    use config::PictureZoomMode::*;
    let span = (w - 16.).max(1.);
    let min = match mode {
        Some(FitWidth) => 0.86,
        Some(FitWindow) => 0.93,
        Some(ActualSize) => 1.,
        None => manual,
    };
    let cols = if colors {
        ((span / (150. * min)).floor() as usize).max(1)
    } else {
        1
    };
    let scale = match mode {
        Some(FitWidth | FitWindow) if colors => (span / (cols as f32 * 150.)).clamp(min, 1.12),
        Some(FitWidth | FitWindow) => (span / 580.).clamp(min, 1.),
        _ => min,
    };
    (cols, scale)
}
fn item_view(
    id: TabId,
    item: Item,
    f: &TextFile,
    doc: &CssDoc,
    scale: f32,
    t: Theme,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let key = f.parse_key();
    let text = f.buf.text();
    let s = session(cx, id);
    let tile = row()
        .min_w_0()
        .flex_1()
        .gap_2()
        .px_2()
        .bg(t.surface)
        .border_b_1()
        .border_color(t.line);
    match item {
        Item::Color(i) => {
            let sw = &doc.palette[i];
            let rgba = sw.rgba;
            let span = sw.hits[0].span.clone();
            let raw = text[span.clone()].to_owned();
            let tip = format!(
                "{raw} · {} · {} × {}",
                hex(rgba),
                rgb_text(rgba),
                sw.hits.len()
            );
            let active = s.css.selected == i;
            div().min_w_0().flex_1().child(
                col()
                    .id(("css-color", i))
                    .w_full()
                    .p_1()
                    .rounded_lg()
                    .bg(t.surface)
                    .border_1()
                    .border_color(if active { t.accent } else { t.line })
                    .hover(move |d| d.border_color(t.accent))
                    .cursor_pointer()
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    .child(
                        chip(rgba)
                            .w_full()
                            .h(px(65. * scale))
                            .id(("swatch", i))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let b = &mut session_mut(cx, id).css;
                                b.selected = i;
                                b.hit = 0;
                                open_picker(id, key, span.clone(), rgba, cx);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        row()
                            .px_1()
                            .h(px(26.))
                            .justify_between()
                            .child(hex(rgba))
                            .child(
                                div()
                                    .text_color(t.muted)
                                    .child(format!("×{}", sw.hits.len())),
                            ),
                    )
                    .child(
                        div()
                            .px_1()
                            .truncate()
                            .text_size(px(12. * scale))
                            .text_color(t.muted)
                            .child(raw),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let b = &mut session_mut(cx, id).css;
                        b.selected = i;
                        b.hit = 0;
                        b.picker = None;
                        cx.notify();
                    })),
            )
        }
        Item::Expression(i) => {
            let hit = &doc.expressions[i];
            let raw = &text[hit.span.clone()];
            tile.h_full()
                .child(
                    div()
                        .text_color(t.accent)
                        .child(raw.split('(').next().unwrap_or("").to_owned()),
                )
                .child(jump(id, key, hit.span.start, raw.into(), cx))
        }
        Item::Var(i) => {
            let v = &doc.variables[i];
            let d = &doc.declarations[v.definition];
            let r = &doc.rules[d.rule];
            let mut details = col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    row()
                        .gap_2()
                        .child(jump(id, key, d.span.start, v.name.clone(), cx))
                        .child(
                            div()
                                .min_w_0()
                                .text_color(t.muted)
                                .truncate()
                                .child(text[r.header.clone()].to_string()),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .child(if text[d.value.clone()] == v.resolved {
                            v.resolved.clone()
                        } else {
                            format!("{} → {}", &text[d.value.clone()], v.resolved)
                        }),
                );
            let mut status = if v.cycle {
                tr("循环引用").to_string()
            } else if !v.missing.is_empty() {
                format!("{} · {}", tr("未定义"), v.missing.join(", "))
            } else if r.property.is_some() {
                r.declarations
                    .iter()
                    .map(|&i| text[doc.declarations[i].span.clone()].to_string())
                    .collect::<Vec<_>>()
                    .join(" · ")
            } else {
                String::new()
            };
            if let Some(value) = s.page.computed.get(i).filter(|_| s.page.enabled) {
                if !status.is_empty() {
                    status.push_str("   ·   ");
                }
                status.push_str(&format!("DOM · {value}"));
            }
            if !status.is_empty() {
                details = details.child(
                    div()
                        .text_size(px(12. * scale))
                        .text_color(t.accent)
                        .truncate()
                        .child(status),
                );
            }
            tile.h_full()
                .when_some(v.color, |r, c| r.child(chip(c).size(px(32.))))
                .child(details)
                .child(div().id(("copy-var", i)).child(copy(
                    "var(…)",
                    format!("var({})", v.name),
                    cx,
                )))
        }
        Item::Rule(i) => {
            let rule = &doc.rules[i];
            let fold = s.css.closed.contains(&i) && query_label(s).is_empty();
            tile.h_full()
                .pl(px(10. + rule.depth as f32 * 16.))
                .bg(t.soft)
                .child(
                    div()
                        .id(("css-fold", i))
                        .size(px(20.))
                        .cursor_pointer()
                        .child(disclosure_arrow(!fold, None, true, t.accent))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let b = &mut session_mut(cx, id).css;
                            if !b.closed.remove(&i) {
                                b.closed.insert(i);
                            }
                            b.projection = None;
                            cx.notify();
                        })),
                )
                .child(jump(
                    id,
                    key,
                    rule.header.start,
                    text[rule.header.clone()].to_owned(),
                    cx,
                ))
                .child(
                    div()
                        .text_color(t.muted)
                        .child(rule.declarations.len().to_string()),
                )
        }
        Item::Decl(i) => {
            let d = &doc.declarations[i];
            tile.h_full()
                .pl(px(40. + doc.rules[d.rule].depth as f32 * 16.))
                .children(
                    d.colors
                        .iter()
                        .map(|&i| chip(doc.palette[i].rgba).size(px(15.))),
                )
                .child(jump(
                    id,
                    key,
                    d.span.start,
                    format!("{}: {}", d.name, &text[d.value.clone()]),
                    cx,
                ))
                .when(d.important, |r| {
                    r.child(
                        div()
                            .px_1()
                            .rounded_md()
                            .bg(t.soft)
                            .text_color(t.accent)
                            .child("!important"),
                    )
                })
        }
    }
}
fn open_picker(id: TabId, key: ParseKey, range: Range<usize>, rgba: Rgba, cx: &mut App) {
    let b = &mut session_mut(cx, id).css;
    b.picker = Some(Picker {
        key,
        range,
        hsv: Hsv::from_rgb(u32::from_be_bytes(rgba) >> 8),
        alpha: rgba[3],
        drag: None,
    });
}
impl Picker {
    fn value(&self) -> Rgba {
        ((self.hsv.rgb() << 8) | u32::from(self.alpha)).to_be_bytes()
    }
    fn pick(&mut self, k: usize, b: Bounds<Pixels>, p: Point<Pixels>) {
        let x = ((p.x - b.left()) / b.size.width).clamp(0., 1.);
        let y = ((p.y - b.top()) / b.size.height).clamp(0., 1.);
        if k == 2 {
            self.alpha = (x * 255.).round() as u8;
        } else {
            self.hsv.set(k == 1, x, y);
        }
    }
}
fn picker(id: TabId, d: &Picker, cx: &Context<WorkspaceWindow>) -> Div {
    let t = theme(cx);
    let value = d.value();
    let hsv = d.hsv;
    // 保留每个滑轨的实际触控高度；矮窗由外层滚动，不把色盘压成零高。
    let mut body = col().flex_none().gap_2().p_3().bg(t.surface);
    for k in 0..3 {
        let owner = cx.entity_id();
        body = body.child(
            div()
                .w_full()
                .rounded_md()
                .overflow_hidden()
                .cursor_pointer()
                .h(px(if k == 0 { 120. } else { 18. }))
                .child(
                    gpui::canvas(
                        |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                        move |b, hit, w, _| {
                            if k < 2 {
                                hsv.paint(k == 1, b, w);
                            } else {
                                let mut solid = value;
                                solid[3] = 255;
                                w.paint_quad(gpui::fill(
                                    b,
                                    gpui::linear_gradient(
                                        90.,
                                        gpui::linear_color_stop(t.soft, 0.),
                                        gpui::linear_color_stop(color(solid), 1.),
                                    ),
                                ));
                                let x = b.left() + b.size.width * (value[3] as f32 / 255.);
                                // 滑块下的实际颜色由用户选择，单色游标会在同色端消失。
                                // 黑白双线在任意亮度都保留轮廓，端点也能看到一半标记。
                                for (half, ink) in [(3., rgb(0)), (1.5, rgb(0xffffff))] {
                                    w.paint_quad(gpui::fill(
                                        Bounds::new(
                                            point(x - px(half), b.top()),
                                            size(px(2. * half), b.size.height),
                                        ),
                                        ink,
                                    ));
                                }
                            }
                            w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                                if phase.capture()
                                    && e.button == MouseButton::Left
                                    && hit.id.is_hovered(w)
                                    && b.contains(&e.position)
                                    && let Some(d) = &mut session_mut(cx, id).css.picker
                                {
                                    d.drag = Some(k);
                                    d.pick(k, b, e.position);
                                    cx.notify(owner);
                                    cx.stop_propagation();
                                }
                            });
                            w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                                if phase.capture()
                                    && e.pressed_button == Some(MouseButton::Left)
                                    && let Some(d) = &mut session_mut(cx, id).css.picker
                                    && d.drag == Some(k)
                                {
                                    d.pick(k, b, e.position);
                                    cx.notify(owner);
                                    cx.stop_propagation();
                                }
                            });
                            w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                                if phase.capture()
                                    && e.button == MouseButton::Left
                                    && let Some(d) = &mut session_mut(cx, id).css.picker
                                    && d.drag == Some(k)
                                {
                                    d.drag = None;
                                    cx.notify(owner);
                                    cx.stop_propagation();
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
        );
    }
    body = body.child(
        row()
            .gap_2()
            .child(chip(value).size(px(24.)))
            .child(hex(value))
            .child(div().flex_1())
            .child(tool(tr("取消"), false, cx, move |_, _, cx| {
                session_mut(cx, id).css.picker = None
            }))
            .child(tool(tr("应用"), true, cx, move |_, _, cx| {
                commit_color(id, cx)
            })),
    );
    // 关联网页在窄窗中上下分屏，原来固定的 83px 底边距会把色盘顶出裁剪区。
    // 面板限制在本栏之内，既不能被 WebView2 遮住，也不能挡住相邻栏的输入。
    let sheet = col()
        .id(("css-color-picker", id as usize))
        .w(px(275.))
        .max_w_full()
        .max_h_full()
        .rounded_lg()
        .border_1()
        .border_color(t.line)
        .shadow_lg()
        .overflow_y_scroll()
        .occlude()
        .child(body);
    col()
        .absolute()
        .inset_0()
        .p_2()
        .justify_center()
        .child(sheet)
}
/// 拖动只改草稿；确认时执行一次非合并替换，撤销精确恢复原始写法和空白。
pub(super) fn commit_color(id: TabId, cx: &mut App) {
    let Some(d) = session_mut(cx, id).css.picker.take() else {
        return;
    };
    if session(cx, id).file.borrow().parse_key() != d.key {
        return;
    }
    let value = hex(d.value());
    text_editor::replace(id, d.range, &value, false, cx);
}
