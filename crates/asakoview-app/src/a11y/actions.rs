//! 只在已提交的映射上做正反投影。失效的客户端范围不能命中新标签或新修订。
use super::*;

type Runs = [(NodeId, Mapping)];

fn position(runs: &Runs, at: usize, right: bool) -> Option<(usize, TextPosition)> {
    let mut fallback = None;
    for (i, (node, m)) in runs.iter().enumerate() {
        if at < m.start || at > m.end() {
            continue;
        }
        let pos = |character_index| {
            (
                i,
                TextPosition {
                    node: *node,
                    character_index,
                },
            )
        };
        if m.source.is_empty() {
            return Some(pos(0));
        }
        for (j, unit) in m.source.iter().enumerate() {
            if right && at == unit.end {
                return Some(pos(j + 1));
            }
            if !right && at == unit.start {
                return Some(pos(j));
            }
            if at == unit.start {
                fallback = Some(pos(j));
            }
            if at == unit.end {
                fallback = Some(pos(j + 1));
            }
            if j > 0 && m.source[j - 1].end < at && at < unit.start {
                return Some(pos(j));
            }
        }
    }
    fallback
}

fn contiguous(runs: &Runs, view: View) -> bool {
    runs.windows(2).all(|pair| {
        let end = pair[0].1.end();
        let start = pair[1].1.start;
        // 仅 Markdown 阅览允许跳过隐藏标记。普通行、源码和纸面不能把裁掉的
        // 中段或未到的页当作空串拼进一份看似完整的选择。
        end == start || matches!(view, View::Text(key, ViewMode::Reading, ..) if key.rich==RichViewKind::Markdown)
            && end < start
    })
}

pub(super) fn selection(runs: &Runs, a: usize, b: usize, view: View) -> Option<TextSelection> {
    let (first, lo) = position(runs, a.min(b), false)?;
    let (last, hi) = if a == b {
        (first, lo)
    } else {
        position(runs, a.max(b), true)?
    };
    if !contiguous(runs.get(first..=last)?, view) {
        return None;
    }
    let (anchor, focus) = if a > b { (hi, lo) } else { (lo, hi) };
    Some(TextSelection { anchor, focus })
}

pub(super) fn source(runs: &Runs, request: TextSelection, view: View) -> Option<(usize, usize)> {
    let key = |p: TextPosition| {
        Some((
            runs.iter().position(|(id, _)| *id == p.node)?,
            p.character_index,
        ))
    };
    let a = key(request.anchor)?;
    let b = key(request.focus)?;
    if !contiguous(&runs[a.0.min(b.0)..=a.0.max(b.0)], view) {
        return None;
    }
    Some((runs[a.0].1.at(a.1, a > b)?, runs[b.0].1.at(b.1, b > a)?))
}

impl Frame {
    fn current(&self, v: &WorkspaceWindow, w: &Window, cx: &App) -> bool {
        w.is_a11y_active()
            && self.window == w.window_handle().window_id()
            && v.modal == Modal::None
            && v.closing.is_none()
            && !app(cx).blocked()
            && v.searches.active.is_none()
            && v.page_editor.is_none()
            && !v.pdf_input_active(cx)
            && (v.nav.reading() == Some(self.id)
                || v.split
                    .as_ref()
                    .is_some_and(|s| s.visible_ids().any(|id| id == self.id)))
            && app(cx)
                .sessions
                .get(&self.id)
                .is_some_and(|e| e.owner == v.entity_id && View::of(e) == Some(self.view))
    }

    pub(super) fn select(
        &self,
        request: TextSelection,
        v: &mut WorkspaceWindow,
        w: &mut Window,
        cx: &mut Context<WorkspaceWindow>,
    ) {
        if !self.current(v, w, cx) {
            return;
        }
        let Some((anchor, focus)) = source(&self.state.borrow().committed, request, self.view)
        else {
            return;
        };
        let id = self.id;
        let entry = tab(cx, id);
        match self.view {
            View::Paper(..) => {
                let page = anchor / PAGE;
                // 原页选区只有一页；跨页请求绝不偷偷收窄到第一页。
                if focus / PAGE != page {
                    return;
                }
                let Some(text) = canvas::links::cached(doc(cx, id), page) else {
                    return;
                };
                let range = anchor.min(focus) % PAGE..anchor.max(focus) % PAGE;
                if range.end > text.chars.len() {
                    return;
                }
                let s = edit(cx, id);
                s.selection.clear();
                s.selection.text = Some((page, text.clone()));
                s.selection.lines = text.ribbons(range.clone());
                s.selection.range = range;
                s.selection.reversed = anchor > focus;
                if let Some(d) = &mut s.deck {
                    d.clear_selection();
                }
                // 已选页可能已滚出视口。回选该页时让活动端重新可见。
                let edge = if anchor > focus {
                    s.selection.lines.first()
                } else {
                    s.selection.lines.last()
                };
                if let Some(r) = edge.copied() {
                    if !s.pages(&s.view).contains(&page) {
                        s.jump(page);
                    }
                    let p = canvas::relative(&s.layout, page, &s.view);
                    let b = s.layout.rotation(page).rect(r, s.meta.pages[page]);
                    let z = s.view.zoom();
                    let reveal = |lo: f64, hi: f64, limit: f64| {
                        if lo < 0. { lo } else { (hi - limit).max(0.) }
                    };
                    let dx = reveal(p.x + z * b.x, p.x + z * (b.x + b.width), s.dimensions.0);
                    let dy = reveal(p.y + z * b.y, p.y + z * (b.y + b.height), s.dimensions.1);
                    if dx != 0. || dy != 0. {
                        s.pixels((dx, dy));
                    }
                }
            }
            view => {
                let valid = |n: usize| match view {
                    View::Text(..) => entry
                        .text()
                        .is_some_and(|s| s.file.borrow().buf.text().is_char_boundary(n)),
                    _ => doc(cx, id)
                        .source
                        .pages
                        .get(&(n / PAGE))
                        .is_some_and(|page| page.formatted_text().is_char_boundary(n % PAGE)),
                };
                if !valid(anchor) || !valid(focus) {
                    return;
                }
                let f = tab_mut(cx, id).flow_mut().unwrap();
                if f.marked.is_some() {
                    return;
                }
                f.move_to(focus, false);
                f.anchor = anchor;
                f.reveal = true;
                if self.editable {
                    w.notify_text_selection_changed(&v.focus);
                }
            }
        }
        v.focus_pane(id, w, cx);
        cx.notify();
    }

    pub(super) fn scroll(
        &self,
        node: NodeId,
        hint: Option<&ActionData>,
        v: &WorkspaceWindow,
        w: &Window,
        cx: &mut Context<WorkspaceWindow>,
    ) {
        if !self.current(v, w, cx) {
            return;
        }
        let state = self.state.borrow();
        let Some((_, m)) = state.committed.iter().find(|(id, _)| *id == node) else {
            return;
        };
        let clip = state.viewport.unwrap_or(m.clip);
        let bounds = m.bounds;
        let scale = f64::from(w.scale_factor());
        let nearest = |start: f64, end: f64| if start < 0. { start } else { end.max(0.) };
        let top = bounds.y0 - clip.y0;
        let bottom = bounds.y1 - clip.y1;
        let dy = match hint {
            Some(ActionData::ScrollHint(ScrollHint::TopEdge)) => top,
            Some(ActionData::ScrollHint(ScrollHint::BottomEdge)) => bottom,
            _ => nearest(top, bottom),
        } / scale;
        let dx = nearest(bounds.x0 - clip.x0, bounds.x1 - clip.x1) / scale;
        if let Some(f) = tab_mut(cx, self.id).flow_mut() {
            f.brake();
            f.pan_x(px(dx as f32));
            f.list.scroll_by(px(dy as f32));
        } else {
            let s = edit(cx, self.id);
            s.brake(Instant::now());
            let page = m.start / PAGE;
            if s.paged.is_some() && !s.pages(&s.view).contains(&page) {
                s.jump(page);
            } else {
                s.pixels((dx, dy));
            }
        }
        cx.notify();
    }
}
