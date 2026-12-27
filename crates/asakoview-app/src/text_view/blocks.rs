//! 容器和表格共用行内排版器。收起只影响本窗的呈现；命中搜索时临时穿透折叠。
use super::*;

/// 用前缀树记录实测行高与单行估值的差。更新一行、从纵坐标定位行号均为 O(log n)，
/// 不要求单元格等高；换行、公式和异步图片改变行高也不会裁掉下方内容。
struct Heights {
    base: f32,
    tree: Vec<f32>,
}
impl Heights {
    fn new(count: usize, base: f32) -> Self {
        Self {
            base,
            tree: vec![0.; count + 1],
        }
    }
    fn offset(&self, mut i: usize) -> f32 {
        let mut y = self.base * i as f32;
        while i > 0 {
            y += self.tree[i];
            i &= i - 1;
        }
        y
    }
    fn measure(&mut self, row: usize, h: f32) -> bool {
        let delta = h - (self.offset(row + 1) - self.offset(row));
        if delta.abs() < 0.25 {
            return false;
        }
        let mut i = row + 1;
        while i < self.tree.len() {
            self.tree[i] += delta;
            i += i & i.wrapping_neg();
        }
        true
    }
    fn row(&self, y: f32) -> usize {
        let mut index = 0;
        let mut sum = 0.;
        let mut step = self.tree.len().next_power_of_two() / 2;
        while step > 0 {
            let n = index + step;
            if n < self.tree.len() && n as f32 * self.base + sum + self.tree[n] <= y {
                index = n;
                sum += self.tree[n];
            }
            step /= 2;
        }
        index
    }
}
pub(super) struct TableLayout {
    spec: (u32, u32, gpui::SharedString, gpui::SharedString, u64),
    widths: Rc<Vec<f32>>,
    heights: Rc<std::cell::RefCell<Heights>>,
}

impl Painter<'_> {
    pub(super) fn raw(&self, range: Range<usize>, width: f32) -> Div {
        let file = self.file();
        let text = file.buf.text().get(range.clone()).unwrap_or("");
        let mut start = range.start;
        let em = self.fmt.size;
        col()
            .flex_none()
            .children(text.trim_end_matches('\n').split('\n').map(|s| {
                let at = start;
                start += s.len() + 1;
                self.line(
                    s,
                    at,
                    vec![run(&self.fmt.mono, s.len(), self.fmt.t.ink)],
                    vec![],
                    LineStyle {
                        em,
                        width,
                        leading: if s.is_empty() { 1.06 } else { 1.7 },
                        wrap: true,
                        align: TextAlign::Left,
                    },
                )
            }))
    }
    fn opened(&self, b: &Block, initial: bool) -> bool {
        self.search(&b.source_range)
            || self.active(&b.source_range)
            || self
                .reading()
                .local(b.source_range.start)
                .open
                .unwrap_or(initial)
    }
    fn toggle(&self, b: &Block, open: bool, title: String) -> gpui::Stateful<Div> {
        let at = b.source_range.start;
        let start = self.reading().local(at).toggled;
        let still = self.fmt.still;
        let color = self.fmt.t.muted;
        self.button("disclose", at, "", move |s| {
            s.finish_inline();
            let local = s.reading.local.entry(at).or_default();
            local.open = Some(!open);
            local.toggled = Some(Instant::now());
        })
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let progress = if still {
                        1.
                    } else {
                        start.map_or(1., |t| (t.elapsed().as_secs_f32() / 0.14).min(1.))
                    };
                    if progress < 1. {
                        w.request_animation_frame();
                    }
                    let k = anim::ease_out_cubic(progress);
                    let angle = if open { k } else { 1. - k } * std::f32::consts::FRAC_PI_2;
                    let (sin, cos) = angle.sin_cos();
                    let p = |x: f32, y: f32| {
                        b.center() + point(px(x * cos - y * sin), px(x * sin + y * cos))
                    };
                    let mut path = gpui::PathBuilder::stroke(px(1.65));
                    path.move_to(p(-2., -4.));
                    path.line_to(p(2., 0.));
                    path.line_to(p(-2., 4.));
                    if let Ok(arrow) = path.build() {
                        w.paint_path(arrow, color);
                    }
                },
            )
            .size(px(14.))
            .flex_none(),
        )
        .gap_2()
        .flex_1()
        .justify_start()
        .h(px((self.fmt.size * 1.7).max(30.)))
        .min_w_0()
        .text_size(px(self.fmt.size * 0.91))
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().truncate().child(title))
    }
    pub(super) fn disclosure(
        &self,
        b: &Block,
        title: String,
        initial: bool,
        width: f32,
        content: impl FnOnce() -> Div,
    ) -> Div {
        let t = self.fmt.t;
        let open = self.opened(b, initial);
        let properties = matches!(b.kind, BlockKind::Frontmatter { .. });
        col()
            .w(px(width))
            .px(px(11.))
            .py(px(if properties { 3. } else { 6. }))
            .gap_2()
            .rounded(px(if properties && !open { 18. } else { 11. }))
            .bg(mix(
                t.surface,
                t.chrome,
                if properties { 0.38 } else { 0.72 },
            ))
            .border_1()
            .border_color(t.line)
            .child(
                row().w_full().child(
                    self.toggle(b, open, title)
                        .when(properties, |d| {
                            d.text_size(ui_size(13.)).text_color(t.muted)
                        })
                        .when(!properties, |d| d.text_color(t.ink)),
                ),
            )
            .when(open, |d| d.child(content()))
    }
    pub(super) fn quote(
        &self,
        b: &Block,
        callout: Option<&md::Callout>,
        blocks: &[Block],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let mut color = t.muted;
        let mut card = col()
            .gap(px(self.fmt.size * 0.36))
            .px(px(15.))
            .py(px(11.))
            .when(callout.is_some(), |d| d.rounded(px(11.)).border_1())
            .when(callout.is_none(), |d| d.border_l_2());
        let mut open = true;
        if let Some(c) = callout {
            // 语义色取自当前主题的语法色板。图标并列显示，不依赖分辨颜色。
            let (tone, glyph, label) = match c.kind {
                md::CalloutKind::Tip => (asakoview_text::TokenKind::String, "star", tr("提示")),
                md::CalloutKind::Important => {
                    (asakoview_text::TokenKind::Number, "pin", tr("重要"))
                }
                md::CalloutKind::Warning => {
                    (asakoview_text::TokenKind::Type, "highlight", tr("注意"))
                }
                md::CalloutKind::Caution => {
                    (asakoview_text::TokenKind::Keyword, "padlock", tr("警告"))
                }
                md::CalloutKind::Note => (asakoview_text::TokenKind::Key, "note", tr("笔记")),
            };
            color = mix(syntax_theme::pigment(t, tone), t.ink, 0.24);
            open = self.opened(b, c.initially_open.unwrap_or(true));
            let title = if c.title.is_empty() {
                label.into()
            } else {
                c.title.clone()
            };
            card = card.child(
                row()
                    .gap_1()
                    .pb(px(3.))
                    .when(open, |d| {
                        d.border_b_1().border_color(mix(t.surface, color, 0.16))
                    })
                    .child(icon(glyph, 17.).text_color(color))
                    .child(self.toggle(b, open, title).text_color(color)),
            );
        }
        card.when(callout.is_some(), |d| d.bg(mix(t.surface, color, 0.078)))
            .border_color(mix(
                t.surface,
                color,
                if callout.is_some() { 0.23 } else { 0.5 },
            ))
            .when(open, |d| {
                d.children(blocks.iter().map(|b| self.block(b, width - 33., file)))
            })
    }
    pub(super) fn definition(
        &self,
        b: &Block,
        label: &str,
        blocks: &[Block],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let at = b.source_range.start;
        let note = file.preview.md.as_ref().and_then(|m| m.notes.get(label));
        let title = note
            .and_then(|n| n.number)
            .map_or_else(|| label.into(), |n| n.to_string());
        let mut header = row().gap_1().flex_wrap().child(
            div()
                .px_2()
                .rounded_md()
                .text_color(t.accent)
                .bg(t.soft)
                .child(title),
        );
        if let Some(n) = note.filter(|n| !n.references.is_empty()) {
            let last = self
                .reading()
                .back(n.definition.raw.start)
                .min(n.references.len() - 1);
            let dest = n.references[last].raw.start;
            header = header.child(
                self.button("note-return", at, "↩", move |s| s.jump_markdown(dest))
                    .text_size(px(17.))
                    .text_color(t.accent),
            );
            if n.references.len() > 1 {
                // 直接选第几处，默认回到刚点过的那一处；大量重复引用避免展开无界按钮阵列。
                let start = last.saturating_sub(3);
                for (i, p) in n.references.iter().enumerate().skip(start).take(8) {
                    let dest = p.raw.start;
                    header = header.child(
                        self.button("note-source", dest, (i + 1).to_string(), move |s| {
                            s.jump_markdown(dest)
                        })
                        .when(i == last, |d| d.bg(t.soft).text_color(t.accent)),
                    );
                }
            }
        }
        col()
            .pt_2()
            .gap_1()
            .border_t_1()
            .border_color(t.line)
            .child(header)
            .children(blocks.iter().map(|child| self.block(child, width, file)))
    }
    pub(super) fn table(
        &self,
        b: &Block,
        alignment: &[Alignment],
        rows: &[Vec<md::TableCell>],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let em = self.fmt.size;
        let at = b.source_range.start;
        let spec = (
            width.to_bits(),
            em.to_bits(),
            self.fmt.reading.clone(),
            self.fmt.mono.clone(),
            file.buf.revision(),
        );
        let mut layouts = self.reading().tables.borrow_mut();
        if layouts.get(&at).is_none_or(|l| l.spec != spec) {
            let mut widths = vec![em * 3.5 + 25.; alignment.len().max(1)];
            for (i, r) in rows.iter().take(48).enumerate() {
                for (size, cell) in widths.iter_mut().zip(r) {
                    let measured = cell
                        .iter()
                        .map(|s| {
                            if let Some(img) = &s.style.image {
                                return img.width.map_or(em * 9., |w| w as f32);
                            }
                            let text = inline::display(s);
                            let run =
                                self.rich_run(&s.style, if i == 0 { 6 } else { 0 }, text.len());
                            f32::from(
                                self.w
                                    .text_system()
                                    .shape_line(text.into(), px(em), &[run], None)
                                    .width,
                            )
                        })
                        .sum::<f32>();
                    *size = size.max(measured.ceil().min(em * 19.) + 27.);
                }
            }
            let extra = ((width - 2. - widths.iter().sum::<f32>()) / widths.len() as f32).max(0.);
            for w in &mut widths {
                *w += extra;
            }
            layouts.insert(
                at,
                TableLayout {
                    spec,
                    widths: Rc::new(widths),
                    heights: Rc::new(std::cell::RefCell::new(Heights::new(
                        rows.len(),
                        (em * Typography::BODY).ceil() + 15.,
                    ))),
                },
            );
        }
        let widths = layouts[&at].widths.clone();
        let heights = layouts[&at].heights.clone();
        drop(layouts);
        let total = widths.iter().sum::<f32>() + 2.;
        let mut grid = col()
            .border_1()
            .border_color(t.line)
            .rounded(px(11.))
            .overflow_hidden();
        if rows.len() <= 48 {
            grid = grid.children(
                rows.iter()
                    .enumerate()
                    .map(|(i, r)| self.table_row(i, r, alignment, &widths, file)),
            );
        } else {
            use gpui::{AnyElement, AvailableSpace};
            let fmt = self.fmt.clone();
            let (id, live, editing, show_caret) =
                (fmt.id, self.live, self.editing, self.show_caret);
            let height = heights.borrow().offset(rows.len());
            // 在 prepaint 才有真实的表格起点；只创建可见行和两侧各两行预读。
            grid = grid.child(
                gpui::canvas(
                    move |bounds, w, cx| {
                        let entry = tab(cx, id);
                        let s = entry.text()?;
                        let file = s.file.borrow();
                        let block = code::find_block(&file.preview.md.as_ref()?.blocks, at)?;
                        let BlockKind::Table { rows, alignments } = &block.kind else {
                            return None;
                        };
                        let vp = fmt.viewport;
                        let (first, last, top, target) = {
                            let h = heights.borrow();
                            let start = h.row(f32::from(vp.top() - bounds.top())).saturating_sub(2);
                            let end =
                                (h.row(f32::from(vp.bottom() - bounds.top())) + 3).min(rows.len());
                            let byte = s
                                .reading
                                .restore
                                .map(|p| p.0)
                                .or(s.flow.reveal.then_some(s.flow.head));
                            let aim = byte.filter(|b| block.source_range.contains(b)).map(|b| {
                                let i = rows.partition_point(|r| {
                                    r.last().is_some_and(|c| c.cell_range.end < b)
                                });
                                h.offset(i)
                            });
                            (start, end, h.offset(start), aim)
                        };
                        let painter = Painter {
                            fmt: &fmt,
                            flow: &s.flow,
                            session: Some(s),
                            cx,
                            w,
                            editing,
                            show_caret,
                            live,
                            requests: Default::default(),
                        };
                        let mut body = col().w(px(total - 2.)).flex_none();
                        for (i, r) in rows.iter().enumerate().take(last).skip(first) {
                            let h = heights.clone();
                            body = body.child(
                                painter
                                    .table_row(i, r, alignments, &widths, &file)
                                    .relative()
                                    .child(
                                        gpui::canvas(
                                            |_, _, _| (),
                                            move |b, _, w, _| {
                                                if h.borrow_mut()
                                                    .measure(i, f32::from(b.size.height))
                                                {
                                                    w.refresh();
                                                }
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    ),
                            );
                        }
                        let owner = entry.owner;
                        let requests = painter.requests.into_inner();
                        drop(file);
                        let mut el = body.into_any_element();
                        el.prepaint_as_root(
                            bounds.origin + point(px(0.), px(top)),
                            size(
                                AvailableSpace::Definite(px(total - 2.)),
                                AvailableSpace::MaxContent,
                            ),
                            w,
                            cx,
                        );
                        Some((el, target, owner, requests))
                    },
                    move |b,
                          view: Option<(AnyElement, Option<f32>, gpui::EntityId, Vec<mm::Key>)>,
                          w,
                          cx| {
                        if let Some((mut el, target, owner, requests)) = view {
                            el.paint(w, cx);
                            for key in requests {
                                mm::mark(cx, owner, key, false);
                            }
                            if let Some(y) = target {
                                let s = tab(cx, id).text().unwrap();
                                let vp = s.flow.list.viewport_bounds();
                                let dest = b.top() + px(y);
                                if dest < vp.top() || dest > vp.bottom() - px(36.) {
                                    s.flow.list.scroll_by(dest - vp.top() - px(24.));
                                    w.refresh();
                                }
                            }
                        }
                    },
                )
                .w(px(total - 2.))
                .h(px(height))
                .flex_none(),
            );
        }
        self.scroll_box(b, width, total, grid)
    }
    fn table_row(
        &self,
        i: usize,
        r: &[md::TableCell],
        alignment: &[Alignment],
        widths: &[f32],
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let em = self.fmt.size;
        row()
            .items_stretch()
            .flex_none()
            .when(i == 0, |d| d.bg(mix(t.chrome, t.accent, 0.09)))
            .when(i > 0, |d| d.border_t_1().border_color(t.line))
            .when(i > 0 && i % 2 == 0, |d| {
                d.bg(mix(t.surface, t.chrome, 0.55))
            })
            .children(r.iter().zip(widths).enumerate().map(|(j, (cell, &w))| {
                let align = match alignment.get(j) {
                    Some(Alignment::Right) => TextAlign::Right,
                    Some(Alignment::Center) => TextAlign::Center,
                    _ => TextAlign::Left,
                };
                let raw = cell.cell_range.clone();
                let revealed;
                let content =
                    if self.active(&raw) || self.reading().show_syntax && self.search(&raw) {
                        let source = file.buf.text();
                        let cell_text = &source[raw.clone()];
                        let left = raw.end - cell_text.trim_start().len();
                        let right = raw.start + cell_text.trim_end().len();
                        let range = if self.active(&raw) {
                            left.min(self.flow.head)..right.max(self.flow.head)
                        } else {
                            left..right.max(left)
                        };
                        revealed = md::reveal_line(source, range, cell);
                        &revealed
                    } else {
                        &cell.content
                    };
                let geometry = self.flow.geometry.clone();
                // 空单元格也有解析器放置的零长度占位；居中/右对齐不能在 compose 中丢掉它。
                let inner = if content
                    .iter()
                    .all(|s| s.text.is_empty() && !inline::special(s))
                {
                    self.line(
                        "",
                        if self.flow.head >= raw.start && self.flow.head <= raw.end {
                            self.flow.head
                        } else {
                            raw.start
                        },
                        vec![],
                        vec![],
                        LineStyle {
                            width: w - 25.,
                            em,
                            leading: Typography::BODY,
                            wrap: true,
                            align,
                        },
                    )
                } else {
                    self.prose(content, w - 25., if i == 0 { 6 } else { 0 }, align)
                };
                div()
                    .relative()
                    .flex_none()
                    .overflow_hidden()
                    .w(px(w))
                    .px(px(12.))
                    .py(px(7.))
                    .when(j > 0, |d| d.border_l_1().border_color(t.line))
                    .child(inner)
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, _, _, _| {
                                for hit in geometry.borrow_mut().iter_mut().rev() {
                                    if !(raw.start..=raw.end).contains(&hit.start) {
                                        break;
                                    }
                                    hit.cell = Some(b);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
            }))
    }
}
#[test]
fn variable_height_window_tracks_first_and_last() {
    let mut h = Heights::new(10000, 40.);
    assert_eq!(h.row(40000.), 1000);
    assert!(h.measure(1, 300.));
    assert_eq!(h.row(320.), 1);
    assert_eq!(h.row(40260.), 1000);
    assert!(!h.measure(1, 300.));
    assert_eq!(h.offset(10000), 400260.);
    assert_eq!(h.row(400259.), 9999);
}
