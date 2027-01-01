use super::*;
use Action::*;
use gpui::uniform_list;
use std::ops::Range;
type Cx<'a> = Context<'a, WorkspaceWindow>;

fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::Highlight => tr("高亮"),
        Kind::Note => tr("备注"),
        Kind::Underline => tr("下划线"),
        Kind::Strikeout => tr("删除线"),
    }
}
fn position(
    b: Bounds<Pixels>,
    anchor: Bounds<Pixels>,
    width: Pixels,
    height: Pixels,
) -> (Pixels, Pixels) {
    let x = anchor.center().x - b.left() - width * 0.5;
    let above = anchor.top() - b.top() - height - px(7.);
    let below = anchor.bottom() - b.top() + px(7.);
    let y = if above >= px(0.) || below + height > b.size.height && anchor.center().y > b.center().y
    {
        above
    } else {
        below
    };
    (
        x.clamp(px(0.), (b.size.width - width).max(px(0.))),
        y.clamp(px(0.), (b.size.height - height).max(px(0.))),
    )
}
// 按五个 PDF 按钮、实际色槽数和分隔线计宽；窄分栏依次拆为两行、三行。
fn bar_layout(available: Pixels, slots: usize) -> (Pixels, Pixels, u8) {
    let tools = 5. * 30.;
    let colors = slots as f32 * 23.;
    let single = px(tools + colors + 2. * 13. + 16.);
    let double = px((tools + 13.).max(colors) + 16.);
    if available >= single {
        (single, px(43.), 1)
    } else if available >= double {
        (double, px(74.), 2)
    } else {
        (available.min(px(colors.max(90.) + 16.)), px(105.), 3)
    }
}
impl WorkspaceWindow {
    pub fn book_selection(
        &self,
        target: Target,
        b: Bounds<Pixels>,
        caret: Bounds<Pixels>,
        cx: &Cx,
    ) -> Div {
        let t = theme(cx);
        let colors = app(cx).config.brushes.annotation_colors;
        let tool = |n, name, hint, cmd| {
            let button = self.button_in(anim::IconId("selection", name, n), hint, cmd, false, cx);
            #[cfg(all(test, windows))]
            let button = super::probe(button, n);
            button
        };
        let copy = row()
            .flex_none()
            .child(tool(5, "copy", tr("复制|Ctrl+C"), Cmd::Copy))
            .child(tool(6, "web", tr("用 Bing 搜索所选文字 ↗"), Cmd::WebSearch));
        let swatches = annotations::swatches_for(self, Some(target), cx);
        let add = |kind, i| Cmd::Flow(Add(target, kind, colors[i]));
        let marks = row()
            .flex_none()
            .child(tool(7, "underline", tr("下划线"), add(Kind::Underline, 2)))
            .child(tool(8, "strike", tr("删除线"), add(Kind::Strikeout, 3)))
            .child(tool(9, "note", tr("添加备注"), add(Kind::Note, 0)));
        let (width, height, rows) = bar_layout(b.size.width, colors.len());
        let (left, top) = position(b, caret, width, height);
        let body = if rows == 3 {
            col()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .child(copy)
                .child(swatches)
                .child(marks)
        } else if rows == 2 {
            col()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .child(row().child(copy).child(line(t)).child(marks))
                .child(swatches)
        } else {
            row()
                .flex_none()
                .child(copy)
                .child(line(t))
                .child(swatches)
                .child(line(t))
                .child(marks)
        };
        panel(t)
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .h(height)
            .justify_center()
            .child(
                row()
                    .id(("book-options", target.id))
                    .w_full()
                    .px(px(7.))
                    .overflow_x_scroll()
                    .child(body),
            )
    }
    pub fn flow_editor(&self, id: TabId, cx: &Cx) -> Option<Div> {
        if self.modal != Modal::FlowNote(id) || self.nav.reading() != Some(id) {
            return None;
        }
        let s = tab(cx, id).text()?;
        let d = s.marks.draft.as_ref()?;
        let t = theme(cx);
        let b = s.flow.list.viewport_bounds();
        let width = b.size.width.min(px(338.));
        let (left, top) = position(
            b,
            Bounds::new(d.anchor, size(px(1.), px(18.))),
            width,
            px(108.),
        );
        let target = Target {
            id,
            generation: d.generation,
            start: d.mark.start,
            end: d.mark.end,
            edit: Some(d.mark.id),
        };
        let button = |name, hint, action| {
            self.button_in(
                anim::IconId("flow-note", name, id),
                hint,
                Cmd::Flow(action),
                false,
                cx,
            )
        };
        let title = row()
            .w_full()
            .gap_1()
            .child(
                div()
                    .size(px(9.))
                    .bg(rgb(d.mark.rgb))
                    .rounded_full()
                    .flex_none(),
            )
            .child(
                div()
                    .truncate()
                    .flex_1()
                    .min_w_0()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(format!(
                        "{} · {}",
                        label(d.mark.kind),
                        d.mark.excerpt().replace('\n', " ")
                    )),
            )
            .when(d.choices.len() > 1, |r| {
                r.child(d.choices.len().to_string()).child(button(
                    "next",
                    tr("下一条重叠标注"),
                    Next,
                ))
            })
            .child(button("close", tr("放弃备注草稿"), Discard));
        let input = row()
            .w_full()
            .px_2()
            .h(px(30.))
            .rounded_md()
            .bg(t.soft)
            .child(self.editor(tr("添加本地备注…"), cx));
        let actions = row()
            .id(("flow-note-actions", id))
            .w_full()
            .overflow_x_scroll()
            .child(annotations::swatches_for(self, Some(target), cx))
            .child(div().flex_1())
            .when(d.original.is_some(), |r| {
                r.child(button("delete", tr("删除标注"), Delete(d.mark.id)))
            })
            .child(button("check", tr("保存备注|Enter"), Save));
        Some(
            panel(t)
                .absolute()
                .top(top)
                .left(left)
                .w(width)
                .p(px(8.))
                .gap(px(2.))
                .child(title)
                .child(input)
                .child(actions),
        )
    }
    pub fn flow_list(&self, id: TabId, count: usize, cx: &Cx) -> Div {
        if count == 0 {
            return div()
                .p_4()
                .text_color(theme(cx).muted)
                .child(tr("还没有标注"));
        }
        self.side_list(
            id,
            uniform_list(
                ("flow-marks", id),
                count,
                cx.processor(move |v, range: Range<usize>, _, cx| {
                    let t = theme(cx);
                    let s = tab(cx, id).text().unwrap();
                    let f = s.file.borrow();
                    let layer = f.flow_notes.as_ref().unwrap();
                    range
                        .filter_map(|i| {
                            let m = layer.book.marks.get(i)?;
                            let key = m.id;
                            let action = |name, hint, op| {
                                v.button_in(
                                    anim::IconId("flow-entry", name, key as usize),
                                    hint,
                                    Cmd::Flow(op),
                                    false,
                                    cx,
                                )
                            };
                            let heading = row()
                                .w_full()
                                .gap_2()
                                .child(div().size(px(9.)).rounded_full().bg(rgb(m.rgb)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(ui_size(12.))
                                        .text_color(t.muted)
                                        .child(if m.detached {
                                            tr("待重新定位")
                                        } else {
                                            label(m.kind)
                                        }),
                                )
                                .child(action("ink", tr("编辑备注"), Edit(key)))
                                .child(action("delete", tr("删除标注"), Delete(key)));
                            let body = col()
                                .id(("flow-excerpt", key as usize))
                                .w_full()
                                .h(px(46.))
                                .cursor_pointer()
                                .hover(move |r| r.text_color(t.accent))
                                .child(div().truncate().child(m.excerpt().replace('\n', " ")))
                                .when_some(m.note.as_ref(), |r, n| {
                                    r.child(
                                        div()
                                            .truncate()
                                            .text_color(t.muted)
                                            .text_size(ui_size(12.))
                                            .child(n.chars().take(100).collect::<String>()),
                                    )
                                })
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.act(Cmd::Flow(Locate(key)), w, cx)
                                }));
                            #[cfg(all(test, windows))]
                            let body = super::probe(body, 100 + i);
                            Some(
                                col()
                                    .h(px(88.))
                                    .w_full()
                                    .px_3()
                                    .py_1()
                                    .border_b_1()
                                    .border_color(t.line)
                                    .text_size(ui_size(14.))
                                    .line_height(px(21.))
                                    .child(heading)
                                    .child(body),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.list)
            .h_full()
            .min_w_0()
            .flex_1(),
            cx,
        )
    }
}

#[test]
fn split_selection_stays_inside_active_viewport() {
    for (width, expected) in [(160., 3), (210., 2), (450., 1)] {
        let b = Bounds::new(point(px(470.), px(90.)), size(px(width), px(220.)));
        let (w, h, rows) = bar_layout(b.size.width, 5);
        assert_eq!(rows, expected);
        assert!(w >= px(131.));
        for at in [b.origin, b.bottom_right() - point(px(1.), px(22.))] {
            let caret = Bounds::new(at, size(px(1.), px(21.)));
            let (x, y) = position(b, caret, w, h);
            assert!(x >= px(0.) && y >= px(0.) && x + w <= b.size.width && y + h <= b.size.height);
            assert!(if at == b.origin {
                y > caret.size.height
            } else {
                y + h < at.y - b.top()
            });
        }
    }
}
