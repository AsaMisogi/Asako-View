//! 目录和缩略图共用固定高度虚拟列表，列表测量阶段不发起整书请求。
use super::*;
use gpui::{ScrollStrategy, img, uniform_list};
use std::ops::Range;
impl WorkspaceWindow {
    pub fn sidebar(&mut self, id: TabId, v: &ViewportState, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let s = doc(cx, id);
        let mut tabs = row()
            .p(px(3.))
            .bg(t.chrome)
            .border_1()
            .border_color(t.line)
            .rounded(px(12.))
            .m(px(10.))
            .flex_none();
        let counts = [
            s.meta.outline.len(),
            s.meta.pages.len(),
            app(cx).notes.list(&s.meta).len(),
        ];
        for (i, name) in [tr("目录"), tr("缩略图"), tr("标注")]
            .into_iter()
            .enumerate()
        {
            // 页签保留固定语义编号，隐藏目录时缩略图仍是 Drawer(1)。
            if !Cmd::Drawer(i).supported(s.capabilities()) {
                continue;
            }
            let active = self.drawer == i;
            let total = counts[i];
            tabs = tabs.child(
                row()
                    .id(("side", i))
                    .flex_1()
                    .gap(px(4.))
                    .justify_center()
                    .rounded(px(9.))
                    .h(px(30.))
                    .cursor_pointer()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .when(active, |r| {
                        r.bg(t.elevated).shadow_sm().text_color(t.accent)
                    })
                    .hover(move |r| r.text_color(t.accent).bg(t.elevated))
                    .active(move |r| r.bg(t.line))
                    .child(name)
                    .child(
                        mono(cx)
                            .rounded_full()
                            .px(px(4.))
                            .text_size(ui_size(11.))
                            .bg(if active { t.soft } else { t.canvas })
                            .child(if total > 9999 {
                                "9k+".into()
                            } else {
                                total.to_string()
                            }),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(format!("{name} · {total}"))).into())
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Drawer(i), w, cx))),
            );
        }
        let mut panel = col()
            .w(px(anim::SIDE))
            .h_full()
            .min_h_0()
            .flex_none()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .child(tabs);
        if self.drawer == 1 && self.editing_pdf(cx).is_some() {
            panel = panel.child(self.pdf_sidebar(cx));
        }
        let pages = s.meta.pages.len();
        let outline = &s.meta.outline;
        let current = s.current_at(v);
        let spread = s.layout.spread_range(current);
        let thumb = self.drawer == 1;
        // 仅在目录页签下计算当前高亮章节，避免在缩略图/标注页签每帧全扫数千项大纲。
        let chapter = (self.drawer == 0)
            .then(|| {
                outline
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| item.page.filter(|p| *p <= current).map(|p| (p, i)))
                    .max()
                    .map(|(_, i)| i)
            })
            .flatten();
        if self.drawer == 2 && !app(cx).notes.list(&s.meta).is_empty() {
            return panel.child(self.marks_panel(id, cx));
        }
        if self.drawer == 2 || (!thumb && outline.is_empty()) {
            let (name, title, help) = if self.drawer == 2 {
                ("note", tr("还没有标注"), tr("高亮与批注将汇集在这里"))
            } else {
                ("book", tr("本书没有目录"), tr("可以使用缩略图快速翻页"))
            };
            return panel.child(
                col()
                    .items_center()
                    .gap_2()
                    .mt(px(82.))
                    .text_color(t.muted)
                    .child(icon(name, 28.).text_color(t.muted))
                    .child(div().mt_2().text_color(t.ink).child(title))
                    .child(div().text_size(ui_size(12.)).child(help)),
            );
        }
        let index = if thumb { current } else { chapter.unwrap_or(0) };
        if self.list_page != Some((id, self.drawer, index)) {
            self.list.scroll_to_item(
                index,
                if self.list_page.is_some() {
                    ScrollStrategy::Nearest
                } else {
                    ScrollStrategy::Center
                },
            );
            self.list_page = Some((id, self.drawer, index));
        }
        panel = panel.child(
            uniform_list(
                ("entries", self.drawer),
                if thumb { pages } else { outline.len() },
                cx.processor(move |_, range: Range<usize>, _, cx| {
                    let variant = PaperKey::page(doc(cx, id), prefs(cx), cx);
                    // uniform_list 额外测量一个样本项；指定可见目标为样本，避免滚到末尾仍去请求首页。
                    if thumb && (range.len() > 1 || pages == 1) {
                        edit(cx, id).thumb_range =
                            range.start.saturating_sub(1)..(range.end + 1).min(pages);
                    }
                    range
                        .map(|i| {
                            if thumb {
                                let s = doc(cx, id);
                                let key = canvas::thumbnail(s, i, variant);
                                let p = s.layout.size(i);
                                let scale = (174. / p.width).min(201. / p.height);
                                let image = state(cx).cache.lru.get(&key).cloned();
                                let frame = div()
                                    .p(px(2.))
                                    .rounded(px(7.))
                                    .border_2()
                                    .border_color(if spread.contains(&i) {
                                        t.accent
                                    } else {
                                        t.surface
                                    })
                                    .child(
                                        div()
                                            .bg(key.1.background(t.canvas))
                                            .shadow_sm()
                                            .w(px((p.width * scale) as f32))
                                            .h(px((p.height * scale) as f32))
                                            .when_some(image, |d, image| {
                                                d.child(img(image).size_full())
                                            }),
                                    );
                                col()
                                    .id(("thumb", i))
                                    .w_full()
                                    .h(px(247.))
                                    .justify_center()
                                    .items_center()
                                    .gap(px(5.))
                                    .cursor_pointer()
                                    .rounded(px(12.))
                                    .hover(move |d| d.bg(t.chrome))
                                    .active(move |d| d.bg(t.soft))
                                    .tooltip(move |_, cx| {
                                        cx.new(|_| Tip::text(trf!("跳到第 {} 页", i + 1))).into()
                                    })
                                    .child(frame)
                                    .child(
                                        mono(cx)
                                            .rounded_full()
                                            .px(px(9.))
                                            .text_size(ui_size(12.))
                                            .when(spread.contains(&i), |d| d.bg(t.soft))
                                            .text_color(if spread.contains(&i) {
                                                t.accent
                                            } else {
                                                t.muted
                                            })
                                            .child((i + 1).to_string()),
                                    )
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.act(Cmd::Jump(i), w, cx)
                                    }))
                                    .into_any_element()
                            } else {
                                let item = &doc(cx, id).meta.outline[i];
                                let title = item.title.clone();
                                let target = item.page;
                                let selected = Some(i) == chapter;
                                div()
                                    .w_full()
                                    .px(px(9.))
                                    .h(px(35.))
                                    .child(
                                        row()
                                            .id(("toc", i))
                                            .relative()
                                            .rounded(px(8.))
                                            .h(px(32.))
                                            .gap_2()
                                            .pl(px(12. + item.depth.min(9) as f32 * 12.))
                                            .pr(px(9.))
                                            .text_size(ui_size(12.))
                                            .when(selected, |r| {
                                                r.bg(t.soft)
                                                    .text_color(t.accent)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .left_0()
                                                            .top(px(6.))
                                                            .w(px(3.))
                                                            .h(px(20.))
                                                            .rounded_full()
                                                            .bg(t.accent),
                                                    )
                                            })
                                            .child(
                                                div()
                                                    .truncate()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .child(title.clone()),
                                            )
                                            .tooltip(move |_, cx| {
                                                cx.new(|_| Tip::text(title.clone())).into()
                                            })
                                            .when_some(target, |r, p| {
                                                r.cursor_pointer()
                                                    .hover(move |d| {
                                                        d.bg(if selected {
                                                            t.soft
                                                        } else {
                                                            t.chrome
                                                        })
                                                    })
                                                    .active(move |d| d.bg(t.line))
                                                    .child(
                                                        mono(cx)
                                                            .text_size(ui_size(12.))
                                                            .text_color(t.muted)
                                                            .child((p + 1).to_string()),
                                                    )
                                                    .on_click(cx.listener(move |this, _, w, cx| {
                                                        this.act(Cmd::Jump(p), w, cx)
                                                    }))
                                            }),
                                    )
                                    .into_any_element()
                            }
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .with_width_from_item(Some(index))
            .track_scroll(&self.list)
            .flex_1()
            .min_h_0()
            .w_full(),
        );
        panel
    }
}

/// 文本目录只持有源锚点；与 PDF 文字版共用样式和虚拟滚动，不生成缩略图。
impl WorkspaceWindow {
    pub fn flow_sidebar(&self, id: TabId, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let entry = tab(cx, id);
        let count = if let Some(s) = entry.text() {
            s.file.borrow().outline(s.mode).len()
        } else {
            doc(cx, id).meta.outline.len()
        };
        let mut panel = col()
            .flex_none()
            .w(px(self.chrome.drawer_width()))
            .overflow_hidden()
            .h_full()
            .bg(t.chrome)
            .border_r_1()
            .border_color(t.line);
        if entry.flow_annotations() {
            let s = entry.text().unwrap();
            let n = s
                .file
                .borrow()
                .flow_notes
                .as_ref()
                .unwrap()
                .book
                .marks
                .len();
            let marks = self.drawer == 2;
            let tabs = row()
                .px_3()
                .h(px(52.))
                .gap_1()
                .flex_none()
                .child(self.text_chip(tr("目录"), Cmd::Drawer(0), !marks, cx))
                .child(self.text_chip(format!("{} · {n}", tr("标注")), Cmd::Drawer(2), marks, cx));
            panel = panel.child(tabs);
            if marks {
                return panel.child(self.flow_list(id, n, cx));
            }
        } else {
            panel = panel.child(
                row()
                    .px_4()
                    .h(px(52.))
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("文档大纲"))
                    .child(div().flex_1())
                    .child(mono(cx).text_color(t.muted).child(count.to_string())),
            );
        }
        if count == 0 {
            return panel.child(
                div()
                    .p_4()
                    .text_color(t.muted)
                    .child(tr("未找到章节或符号"))
                    .when(entry.book_position().is_some(), |d| {
                        d.child(row().mt_3().child(self.text_chip(
                            tr("快速跳页"),
                            Cmd::Go,
                            true,
                            cx,
                        )))
                    }),
            );
        }
        panel = panel.child(
            uniform_list(
                ("flow-outline", id),
                count,
                cx.processor(move |_, range: Range<usize>, _, cx| {
                    // 当前阅读位置对整批可见行相同；PDF 大纲不一定按页排序，只扫描一次。
                    let active = if let Some(s) = tab(cx, id).text() {
                        let f = s.file.borrow();
                        let top = s.top(&f);
                        Some(
                            f.outline(s.mode)
                                .partition_point(|o| o.byte_offset <= top)
                                .saturating_sub(1),
                        )
                    } else {
                        let s = doc(cx, id);
                        let page = s.source.current();
                        s.meta
                            .outline
                            .iter()
                            .enumerate()
                            .filter_map(|(i, o)| o.page.filter(|&p| p <= page).map(|p| (p, i)))
                            .max()
                            .map(|(_, i)| i)
                    };
                    range
                        .map(|i| {
                            let (title, depth, target, current) =
                                if let Some(s) = tab(cx, id).text() {
                                    let f = s.file.borrow();
                                    let items = f.outline(s.mode);
                                    let item = &items[i];
                                    (
                                        item.title.clone(),
                                        item.level.saturating_sub(1) as usize,
                                        Some(item.byte_offset),
                                        active == Some(i),
                                    )
                                } else {
                                    let s = doc(cx, id);
                                    let o = &s.meta.outline[i];
                                    (o.title.clone(), o.depth, o.page, active == Some(i))
                                };
                            div().h(px(35.)).px_2().child(
                                row()
                                    .id(("flow-heading", i))
                                    .h(px(32.))
                                    .pl(px(11. + depth.min(8) as f32 * 12.))
                                    .pr_2()
                                    .rounded(px(7.))
                                    .cursor_pointer()
                                    .text_size(ui_size(12.))
                                    .text_color(t.muted)
                                    .when(current, |d| {
                                        d.bg(t.soft)
                                            .text_color(t.accent)
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .hover(move |d| d.bg(t.surface).text_color(t.ink))
                                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                    .child(div().truncate().child(title))
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        if let Some(pos) = target {
                                            if let Some(s) = tab_mut(cx, id).text_mut() {
                                                s.jump_markdown(pos);
                                                cx.notify();
                                            } else {
                                                v.act(Cmd::Jump(pos), w, cx);
                                            }
                                        }
                                    })),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h_0(),
        );
        panel
    }
}
