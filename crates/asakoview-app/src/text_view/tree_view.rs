//! 树只绘制投影内的可见行。节点 ID、字节范围和行号是三套不同坐标；
//! 搜索、面包屑和源码互跳都通过同一条 reveal 路径，不重排用户文件。
use super::*;
use asakoview_text::{
    TokenKind as Token,
    tree_doc::{GROUP, Kind, Row, TreeDoc},
};

fn reveal(s: &mut TextSession, id: usize) {
    let f = s.file.borrow();
    let Some(doc) = &f.preview.tree else { return };
    let Some(node) = doc.nodes.get(id) else {
        return;
    };
    s.flow.move_to(node.source_span.start, false);
    let p = &mut s.structured.projection;
    p.reveal(doc, &[id]);
    s.flow.reset(p.rows.len(), p.index(doc, id));
}
/// 排版操作不占用事件线程；错误保持原件及定位能力，成功后以同一节点为锚点。
pub(super) fn format_document(id: TabId, pretty: bool, cx: &mut Context<WorkspaceWindow>) {
    let s = tab(cx, id).text().unwrap();
    let file = s.file.clone();
    let f = file.borrow();
    let Some(doc) = f.preview.tree.clone() else {
        return;
    };
    let key = f.parse_key();
    let text = f.buf.text().to_string();
    let target = doc.at(s.flow.head);
    drop(f);
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_spawn(async move {
                let output = doc.format(&text, pretty)?;
                let next = if doc.is_xml() {
                    TreeDoc::xml(&output)?
                } else {
                    TreeDoc::json(&output)?
                };
                let caret = if doc.is_xml() {
                    // XML 排版可能增加缩进文本节点，按有效标记的序号而非旧 ID 寻址。
                    let ordinal = doc.nodes[..target]
                        .iter()
                        .filter(|n| n.kind != Kind::Text)
                        .count();
                    next.nodes
                        .iter()
                        .filter(|n| n.kind != Kind::Text)
                        .nth(ordinal)
                } else {
                    next.nodes.get(target)
                }
                .map_or(0, |n| n.source_span.start);
                Ok::<_, asakoview_text::tree_doc::Problem>((output, caret))
            })
            .await;
        let _ = this.update(cx, |this, cx| {
            if !app(cx)
                .sessions
                .get(&id)
                .and_then(TabEntry::text)
                .is_some_and(|s| Rc::ptr_eq(&s.file, &file))
                || file.borrow().parse_key() != key
            {
                return this.notify(tr("文档已变化，未应用排版"), cx);
            }
            match result {
                Ok((output, at)) => text_editor::apply_format(id, &output, at, cx),
                Err(e) => this.notify(tr(e.message), cx),
            }
        });
    })
    .detach();
}

pub(super) fn controls(
    id: TabId,
    s: &TextSession,
    f: &TextFile,
    doc: &TreeDoc,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let t = theme(cx);
    let text = f.buf.text();
    let selected = doc.at(s.flow.head);
    let mut bar = strip("tree-actions", t);
    for (depth, label) in [
        (usize::MAX, tr("展开全部")),
        (0, tr("折叠全部")),
        (1, tr("1 层")),
        (2, tr("2 层")),
        (3, tr("3 层")),
    ] {
        bar = bar.child(tool(label, false, cx, move |_, _, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            let f = s.file.borrow();
            let Some(doc) = &f.preview.tree else { return };
            let p = &mut s.structured.projection;
            p.level(doc, depth);
            s.flow.move_to(0, false);
            s.flow.reset(p.rows.len(), 0);
        }));
    }
    bar = bar.child(line(t));
    for (pretty, label) in [(true, tr("格式化")), (false, tr("压缩"))] {
        bar = bar.child(tool(label, false, cx, move |_, _, cx| {
            format_document(id, pretty, cx)
        }));
    }
    if s.find.is_some() {
        bar = bar.child(line(t)).child(tool(
            tr("精确匹配"),
            s.structured.exact,
            cx,
            move |this, _, cx| this.toggle_tree_match(id, cx),
        ));
    }
    let mut crumbs = row()
        .id("tree-path")
        .min_w_0()
        .flex_1()
        .overflow_x_scroll()
        .whitespace_nowrap();
    for i in doc.ancestors(selected) {
        let segment = if i == 0 {
            if doc.is_xml() {
                "XPath".to_string()
            } else {
                "JSON Pointer".into()
            }
        } else {
            doc.segment(text, i)
        };
        crumbs = crumbs.when(i != 0, |d| d.child("/")).child(
            row()
                .id(("ancestor", i))
                .flex_none()
                .px_1()
                .h(px(23.))
                .rounded_md()
                .text_color(if i == selected { t.accent } else { t.muted })
                .cursor_pointer()
                .hover(move |b| b.bg(t.soft))
                .child(segment)
                .on_click(cx.listener(move |_, _, _, cx| {
                    reveal(tab_mut(cx, id).text_mut().unwrap(), i);
                    cx.notify();
                })),
        );
    }
    let mut actions = row().flex_none().gap_1();
    for (path, label) in [(false, tr("复制值")), (true, tr("复制路径"))] {
        actions = actions.child(tool(label, false, cx, move |this, _, cx| {
            let s = tab(cx, id).text().unwrap();
            let f = s.file.borrow();
            let Some(doc) = &f.preview.tree else { return };
            let i = doc.at(s.flow.head);
            let value = if path {
                doc.path(f.buf.text(), i)
            } else {
                doc.value(f.buf.text(), i).into_owned()
            };
            drop(f);
            state(cx).next_copy();
            cx.write_to_clipboard(ClipboardItem::new_string(value));
            this.notify(tr("已复制"), cx);
        }));
    }
    actions = actions.child(tool(tr("定位源码"), true, cx, move |this, w, cx| {
        this.toggle_mode(w, cx)
    }));
    col().w_full().flex_none().child(bar).child(
        row()
            .w_full()
            .min_w_0()
            .h(px(36.))
            .px_2()
            .border_b_1()
            .border_color(t.line)
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .child(crumbs)
            .child(actions),
    )
}

/// 超长值只摘取一屏；复制、搜索和定位仍使用完整的源码范围。
fn preview(v: &str) -> String {
    let end = v.floor_char_boundary(512);
    let mut text = v[..end].replace('\n', " ↵ ");
    if end < v.len() {
        text.push('…')
    }
    text
}
impl Painter<'_> {
    pub(super) fn tree_row(
        &self,
        s: &TextSession,
        file: &TextFile,
        doc: &TreeDoc,
        index: usize,
    ) -> Div {
        let p = &s.structured.projection;
        let Some(&row_id) = p.rows.get(index) else {
            return div();
        };
        let id = self.fmt.id;
        let text = file.buf.text();
        let t = self.fmt.t;
        let em = self.fmt.size;
        let (i, group) = match row_id {
            Row::Node(i) => (i, None),
            Row::Group(i, j) => (i, Some(j)),
        };
        let n = &doc.nodes[i];
        let depth = n.depth + usize::from(group.is_some());
        let selected = group.is_none() && doc.at(s.flow.head) == i;
        let matches = group.is_none() && s.structured.hits.binary_search(&i).is_ok();
        let branch = n.child_count != 0;
        let open = p.open(doc, row_id);
        let (key, badge, value, token) = if let Some(j) = group {
            (
                format!(
                    "[{}..{}]",
                    j * GROUP,
                    ((j + 1) * GROUP).min(n.child_count) - 1
                ),
                String::new(),
                String::new(),
                Token::Comment,
            )
        } else {
            let mut name = preview(&doc.name(text, i));
            let (badge, token) = match n.kind {
                Kind::Object => (format!("{{{}}}", n.child_count), Token::Key),
                Kind::Array => (format!("[{}]", n.child_count), Token::Type),
                Kind::Document => ("XML".into(), Token::Tag),
                Kind::Element => {
                    name = format!("<{name}>");
                    (format!("{}", n.child_count), Token::Tag)
                }
                Kind::Attribute => {
                    name = format!("@{name}");
                    ("=".into(), Token::String)
                }
                Kind::Text => ("#text".into(), Token::String),
                Kind::CData => ("CDATA".into(), Token::Code),
                Kind::Comment => ("<!-- -->".into(), Token::Comment),
                Kind::Declaration | Kind::Pi => ("<? ?>".into(), Token::Keyword),
                Kind::Number => ("123".into(), Token::Number),
                Kind::String => ("Aa".into(), Token::String),
                Kind::Bool => ("T/F".into(), Token::Keyword),
                Kind::Null => ("null".into(), Token::Comment),
            };
            if !doc.is_xml() {
                if i == 0 {
                    name = "$".into()
                } else if n.name_span.is_empty() {
                    name = format!("[{}]", n.index)
                } else if name.is_empty() {
                    name = "\"\"".into()
                }
                if n.occurrence > 1 {
                    name.push_str(&format!(" · #{}", n.occurrence));
                }
            }
            let value = match n.kind {
                Kind::Document | Kind::Object | Kind::Array | Kind::Null => String::new(),
                Kind::Element => doc
                    .children(i)
                    .take_while(|&c| doc.nodes[c].kind == Kind::Attribute)
                    .take(3)
                    .map(|c| preview(&text[doc.nodes[c].source_span.clone()]))
                    .collect::<Vec<_>>()
                    .join("  "),
                Kind::String => format!("\"{}\"", preview(&doc.value(text, i))),
                _ => preview(&doc.value(text, i)),
            };
            (name, badge, value, token)
        };
        let tone = syntax_theme::pigment(t, token);
        let view = self.fmt.view.clone();
        use config::PictureZoomMode::*;
        let available = self.fmt.width.max(1.);
        // 适宽优先给值留位，适窗则把缩进和行距压到仍易辨认的范围。
        let (line, indent, budget, key_ratio) = match s.flow.zoom_mode {
            Some(FitWidth) => (1.85, 1., 0.24, 0.36),
            Some(FitWindow) => (1.7, 1.1, 0.32, 0.45),
            _ => (1.85, 1.25, 0.55, 0.53),
        };
        let h = (em * line).max(if s.flow.zoom_mode == Some(FitWindow) {
            26.
        } else {
            30.
        });
        let level = (em * indent).clamp(12., 28.);
        let levels = depth.min(((available - 140.).max(0.) * budget / level) as usize);
        let key_width = ((available - level * levels as f32 - 38.) * key_ratio).max(54.);
        let start = s
            .structured
            .arrow
            .filter(|(r, _)| *r == row_id)
            .map(|(_, at)| at);
        let mut content = row()
            .id(("node", index))
            .h(px(h))
            .w_full()
            .overflow_hidden()
            .px_2()
            .gap_1()
            .cursor_pointer()
            .border_l_2()
            .border_color(if selected { t.accent } else { t.surface })
            .bg(if matches {
                t.reading
                    .map_or(mix(t.surface, rgb(0xf2ac34), 0.23), |p| p.current)
            } else if selected {
                t.soft
            } else {
                t.surface
            })
            .hover(move |d| d.bg(mix(t.surface, t.accent, 0.09)))
            .font_family(self.fmt.mono.clone())
            .text_size(px(em))
            .text_color(t.ink)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, _| {
                        for k in 0..levels {
                            let x = b.left() + px(level * k as f32 + 11.);
                            w.paint_quad(gpui::fill(
                                Bounds::new(point(x, b.top()), size(px(1.), b.size.height)),
                                t.line,
                            ));
                        }
                    },
                )
                .w(px(level * levels as f32))
                .h_full()
                .flex_none(),
            )
            .child(
                row()
                    .w(px(18.))
                    .flex_none()
                    .justify_center()
                    .when(branch, |d| {
                        d.child(disclosure_arrow(open, start, self.fmt.still, t.muted))
                    }),
            )
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                let _ = view.update(cx, |this, cx| {
                    if !matches!(this.modal, Modal::None | Modal::Search) {
                        return;
                    }
                    this.modal = Modal::None;
                    w.focus(&this.focus, cx);
                    let s = tab_mut(cx, id).text_mut().unwrap();
                    let f = s.file.borrow();
                    let Some(doc) = &f.preview.tree else { return };
                    let Some(n) = doc.nodes.get(i) else { return };
                    s.flow.move_to(n.source_span.start, false);
                    if branch {
                        let top = s.flow.list.logical_scroll_top();
                        let p = &mut s.structured.projection;
                        p.toggle(doc, row_id);
                        s.structured.arrow = Some((row_id, Instant::now()));
                        s.flow.list.reset(p.rows.len());
                        s.flow.list.scroll_to(top);
                    }
                    drop(f);
                    cx.notify();
                });
                cx.stop_propagation();
            });
        if !key.is_empty() {
            content = content.child(
                div()
                    .max_w(px(key_width))
                    .truncate()
                    .text_color(syntax_theme::pigment(t, Token::Key))
                    .font_weight(FontWeight::MEDIUM)
                    .child(key),
            );
        }
        if !badge.is_empty() {
            content = content.child(
                row()
                    .flex_none()
                    .px(px(6.))
                    .mx_1()
                    .rounded(px(5.))
                    .h(px(em * 1.28))
                    .text_color(tone)
                    .bg(t.reading.map_or(mix(t.surface, tone, 0.10), |p| p.code))
                    .text_size(px((em * 0.77).max(11.)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(badge),
            );
        }
        if !value.is_empty() {
            content = content.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tone)
                    .child(value),
            );
        }
        div().w_full().child(content)
    }
}
