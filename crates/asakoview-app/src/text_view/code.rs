//! 代码块共用外层变高列表。正文 canvas 只排相交行和小段词法上下文，
//! 不把一万行代码变成一万个 GPUI 子树。围栏不参与正文复制。
use super::*;
use gpui::{AnyElement, AvailableSpace};
use md::{CodeLine, CodeMetadata};

#[derive(Default)]
pub(super) struct Layout {
    spec: (u32, u32, bool, gpui::SharedString),
    /// 前缀行高只记录实际发生折行的逻辑行。未测量行先按一行，占位不丢文字。
    extra: std::collections::BTreeMap<usize, usize>,
    width: f32,
}
impl Layout {
    fn row(&self, n: usize) -> usize {
        n + self.extra.range(..n).map(|(_, v)| *v).sum::<usize>()
    }
    fn first(&self, visual: usize, count: usize) -> usize {
        if self.extra.is_empty() {
            return visual.min(count);
        }
        let mut lo = 0;
        let mut hi = count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.row(mid + 1) <= visual {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        lo
    }
}
fn preview(lines: usize, h: f32, viewport: f32) -> usize {
    let cap = ((viewport * 0.38 - 24.) / h).floor().clamp(1., 8.) as usize;
    lines.min(cap)
}
fn sticky(top: Pixels, bottom: Pixels, viewport: Pixels, h: Pixels) -> Pixels {
    viewport.max(top).min((bottom - h).max(top))
}
fn reveal_x(current: f32, view: f32, limit: f32, start: f32, end: f32) -> f32 {
    let left = start.min(end);
    let right = start.max(end);
    if left >= current && right <= current + view {
        return current;
    }
    // 保留命中前的一小段上下文，跨整屏的选区优先显示开头。
    let context = (view * 0.15).min(48.);
    let next = if left < current {
        (left - context).max(right - view)
    } else {
        right + context - view
    };
    next.min(left).clamp(0., limit)
}
fn map(line: &CodeLine) -> Spans {
    line.pieces
        .iter()
        .map(|p| {
            (
                p.code.start.saturating_sub(line.code.start)
                    ..p.code.end.saturating_sub(line.code.start),
                p.raw.clone(),
                None,
            )
        })
        .collect()
}
fn find(blocks: &[Block], at: usize) -> Option<(&str, &CodeMetadata)> {
    let BlockKind::CodeBlock { code, meta, .. } = &find_block(blocks, at)?.kind else {
        return None;
    };
    Some((code, meta))
}
pub(super) fn find_block(blocks: &[Block], at: usize) -> Option<&Block> {
    let b = blocks.get(
        blocks
            .partition_point(|b| b.source_range.start <= at)
            .checked_sub(1)?,
    )?;
    match &b.kind {
        BlockKind::CodeBlock { .. } | BlockKind::Table { .. } => Some(b),
        BlockKind::BlockQuote { blocks, .. }
        | BlockKind::Details { blocks, .. }
        | BlockKind::Footnote { blocks, .. }
        | BlockKind::HtmlGroup { blocks } => find_block(blocks, at),
        BlockKind::List { items, .. } => find_block(
            &items
                .get(
                    items
                        .partition_point(|i| i.source_range.start <= at)
                        .checked_sub(1)?,
                )?
                .blocks,
            at,
        ),
        _ => None,
    }
}
impl Painter<'_> {
    pub(super) fn code_block(
        &self,
        b: &Block,
        language: &str,
        code: &str,
        meta: &CodeMetadata,
        width: f32,
    ) -> Div {
        let fmt = self.fmt;
        let at = b.source_range.start;
        let t = fmt.t;
        let em = fmt.size * 0.9;
        let h = (em * 1.68).ceil();
        let inner = (width - 28.).max(8.);
        let lang = md::code_language(language, code);
        let prefs = self.reading().local(at);
        let active = !meta.mermaid && self.active(&b.source_range);
        let hit = self.search(&b.source_range);
        let mermaid = meta.mermaid;
        // 图表始终由明确的源码按钮切换，不能由光标、搜索或语法透视隐式切换。
        let source = prefs.source;
        let mut header = row()
            .gap_1()
            .bg(mix(t.chrome, t.soft, 0.22))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .border_b_1()
            .border_color(t.line)
            .px(px(9.))
            .occlude()
            .text_size(ui_size(12.))
            .text_color(t.muted);
        let mut title = if mermaid {
            "Mermaid".to_owned()
        } else if language.is_empty() {
            syntax_theme::label(lang).into()
        } else {
            language.to_string()
        };
        if let Some(name) = meta.fence.as_ref().and_then(|f| f.title.as_ref()) {
            title.push_str("  ·  ");
            title.push_str(name);
        }
        header = header.child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(t.ink)
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        if width > 340. && !mermaid {
            // 文件名过长时只省略文件名，行数与操作始终可见。
            header = header.child(
                div()
                    .flex_none()
                    .px_2()
                    .border_l_1()
                    .border_color(t.line)
                    .child(format!("{} {}", meta.lines.len(), tr("行"))),
            );
        }
        let mut diag = None;
        let mut zoom_row = None;
        let mut source_button = None;
        // 大于引擎上限的围栏直接复用按行虚拟化的源码路径；不能每次滚动都将整块塞进缓存键。
        let oversized = mermaid && code.len() > asakoview_text::render_svg::MAX_DIAGRAM_BYTES;
        let mut failure = oversized.then(|| {
            row()
                .px_2()
                .text_color(t.ink)
                .text_size(ui_size(12.))
                .child(tr("图表超过 1 MiB，已显示源码"))
        });
        let copy = if mermaid && !oversized {
            let asset = self.asset(
                mm::Source::new(mm::Content::Diagram(Arc::from(code)), t, em),
                b.source_range.clone(),
                code,
                inner,
            );
            source_button = Some(self.button(
                "mermaid-source",
                at,
                if source {
                    tr("预览")
                } else if width < 400. {
                    tr("源码")
                } else {
                    tr("查看源码")
                },
                move |s| {
                    s.finish_inline();
                    s.reading.focused = None;
                    s.reading.local.entry(at).or_default().source = !source;
                },
            ));
            if !source {
                match self.fetch(&asset) {
                    Some(Ok(r)) => {
                        let zoom = asset.clone();
                        let controls = row()
                            .gap(px(2.))
                            .child(
                                self.button("diagram-less", at, "−", move |s| {
                                    s.reading
                                        .local
                                        .entry(at)
                                        .or_default()
                                        .diagram
                                        .scale(1. / 1.2, Point::default());
                                })
                                .text_size(ui_size(16.)),
                            )
                            .child(
                                self.button(
                                    "diagram-percent",
                                    at,
                                    format!("{:.0}%", prefs.diagram.zoom * 100.),
                                    move |s| {
                                        let d = &mut s.reading.local.entry(at).or_default().diagram;
                                        d.scale(1. / d.zoom, Point::default());
                                    },
                                )
                                .w(px(54.))
                                .text_color(t.ink),
                            )
                            .child(
                                self.button("diagram-more", at, "+", move |s| {
                                    s.reading
                                        .local
                                        .entry(at)
                                        .or_default()
                                        .diagram
                                        .scale(1.2, Point::default());
                                })
                                .text_size(ui_size(16.)),
                            )
                            .child(self.button("diagram-fit", at, tr("适应"), move |s| {
                                s.reading.local.entry(at).or_default().diagram.reset();
                            }));
                        if width < 590. * window_prefs(self.w, self.cx).ui_font_scale {
                            zoom_row = Some(controls.justify_center().h(px(32.)).bg(t.chrome));
                        } else {
                            header = header.child(controls);
                        }
                        let expand = self
                            .button(
                                "mermaid-zoom",
                                at,
                                if width < 400. {
                                    "⤢"
                                } else {
                                    tr("全屏放大")
                                },
                                move |s| s.reading.viewer = Some(media::Viewer::new(zoom.clone())),
                            )
                            .role(gpui::Role::Button)
                            .aria_label(tr("全屏放大"));
                        header = header.child(self.region(
                            div().child(expand),
                            asset.raw.clone(),
                            Some(Follow::Enlarge(asset.clone())),
                            (0., 0.),
                        ));
                        diag = Some(self.diagram(&asset, &r, inner));
                    }
                    Some(Err(reason)) => {
                        failure = Some(
                            row().px_2().gap_1().child(self.retry_button(&asset)).child(
                                div()
                                    .text_color(t.ink)
                                    .text_size(ui_size(12.))
                                    .child(reason),
                            ),
                        )
                    }
                    None => {
                        diag = Some(
                            row()
                                .h(px(72.))
                                .justify_center()
                                .text_color(t.muted)
                                .child(tr("正在排版…")),
                        )
                    }
                }
            }
            self.copy_button(&asset, if width < 380. { "" } else { tr("复制源码") })
        } else {
            let id = fmt.id;
            let view = fmt.view.clone();
            let copied = self.copied(at);
            row()
                .id(("copy-code", at))
                .role(gpui::Role::Button)
                .aria_label(tr("复制代码"))
                .h(px(26.))
                .px_1()
                .gap_1()
                .rounded_md()
                .cursor_pointer()
                .hover(move |d| d.bg(t.soft).text_color(t.accent))
                .active(move |d| d.bg(t.line))
                .child(
                    icon(if copied { "check" } else { "copy" }, 13.).text_color(if copied {
                        // 复制成功仍以绿色反馈，浅色主题上加深到能辨认的程度。
                        readable(rgb(0x279969), t.chrome)
                    } else {
                        t.muted
                    }),
                )
                .when(width > 420., |d| d.child(tr("复制代码")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    // 在操作发生时才复制；滚轮帧不克隆大字符串。
                    let Some(value) = tab(cx, id).text().and_then(|s| {
                        let f = s.file.borrow();
                        Some(find(&f.preview.md.as_ref()?.blocks, at)?.0.to_owned())
                    }) else {
                        return;
                    };
                    state(cx).next_copy();
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    let _ = view.update(cx, |v, cx| v.copied_code(id, at, cx));
                })
        };
        let mut card = col()
            .w(px(width))
            .flex_none()
            .relative()
            .rounded(px(11.))
            .border_1()
            .border_color(t.line)
            .overflow_hidden()
            .bg(t.reading.map_or(mix(t.chrome, t.surface, 0.32), |p| p.code));
        if let Some(d) = diag {
            return card
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .child(header.h(px(40.)).child(copy).children(source_button))
                .children(zoom_row)
                .child(d);
        }
        let mut reveal = None;
        let (rows, full_width) = {
            let mut cache = self.reading().code_layouts.borrow_mut();
            let layout = cache.entry(at).or_default();
            let measure = |line: &CodeLine| {
                let text = code.get(line.code.clone()).unwrap_or_default();
                let runs = syntax(text, lang, &mut HighlightState::default(), &fmt.mono, t);
                self.w
                    .text_system()
                    .shape_line(text.to_owned().into(), px(em), &runs, None)
            };
            let spec = (inner.to_bits(), em.to_bits(), prefs.wrap, fmt.mono.clone());
            if spec != layout.spec {
                *layout = Layout {
                    spec,
                    ..Default::default()
                };
                // 长行可能在预览之外。只预量一个候选，混排字体由实际经过的行继续校正。
                if !prefs.wrap
                    && let Some(line) = meta.lines.iter().max_by_key(|line| line.code.len())
                    && !line.code.is_empty()
                {
                    layout.width = f32::from(measure(line).width) + 2.;
                }
            }
            // 外层列表只负责纵向定位；尚未进入虚拟绘制区的查找目标也要横向可见。
            if self.flow.reveal && !prefs.wrap && (hit || self.editing) {
                let range = self.flow.range();
                let i = meta
                    .lines
                    .partition_point(|line| line.raw.end < range.start);
                if let Some(line) = meta.lines.get(i).filter(|l| l.raw.start <= range.start) {
                    let shaped = measure(line);
                    let pos = |byte: usize| {
                        let index = line.pieces.iter().find(|p| byte <= p.raw.end).map_or(
                            line.code.len(),
                            |p| {
                                p.code.start.saturating_sub(line.code.start)
                                    + byte.saturating_sub(p.raw.start).min(p.code.len())
                            },
                        );
                        f32::from(shaped.x_for_index(shaped.text.floor_char_boundary(index)))
                    };
                    layout.width = layout.width.max(f32::from(shaped.width) + 2.);
                    let limit = (layout.width - inner).max(0.);
                    reveal = Some(reveal_x(
                        prefs.x.min(limit),
                        inner,
                        limit,
                        pos(range.start),
                        pos(range.end),
                    ));
                }
            }
            (layout.row(meta.lines.len()).max(1), layout.width)
        };
        let viewport = f32::from(fmt.viewport.size.height);
        let cap = preview(rows, h, if viewport > 0. { viewport } else { 700. });
        let full = rows as f32 * h;
        let preview_height = prefs.code_height.unwrap_or(cap as f32 * h).clamp(h, full);
        let failure_is_clear = failure.is_none();
        let long = (rows > cap || prefs.code_height.is_some()) && failure_is_clear;
        let open = !long || prefs.open.unwrap_or(false) || active || hit;
        let shown = if open { full } else { preview_height };
        // 不按全文高度做插值：两万行的围栏只需动画到超过可见区，离屏部分一次到位。
        let progress = if open && long && !fmt.still && !hit && !active {
            prefs
                .toggled
                .map_or(1., |t| (t.elapsed().as_secs_f32() / 0.16).min(1.))
        } else {
            1.
        };
        let height = if progress < 1. {
            let start = preview_height;
            start + (shown - start).min(viewport.max(720.)) * anim::ease_out_cubic(progress)
        } else {
            shown
        };
        let max_y = (full - shown).max(0.);
        let max_x = (full_width - inner).max(0.);
        // 与滑块保持同一个像素坐标；触控板的小步长不能吸附到整行。
        let restore = self
            .reading()
            .restore
            .filter(|(n, _)| b.source_range.contains(n));
        let restored_y = restore.map(|(n, _)| {
            let i = meta.lines.partition_point(|l| l.raw.end < n);
            h * self.reading().code_layouts.borrow()[&at].row(i) as f32
        });
        let y = restored_y.unwrap_or(prefs.y).min(max_y);
        let x = reveal.unwrap_or_else(|| prefs.x.min(max_x));
        let wrap = prefs.wrap;
        header = header.child(
            self.button(
                "code-wrap",
                at,
                if width < 330. {
                    "↵"
                } else {
                    tr("自动换行")
                },
                move |s| {
                    s.reading.brake(at);
                    let v = s.reading.local.entry(at).or_default();
                    v.wrap = !wrap;
                    v.x = 0.;
                    v.y = 0.;
                },
            )
            .when(wrap, |d| d.text_color(t.accent).bg(t.soft)),
        );
        if long {
            header = header.child(self.button(
                "code-fold",
                at,
                if width < 310. {
                    if open { "▴" } else { "▾" }
                } else if open {
                    tr("收起")
                } else {
                    tr("展开")
                },
                move |s| {
                    s.finish_inline();
                    s.reading.brake(at);
                    let v = s.reading.local.entry(at).or_default();
                    v.open = Some(!open);
                    v.toggled = (!open).then(Instant::now);
                    v.y = 0.;
                    if open {
                        let top = s.flow.list.viewport_bounds().top();
                        let before = s
                            .reading
                            .regions
                            .borrow()
                            .iter()
                            .find(|r| r.raw.start == at && r.action.is_none())
                            .map(|r| r.bounds.top());
                        if before.is_some_and(|y| y <= top + px(1.)) {
                            s.flow.scroll(s.item(&s.file.borrow(), at));
                        }
                    }
                },
            ));
        }
        header = header
            .child(copy)
            .children(source_button)
            .h(px(40.))
            .w(px(width - 2.));
        card = card.child(div().h(px(40.)).flex_none()).children(failure);
        if active && let Some(f) = &meta.fence {
            card = card.child(self.raw(f.opening.clone(), inner));
        }
        let fmt = fmt.clone();
        let id = fmt.id;
        let caret = self.show_caret;
        let body = gpui::canvas(
            move |bounds, w, cx| {
                let s = tab(cx, id).text()?;
                let file = s.file.borrow();
                let (code, meta) = find(&file.preview.md.as_ref()?.blocks, at)?;
                let mut cache = s.reading.code_layouts.borrow_mut();
                let layout = cache.get_mut(&at)?;
                let viewport = fmt.viewport;
                let visible = f32::from((viewport.top() - bounds.top()).max(px(0.))) + y;
                let first = layout
                    .first((visible / h) as usize, meta.lines.len())
                    .saturating_sub(1);
                let offset = h * layout.row(first) as f32 - y;
                // 上一逻辑行可能自身折了几百行，不能把它占用的离屏高度算进可见预算。
                let end = if open {
                    visible + f32::from(viewport.size.height).max(720.) + 2. * h
                } else {
                    y + height + h
                };
                let mut remaining = end - h * layout.row(first) as f32;
                let painter = Painter {
                    fmt: &fmt,
                    flow: &s.flow,
                    w,
                    cx,
                    session: Some(s),
                    requests: Default::default(),
                    editing: active,
                    show_caret: caret,
                    live: active,
                };
                let mut d = col().w(px(inner.max(layout.width)));
                let mut state = HighlightState::default();
                for line in &meta.lines[first.saturating_sub(64)..first] {
                    if line.code.len() <= 32768 {
                        state.line(lang, code.get(line.code.clone()).unwrap_or_default());
                    }
                }
                let mut changed = false;
                for (i, line) in meta.lines.iter().enumerate().skip(first) {
                    if remaining <= 0. {
                        break;
                    }
                    let text = code.get(line.code.clone()).unwrap_or_default();
                    let runs = syntax(text, lang, &mut state, &fmt.mono, t);
                    let measure = painter
                        .w
                        .text_system()
                        .shape_text(
                            text.to_owned().into(),
                            px(em),
                            &runs,
                            wrap.then_some(px(inner)),
                            None,
                        )
                        .ok();
                    let result = measure.as_ref().and_then(|m| m.first());
                    let extra = result.map_or(0, |m| m.wrap_boundaries.len());
                    if extra > 0 && layout.extra.insert(i, extra) != Some(extra) {
                        changed = true;
                    }
                    let room = if wrap {
                        inner
                    } else {
                        result
                            .map_or(inner, |m| f32::from(m.unwrapped_layout.width) + 2.)
                            .max(inner)
                    };
                    if room > layout.width {
                        layout.width = room;
                        changed = true;
                    }
                    d = d.child(painter.line(
                        text,
                        line.raw.start,
                        runs,
                        map(line),
                        LineStyle {
                            width: room,
                            em,
                            leading: 1.68,
                            wrap,
                            align: TextAlign::Left,
                        },
                    ));
                    remaining -= h * (extra + 1) as f32;
                }
                let target = if let Some(row) = restored_y {
                    Some((row - y).max(0.) as usize)
                } else if s.flow.reveal && (active || hit) {
                    let i = meta
                        .lines
                        .partition_point(|line| line.raw.end < s.flow.head);
                    Some(layout.row(i) * h as usize)
                } else {
                    None
                };
                drop(cache);
                drop(file);
                let mut el = d.into_any_element();
                let origin = bounds.origin + point(px(-x), px(offset));
                el.prepaint_as_root(origin, bounds.size.map(AvailableSpace::Definite), w, cx);
                Some((el, changed, target))
            },
            move |bounds, view: Option<(AnyElement, bool, Option<usize>)>, w, cx| {
                if progress < 1. {
                    w.request_animation_frame();
                }
                if let Some((mut el, changed, target)) = view {
                    el.paint(w, cx);
                    if restored_y.is_some()
                        && let Some(s) = tab_mut(cx, id).text_mut()
                    {
                        s.reading.local.entry(at).or_default().y = y;
                    }
                    if reveal.is_some()
                        && x != prefs.x
                        && let Some(s) = tab_mut(cx, id).text_mut()
                    {
                        s.reading.local.entry(at).or_default().x = x;
                    }
                    if changed {
                        w.refresh();
                    }
                    if let Some(y) = target {
                        let f = tab(cx, id).flow().unwrap();
                        let view = f.list.viewport_bounds();
                        let top = bounds.top() + px(y as f32);
                        if top < view.top() + px(40.) || top > view.bottom() - px(h) {
                            f.list.scroll_by(
                                top - view.top() - restore.map_or(px(88.), |(_, dy)| dy),
                            );
                            w.refresh();
                        }
                    }
                }
            },
        )
        .w(px(inner))
        .h(px(height));
        // 两条轨道只占原有内边距，不覆盖末行、折叠按钮或彼此的点击区域。
        card = card.child(
            div()
                .relative()
                .flex_none()
                .w_full()
                .px(px(13.))
                .py(px(12.))
                .child(
                    div()
                        .overflow_hidden()
                        .w(px(inner))
                        .h(px(height))
                        .child(body),
                )
                .when(max_y > 0., |d| {
                    d.child(
                        self.scrollbar(at, gpui::Axis::Vertical, height, max_y, y)
                            .absolute()
                            .right_0()
                            .top(px(12.)),
                    )
                })
                .when(max_x > 0., |d| {
                    d.child(
                        self.scrollbar(at, gpui::Axis::Horizontal, inner, max_x, x)
                            .absolute()
                            .bottom_0()
                            .left(px(13.)),
                    )
                }),
        );
        if active && let Some(end) = meta.fence.as_ref().and_then(|f| f.closing.clone()) {
            card = card.child(self.raw(end, inner));
        }
        if !open {
            card = card.child(
                row()
                    .justify_center()
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(
                            t.reading.map_or(mix(t.chrome, t.surface, 0.32), |p| p.code),
                            0.,
                        ),
                        gpui::linear_color_stop(t.chrome, 1.),
                    ))
                    .child(
                        self.button(
                            "code-more",
                            at,
                            format!(
                                "⌄   {}  ({} {})",
                                tr("展开全部"),
                                meta.lines.len(),
                                tr("行")
                            ),
                            move |s| {
                                let local = s.reading.local.entry(at).or_default();
                                local.open = Some(true);
                                local.toggled = Some(Instant::now());
                                local.y = 0.;
                            },
                        )
                        .text_color(t.accent),
                    ),
            );
        }
        // 短横线有独立命中行，不与横滚条或展开按钮重叠。手调高度仅存于当前分栏。
        if rows > 1 && (!open || !long) && failure_is_clear {
            let view = self.fmt.view.clone();
            card = card.child(
                row()
                    .id(("code-resize", at))
                    .h(px(12.))
                    .justify_center()
                    .cursor(CursorStyle::ResizeUpDown)
                    .role(gpui::Role::Button)
                    .aria_label(tr("调整预览高度，双击还原"))
                    .hover(move |d| d.bg(t.soft))
                    .active(move |d| d.bg(t.line))
                    .child(
                        div()
                            .rounded_full()
                            .w(px(38.))
                            .h(px(3.))
                            .bg(mix(t.line, t.muted, 0.5)),
                    )
                    .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                        cx.stop_propagation();
                        let _ = view.update(cx, |v, cx| {
                            if let Some(s) = tab_mut(cx, id).text_mut() {
                                s.reading.brake(at);
                                if e.click_count >= 2 {
                                    s.reading.local.entry(at).or_default().code_height = None;
                                } else {
                                    v.drag_button = MouseButton::Left;
                                    v.drag = Some(Drag::MarkdownMedia(media::Grab::Height {
                                        tab: id,
                                        at,
                                        origin: e.position.y,
                                        height,
                                        min: h,
                                        max: full,
                                    }));
                                }
                                cx.notify();
                            }
                        });
                    }),
            );
        }
        let top = self.fmt.viewport.top();
        // 顶栏与正文分别 prepaint，吸顶使用当前块真实底部约束，不会盖住下一段。
        card = card.child(
            gpui::canvas(
                move |b, w, cx| {
                    let mut el = header.into_any_element();
                    let y = if open && long {
                        sticky(b.top(), b.bottom(), top, px(40.))
                    } else {
                        b.top()
                    };
                    el.prepaint_as_root(
                        point(b.left(), y),
                        size(
                            AvailableSpace::Definite(b.size.width),
                            AvailableSpace::Definite(px(40.)),
                        ),
                        w,
                        cx,
                    );
                    el
                },
                |_, mut el, w, cx| el.paint(w, cx),
            )
            .absolute()
            .inset_0(),
        );
        self.region(card, b.source_range.clone(), None, (max_x, max_y))
    }
}

#[test]
fn preview_and_sticky() {
    assert_eq!(preview(8, 24., 800.), 8);
    assert_eq!(preview(9, 24., 800.), 8);
    assert_eq!(preview(20_000, 24., 400.), 5);
    assert_eq!(sticky(px(-210.), px(92.), px(0.), px(36.)), px(0.));
    assert_eq!(sticky(px(-210.), px(20.), px(0.), px(36.)), px(-16.));
}

#[test]
fn search_scrolls_only_as_far_as_needed_inside_wide_code() {
    assert_eq!(reveal_x(100., 320., 800., 130., 220.), 100.);
    assert_eq!(reveal_x(0., 320., 800., 1050., 1118.), 800.);
    assert_eq!(reveal_x(800., 320., 800., 4., 32.), 0.);
    assert_eq!(reveal_x(0., 320., 800., 400., 930.), 400.);
}
