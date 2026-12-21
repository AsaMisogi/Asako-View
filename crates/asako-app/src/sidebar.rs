//! 目录和缩略图共用固定高度虚拟列表，列表测量阶段不发起整书请求。
use super::*;
use gpui::{ScrollStrategy, img, uniform_list};
use std::ops::Range;
impl WorkspaceWindow {
    pub fn sidebar(&mut self, id: TabId, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let s = doc(cx, id);
        let mut tabs = row()
            .p(px(3.))
            .bg(t.canvas)
            .rounded(px(8.))
            .m(px(12.))
            .flex_none();
        for (i, name) in ["目录", "缩略图", "标注"].into_iter().enumerate() {
            tabs = tabs.child(
                row()
                    .id(("side", i))
                    .flex_1()
                    .justify_center()
                    .rounded(px(6.))
                    .h(px(27.))
                    .cursor_pointer()
                    .text_color(t.muted)
                    .text_size(px(12.))
                    .when(self.drawer == i, |r| {
                        r.bg(t.elevated).shadow_sm().text_color(t.accent)
                    })
                    .hover(move |r| r.text_color(t.accent))
                    .active(move |r| r.bg(t.line))
                    .child(name)
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Drawer(i), w, cx))),
            );
        }
        let mut panel = col()
            .w(px(260.))
            .h_full()
            .min_h_0()
            .flex_none()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .child(tabs);
        let pages = s.meta.pages.len();
        let outline = &s.meta.outline;
        let current = s.current();
        let chapter = outline
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.page.filter(|p| *p <= current).map(|p| (p, i)))
            .max()
            .map(|(_, i)| i);
        let thumb = self.drawer == 1;
        if self.drawer == 2 && !app(cx).notes.list(&s.meta).is_empty() {
            return panel.child(self.marks_panel(id, cx));
        }
        if self.drawer == 2 || (!thumb && outline.is_empty()) {
            let (name, title, help) = if self.drawer == 2 {
                ("note", "还没有标注", "高亮与批注将汇集在这里")
            } else {
                ("book", "本书没有目录", "可以使用缩略图快速翻页")
            };
            return panel.child(
                col()
                    .items_center()
                    .gap_2()
                    .mt(px(82.))
                    .text_color(t.muted)
                    .child(icon(name, 28.).text_color(t.muted))
                    .child(div().mt_2().text_color(t.ink).child(title))
                    .child(div().text_size(px(12.)).child(help)),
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
                    let night = app(cx).config.dark_invert;
                    // uniform_list 额外测量一个样本项；指定可见目标为样本，避免滚到末尾仍去请求首页。
                    if thumb && range.len() > 1 {
                        let nearby = range.start.saturating_sub(1)..(range.end + 1).min(pages);
                        let s = edit(cx, id);
                        if s.thumb_range != nearby {
                            s.invalidate_thumbs();
                            s.thumb_range = nearby.clone();
                        }
                        for i in nearby {
                            let key = canvas::thumbnail(doc(cx, id), i, night);
                            request(id, key, Priority::Thumbnail, cx);
                        }
                    }
                    range
                        .map(|i| {
                            if thumb {
                                let s = doc(cx, id);
                                let key = canvas::thumbnail(s, i, night);
                                let p = s.layout.size(i);
                                let scale = (174. / p.width).min(201. / p.height);
                                let image = state(cx).cache.lru.get(&key).cloned();
                                let frame = div()
                                    .p(px(2.))
                                    .rounded(px(4.))
                                    .border_2()
                                    .border_color(if i == current { t.accent } else { t.surface })
                                    .child(
                                        div()
                                            .bg(t.canvas)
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
                                    .hover(move |d| d.bg(t.chrome))
                                    .active(move |d| d.bg(t.soft))
                                    .child(frame)
                                    .child(
                                        mono()
                                            .text_color(if i == current {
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
                                    .h(px(33.))
                                    .child(
                                        row()
                                            .id(("toc", i))
                                            .rounded(px(6.))
                                            .h(px(31.))
                                            .gap_2()
                                            .pl(px(9. + item.depth.min(9) as f32 * 13.))
                                            .pr(px(9.))
                                            .text_size(px(12.))
                                            .when(selected, |r| {
                                                r.bg(t.soft)
                                                    .text_color(t.accent)
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .child(
                                                div()
                                                    .truncate()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .child(title.clone()),
                                            )
                                            .tooltip(move |_, cx| {
                                                cx.new(|_| Tip(title.clone())).into()
                                            })
                                            .when_some(target, |r, p| {
                                                r.cursor_pointer()
                                                    .hover(move |d| d.bg(t.canvas))
                                                    .active(move |d| d.bg(t.line))
                                                    .child(
                                                        mono()
                                                            .text_size(px(12.))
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
