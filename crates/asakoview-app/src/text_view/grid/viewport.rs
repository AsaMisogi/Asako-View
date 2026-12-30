//! 固定行号、列头和底部滑轨共用同一套列坐标。滚动时最多多排版两侧的残列；
//! 选区和工作簿的稀疏行列都保留原始索引，绝不按屏幕上的第几个格子保存。
use super::super::scrollbar::{DragOffset, Track};
use super::*;

const GUTTER: f32 = 58.;
/// 网格所有通道（冻结表头、普通行、拖选命中与滑轨）的唯一几何。
/// 取不低于 12px 的可读块，行列数来自已有索引，不遍历单元格。
#[derive(Clone, Copy, Debug)]
struct GridMetrics {
    width: f32,
    row: f32,
    scale: f32,
}
impl GridMetrics {
    fn solve(
        base: f32,
        view: (f32, f32),
        cols: usize,
        rows: usize,
        mode: Option<config::PictureZoomMode>,
        manual: f32,
    ) -> Self {
        use config::PictureZoomMode::*;
        let cw = (base * 8.).max(110.);
        let rh = (base * 1.55 + 10.).max(33.);
        let min = (12. / base.max(1.)).clamp(0.65, 1.);
        let fit = |available: f32, unit: f32, count: usize| {
            let n = ((available / (unit * min)).floor() as usize).clamp(1, count.max(1));
            (available / (unit * n as f32)).clamp(min, 1.25)
        };
        let w = (view.0 - GUTTER).max(1.);
        let h = view.1;
        let scale = match mode {
            Some(ActualSize) => 1.,
            Some(FitWidth | FitWindow) if w <= 1. => 1.,
            Some(FitWidth) => fit(w, cw, cols),
            Some(FitWindow) => {
                if h > 1. {
                    fit(w, cw, cols).min(fit(h, rh, rows))
                } else {
                    fit(w, cw, cols)
                }
            }
            None => manual,
        };
        Self {
            width: cw * scale,
            row: rh * scale,
            scale,
        }
    }
}
pub(in crate::text_view) fn grid_scale(s: &TextSession, w: f32, h: f32, base: f32) -> f32 {
    let f = s.file.borrow();
    let extent = bounds(&f, s.sheet_top(&f));
    GridMetrics::solve(
        base,
        (w, h),
        extent.right + 1,
        extent.bottom - extent.top + 1,
        s.flow.zoom_mode,
        s.flow.zoom as f32,
    )
    .scale
}
#[derive(Clone, Copy)]
struct Columns {
    metrics: GridMetrics,
    first: usize,
    end: usize,
    width: f32,
    skip: f32,
    limit: usize,
}
impl Columns {
    fn new(s: &TextSession, w: f32, em: f32, total: usize) -> Self {
        let total = total.max(1);
        let view = (w - GUTTER).max(36.);
        let scale = (s.flow.zoom as f32).clamp(0.25, 5.);
        let metrics = GridMetrics::solve(em / scale, (w, 0.), total, 1, None, scale);
        let width = metrics.width;
        let n = (((view + 0.01) / width).floor() as usize).clamp(1, total);
        let limit = total - n;
        let first = s.first_col.min(limit);
        let skip = if first == limit {
            0.
        } else {
            s.structured.grid.fraction * width
        };
        Self {
            metrics,
            first,
            end: (first + n + usize::from(skip > 0. || width * n as f32 + 0.01 < view)).min(total),
            width,
            skip,
            limit,
        }
    }
    fn at(self, x: f32) -> usize {
        self.first
            + (((x - GUTTER + self.skip).max(0.) / self.width) as usize)
                .min(self.end - self.first - 1)
    }
    /// 用负外边距裁掉部分可见列，行号永远不随内容移动。
    fn band(self) -> Div {
        row()
            .flex_1()
            .min_w_0()
            .items_stretch()
            .overflow_hidden()
            .child(div().flex_none().ml(px(-self.skip)))
    }
}
impl TextSession {
    fn sheet_top(&self, f: &TextFile) -> usize {
        let top = self.flow.list.logical_scroll_top().item_ix;
        let Some(book) = &f.office else {
            return 0;
        };
        let Some(active) = book.sheet(self.structured.cell.0) else {
            return book.sheet(top).map_or(0, |s| s.start);
        };
        // 同屏出现两张表时，以活动格所在表作为列头、滑轨和页签的共同目标。
        if self.flow.reveal
            || self.structured.draft.is_some()
            || (active.start <= top && top < active.start + active.rows.len())
            || (active.start > top
                && self
                    .flow
                    .list
                    .bounds_for_item(active.start)
                    .is_some_and(|b| b.top() < self.flow.list.viewport_bounds().bottom()))
        {
            active.start
        } else {
            book.sheet(top).map_or(0, |s| s.start)
        }
    }
    fn set_column(&mut self, offset: f32) {
        let x = offset.max(0.);
        self.first_col = x.floor() as usize;
        self.structured.grid.fraction = x.fract();
        self.flow.reveal = false;
    }
    fn column_offset(&self) -> f32 {
        self.first_col as f32 + self.structured.grid.fraction
    }
    pub fn pan_columns(&mut self, delta: f32, lines: bool) {
        let f = self.file.borrow();
        let total = bounds(&f, self.sheet_top(&f)).right + 1;
        let (w, em, _) = self.flow.metrics;
        let c = Columns::new(self, w, em, total);
        let step = if lines { 28. } else { c.width };
        drop(f);
        self.flow.brake();
        self.set_column((self.column_offset() + delta / step).min(c.limit as f32));
    }
}

pub(in crate::text_view) fn follow(s: &mut TextSession, w: f32, em: f32) {
    if !s.grid() {
        return;
    }
    // 只有滚出整张工作表才切换编辑目标；输入法组合期间禁止跨表。
    let file = s.file.clone();
    let f = file.borrow();
    if let Some(book) = &f.office
        && !s.flow.reveal
        && s.structured.draft.is_none()
    {
        let top = s.flow.list.logical_scroll_top().item_ix;
        if let Some(sh) = book.sheet(s.structured.cell.0)
            && s.sheet_top(&f) != sh.start
            && let Some(visible) = book.sheet(top)
        {
            s.choose(
                (top, s.first_col.min(visible.cols.len().saturating_sub(1))),
                Kind::Cells,
                false,
            );
        }
    }
    let (i, j) = s.structured.cell;
    let total = bounds(&f, if s.flow.reveal { i } else { s.sheet_top(&f) }).right + 1;
    let c = Columns::new(s, w, em, total);
    let mut offset = s.column_offset().min(c.limit as f32);
    if s.flow.reveal {
        offset = offset
            .min(j as f32)
            .max((j + 1).saturating_sub(total - c.limit) as f32);
    }
    s.first_col = offset.floor() as usize;
    s.structured.grid.fraction = offset.fract();
    if let Some(d) = &s.structured.draft {
        d.flow.geometry.borrow_mut().clear();
    }
}

#[derive(Clone, Copy)]
pub enum Grab {
    Scroll(TabId, DragOffset, f32),
    Select(TabId, Kind, Point<Pixels>),
    Text(TabId),
}
impl Grab {
    pub fn apply(self, p: Point<Pixels>, cx: &mut App) {
        let (id, kind) = match self {
            Grab::Text(id) => {
                if let Some(d) = state(cx)
                    .sessions
                    .get_mut(&id)
                    .and_then(TabEntry::text_mut)
                    .and_then(|s| s.structured.draft.as_mut())
                    && let Some((at, _)) = d.flow.nearest(p)
                {
                    d.flow.move_to(at, true);
                }
                return;
            }
            Grab::Scroll(id, drag, width) => {
                if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut) {
                    s.set_column(drag.at(f32::from(p.x)) / width);
                }
                return;
            }
            Grab::Select(id, kind, origin) => {
                // 按下即选中，未超过拖动阈值的抬起不重复命中（尤其是冻结表头）。
                if (p.x - origin.x).abs().max((p.y - origin.y).abs()) < px(2.) {
                    return;
                }
                (id, kind)
            }
        };
        let Some(s) = state(cx)
            .sessions
            .get_mut(&id)
            .and_then(TabEntry::text_mut)
            .filter(|s| s.grid())
        else {
            return;
        };
        let list = &s.flow.list;
        let b = list.viewport_bounds();
        let f = s.file.borrow();
        let (mut i, mut j) = s.structured.cell;
        let sheet = bounds(&f, i);
        let (w, em, _) = s.flow.metrics;
        let c = Columns::new(s, w, em, sheet.right + 1);
        if kind != Kind::Rows {
            j = c.at(f32::from(p.x - b.left()));
            if p.x > b.right() {
                j = (j + 1).min(sheet.right);
            }
            if p.x < b.left() + px(GUTTER) {
                j = c.first.saturating_sub(1);
            }
        }
        if kind != Kind::Cols {
            // 只查当前可见的已测量行，兼容格内换行造成的非固定行高。
            for k in list.logical_scroll_top().item_ix..list.item_count() {
                let Some(row) = list.bounds_for_item(k) else {
                    break;
                };
                if row.top() >= b.bottom() {
                    break;
                }
                if let Some(r) = s.grid_row_number(k) {
                    i = r;
                }
                if row.bottom() > p.y {
                    break;
                }
            }
            if p.y < b.top() && s.structured.header {
                i = 0;
            }
            if p.y > b.bottom() {
                list.scroll_by(px(20.));
            }
            if p.y < b.top() {
                list.scroll_by(px(-20.));
            }
        }
        drop(f);
        let at = sheet.clamp((i, j));
        if at != s.structured.cell {
            s.choose(at, kind, true);
            if j < c.first || j >= c.first + sheet.right + 1 - c.limit {
                let n = sheet.right + 1 - c.limit;
                s.set_column(c.first.min(j).max((j + 1).saturating_sub(n)) as f32);
            }
        }
    }
}

fn press(
    id: TabId,
    at: Cell,
    kind: Kind,
    view: gpui::WeakEntity<WorkspaceWindow>,
) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static {
    move |e, w, cx| {
        let _ = view.update(cx, |v, cx| {
            if !matches!(v.modal, Modal::None | Modal::Search) {
                return;
            }
            v.modal = Modal::None;
            w.focus(&v.focus, cx);
            let s = tab_mut(cx, id).text_mut().unwrap();
            if kind == Kind::Cells
                && s.structured.cell == at
                && let Some(d) = &mut s.structured.draft
            {
                if let Some((at, _)) = d.flow.nearest(e.position) {
                    d.flow.move_to(at, e.modifiers.shift);
                    v.drag_button = MouseButton::Left;
                    v.drag = Some(Drag::Grid(Grab::Text(id)));
                }
            } else {
                s.choose(at, kind, e.modifiers.shift);
                if kind == Kind::Cells && e.click_count >= 2 && !s.protected() {
                    s.start_cell(false);
                    s.flow.reveal = true;
                } else if kind != Kind::All {
                    v.drag_button = MouseButton::Left;
                    v.drag = Some(Drag::Grid(Grab::Select(id, kind, e.position)));
                }
            }
            w.notify_text_selection_changed(&v.focus);
            cx.notify();
        });
        cx.stop_propagation();
    }
}

fn heading(t: Theme, metrics: GridMetrics, width: f32, name: String, lit: bool) -> Div {
    row()
        .flex_none()
        .justify_center()
        .w(px(width))
        .text_size(px((12. * metrics.scale).clamp(11., 22.)))
        .text_color(if lit { t.accent } else { t.muted })
        .bg(if lit { t.soft } else { t.chrome })
        .border_r_1()
        .border_color(t.line)
        .when(lit, |d| d.font_weight(FontWeight::SEMIBOLD))
        .cursor_pointer()
        .hover(move |d| d.bg(mix(t.chrome, t.accent, 0.17)).text_color(t.accent))
        .child(name)
}
fn headers(
    id: TabId,
    s: &TextSession,
    f: &TextFile,
    i: usize,
    c: Columns,
    t: Theme,
    view: gpui::WeakEntity<WorkspaceWindow>,
) -> Div {
    let sheet = f.office.as_ref().and_then(|b| b.sheet(i));
    let r = s.rectangle(f);
    let extent = bounds(f, i);
    let active = extent.contains(s.structured.cell);
    let mut band = c.band();
    // 点列头时保留当前可见的行作为键盘输入落点，避免长表输入跳回首行。
    let target_row = s
        .grid_row_number(s.flow.list.logical_scroll_top().item_ix)
        .filter(|&row| extent.contains((row, 0)))
        .unwrap_or(i);
    for j in c.first..c.end {
        let name = column(
            sheet
                .and_then(|sh| sh.cols.get(j))
                .copied()
                .unwrap_or(j + 1),
        );
        band = band.child(
            heading(
                t,
                c.metrics,
                c.width,
                name,
                active && (r.left..=r.right).contains(&j),
            )
            .on_mouse_down(
                MouseButton::Left,
                press(id, (target_row, j), Kind::Cols, view.clone()),
            ),
        );
    }
    row()
        .w_full()
        .flex_none()
        .h(px((28. * c.metrics.scale).max(23.)))
        .items_stretch()
        .border_b_1()
        .border_color(t.line)
        .child(
            heading(t, c.metrics, GUTTER, "◢".into(), active && r == extent)
                .on_mouse_down(
                    MouseButton::Left,
                    press(id, (target_row, c.first), Kind::All, view),
                )
                .id(("grid-all", i))
                .tooltip(|_, cx| cx.new(|_| Tip::action(tr("全选"))).into()),
        )
        .child(band)
}

impl Painter<'_> {
    /// XLSX 与 CSV 共享绘制、命中和格内 IME；非活动格不创建编辑器，也不计算离屏字形。
    pub(in crate::text_view) fn sheet_row(
        &mut self,
        s: &TextSession,
        f: &TextFile,
        i: usize,
        header: bool,
    ) -> Div {
        let t = self.fmt.t;
        let em = self.fmt.size;
        let id = self.fmt.id;
        let view = &self.fmt.view;
        let c = Columns::new(s, self.fmt.width, em, bounds(f, i).right + 1);
        let sheet = f.office.as_ref().and_then(|b| b.sheet(i));
        let text = f.buf.text();
        let table = f.preview.table.as_ref();
        if sheet.is_none() && table.is_none() || table.is_some_and(|t| i >= t.rows.len()) {
            return div();
        }
        let mut fields = table.map(|t| t.fields(text, i, c.first));
        let mut at = if sheet.is_some() {
            let (Some(row), Some(start)) = (f.buf.line(i), f.buf.line_start(i)) else {
                return div();
            };
            start
                + s.structured
                    .offsets
                    .borrow_mut()
                    .at(f.buf.revision(), i, row, c.first)
        } else {
            0
        };
        let mut values = sheet
            .and_then(|_| text.get(at..f.buf.line_range(i)?.end))
            .map(|v| v.split('\t'));
        let selection = s.rectangle(f);
        let selected_row = (selection.top..=selection.bottom).contains(&i);
        let mut band = c.band();
        let base = if header {
            mix(t.chrome, t.accent, 0.05)
        } else if i % 2 == 1 {
            t.reading
                .map_or(mix(t.surface, t.muted, 0.032), |p| p.stripe)
        } else {
            t.surface
        };
        for j in c.first..c.end {
            let (start, v) = if let Some(fields) = &mut fields {
                fields
                    .next()
                    .map_or((usize::MAX, std::borrow::Cow::Borrowed("")), |span| {
                        (span.start, Table::value(&text[span]))
                    })
            } else {
                let v = values.as_mut().and_then(|v| v.next()).unwrap_or("");
                let from = at;
                at += v.len() + 1;
                (from, std::borrow::Cow::Borrowed(v))
            };
            let selected = selection.contains((i, j));
            let active = s.structured.cell == (i, j);
            let hit = if sheet.is_some() {
                let n = s.flow.hits.partition_point(|h| h.range.start < start);
                s.flow
                    .hits
                    .get(n)
                    .is_some_and(|h| h.range.start < start.saturating_add(v.len()))
            } else {
                s.structured.hits.binary_search(&start).is_ok()
            };
            let mut cell = col()
                .flex_none()
                .relative()
                .w(px(c.width))
                .overflow_hidden()
                .min_h(px(c.metrics.row))
                .justify_center()
                .px(px(9. * c.metrics.scale))
                .py(px(5. * c.metrics.scale))
                .border_r_1()
                .border_color(t.line)
                .text_size(px(em))
                .font_family(self.fmt.reading.clone())
                .text_color(if header || sheet.is_some() && v.starts_with('=') {
                    t.accent
                } else {
                    t.ink
                })
                .when(header, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(hit, |d| {
                    d.bg(t
                        .reading
                        .map_or(mix(t.surface, rgb(0xf2ac34), 0.30), |p| p.current))
                })
                .when(selected && !hit, |d| {
                    d.bg(t.reading.map_or(
                        mix(t.surface, t.accent, if active { 0.055 } else { 0.14 }),
                        |p| p.selection,
                    ))
                })
                .when(!selected, |d| {
                    d.hover(move |d| d.bg(mix(t.surface, t.accent, 0.07)))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    press(id, (i, j), Kind::Cells, view.clone()),
                );
            if active && let Some(d) = &s.structured.draft {
                let painter = Painter {
                    fmt: self.fmt,
                    flow: &d.flow,
                    requests: Default::default(),
                    session: self.session,
                    cx: self.cx,
                    w: self.w,
                    editing: true,
                    show_caret: true,
                    live: false,
                };
                for k in 0..d.buf.line_count() {
                    let line = d.buf.line(k).unwrap();
                    cell = cell.child(painter.line(
                        line,
                        d.buf.line_start(k).unwrap(),
                        vec![run(&self.fmt.reading, line.len(), t.ink)],
                        vec![],
                        LineStyle {
                            width: (c.width - 18. * c.metrics.scale - 1.).max(1.),
                            em,
                            leading: 1.55,
                            wrap: true,
                            align: TextAlign::Left,
                        },
                    ));
                }
            } else if !v.is_empty() {
                let wrap = s.structured.grid.wrap;
                let value = if !wrap && v.contains('\n') {
                    v.replace('\n', " ↵ ")
                } else {
                    v.into_owned()
                };
                // 只对工作簿数值右对齐。CSV 编号和前导零等应按文本原样浏览。
                let numeric = sheet.is_some()
                    && (!value.starts_with('0') || value == "0" || value.starts_with("0."))
                    && value.parse::<f64>().is_ok_and(f64::is_finite);
                cell = cell.child(
                    div()
                        .w_full()
                        .when(!wrap, |d| d.truncate())
                        .when(numeric, |d| d.text_right())
                        .child(value),
                );
            }
            if selected {
                // 叠加轮廓而不更改盒模型，拖选时文字和整行高度均不抖动。
                cell = cell.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_color(t.accent)
                        .when(active || j == selection.left, |d| d.border_l_2())
                        .when(active || j == selection.right, |d| d.border_r_2())
                        .when(active || i == selection.top, |d| d.border_t_2())
                        .when(active || i == selection.bottom, |d| d.border_b_2()),
                );
            }
            band = band.child(cell);
        }
        let number = sheet
            .and_then(|sh| sh.rows.get(i.checked_sub(sh.start)?))
            .copied()
            .unwrap_or(i + 1);
        let body = row()
            .flex_none()
            .w_full()
            .items_stretch()
            .border_b_1()
            .border_color(t.line)
            .bg(base)
            .child(
                heading(t, c.metrics, GUTTER, number.to_string(), selected_row).on_mouse_down(
                    MouseButton::Left,
                    press(id, (i, c.first), Kind::Rows, view.clone()),
                ),
            )
            .child(band);
        if let Some(sh) = sheet.filter(|sh| i != 0 && i == sh.start) {
            col()
                .w_full()
                .flex_none()
                .child(
                    row()
                        .h(px(30.))
                        .px_3()
                        .text_size(ui_size(13.))
                        .text_color(t.accent)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(sh.name.clone())
                        .when(sh.protected(), |d| d.child(tr(" · 已保护"))),
                )
                .child(headers(id, s, f, i, c, t, view.clone()))
                .child(body)
        } else {
            body
        }
    }
}

pub(in crate::text_view) fn controls(
    id: TabId,
    s: &TextSession,
    f: &TextFile,
    w: f32,
    em: f32,
    immersive: bool,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let t = theme(cx);
    let i = s.sheet_top(f);
    let c = Columns::new(s, w, em, bounds(f, i).right + 1);
    if immersive {
        return headers(id, s, f, i, c, t, cx.weak_entity());
    }
    let rect = s.rectangle(f);
    let at = s.structured.cell;
    let range = if rect.single() {
        label(f, at)
    } else {
        format!(
            "{}:{}",
            label(f, (rect.top, rect.left)),
            label(f, (rect.bottom, rect.right))
        )
    };
    let mut tools = strip("grid-actions", t);
    for (label, cmd) in [
        (tr("撤销"), Cmd::Undo(false)),
        (tr("重做"), Cmd::Undo(true)),
        (tr("剪切"), Cmd::Cut),
        (tr("复制"), Cmd::Copy),
        (tr("粘贴"), Cmd::Paste),
    ] {
        if cmd == Cmd::Cut {
            tools = tools.child(line(t));
        }
        tools = tools.child(tool(label, false, cx, move |v, w, cx| v.act(cmd, w, cx)));
    }
    tools = tools
        .child(tool(tr("清除内容"), false, cx, move |v, _, cx| {
            v.clear_grid(id, cx)
        }))
        .child(line(t))
        .child(tool(
            tr("自动换行"),
            s.structured.grid.wrap,
            cx,
            move |_, _, cx| {
                let s = tab_mut(cx, id).text_mut().unwrap();
                s.structured.grid.wrap = !s.structured.grid.wrap;
                s.flow.list.remeasure();
            },
        ));
    if f.preview.table.is_some() {
        tools = tools.child(tool(
            tr("行列与分隔符"),
            s.structured.grid.options,
            cx,
            move |_, _, cx| {
                let g = &mut tab_mut(cx, id).text_mut().unwrap().structured.grid;
                g.options = !g.options;
            },
        ));
    }
    tools = tools
        .child(line(t))
        .child(tool(tr("Σ 选区统计"), false, cx, move |_, _, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            let summary = s.statistics(&s.file.borrow());
            s.structured.grid.stats = Some(summary);
        }));
    if let Some(stats) = &s.structured.grid.stats {
        tools = tools.child(
            div()
                .flex_none()
                .px_2()
                .text_color(t.accent)
                .child(stats.clone()),
        );
    }
    let t = reading_theme(cx);
    let cell = value(f, at);
    let protected = s.protected();
    // 这里只镜像当前值；点击进入同一个格内编辑器，避免出现两个未提交的草稿或两条撤销链。
    let readout = row()
        .bg(t.surface)
        .h(px(33.))
        .flex_none()
        .w_full()
        .border_b_1()
        .border_color(t.line)
        .text_size(ui_size(13.))
        .text_color(t.ink)
        .child(
            row()
                .flex_none()
                .min_w(px(80.))
                .h_full()
                .px_3()
                .justify_center()
                .text_color(t.accent)
                .font_weight(FontWeight::SEMIBOLD)
                .child(range)
                .border_r_1()
                .border_color(t.line),
        )
        .child(div().px_3().text_color(t.muted).italic().child("fx"))
        .child(
            row()
                .id("grid-value")
                .h_full()
                .min_w_0()
                .flex_1()
                .pr_2()
                .when(!protected, |d| {
                    d.cursor(CursorStyle::IBeam)
                        .tooltip(|_, cx| cx.new(|_| Tip::action(tr("编辑单元格"))).into())
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.modal = Modal::None;
                            w.focus(&v.focus, cx);
                            let s = tab_mut(cx, id).text_mut().unwrap();
                            s.start_cell(false);
                            s.flow.reveal = true;
                            w.notify_text_selection_changed(&v.focus);
                            cx.notify();
                        }))
                })
                .child(div().min_w_0().truncate().child(cell.replace('\n', " ↵ "))),
        )
        .when(protected, |d| {
            d.child(div().px_2().text_color(t.muted).child(tr(" · 已保护")))
        });
    let mut panel = col().flex_none().w_full().child(tools);
    if let Some(table) = &f.preview.table {
        panel = panel.child(csv_options(id, s, table, cx));
    }
    panel
        .child(readout)
        .child(headers(id, s, f, i, c, t, cx.weak_entity()))
}

/// 滑块与 Markdown 使用同一最小抓取尺寸和行程反算。直接拖到两端可精确到
/// A 列及最后一列；拖拽中只有视口偏移改变，不结束输入法组合或触发文件编辑。
pub(in crate::text_view) fn footer(
    id: TabId,
    s: &TextSession,
    w: f32,
    em: f32,
    immersive: bool,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let f = s.file.borrow();
    let top = s.sheet_top(&f);
    let t = theme(cx);
    let c = Columns::new(s, w, em, bounds(&f, top).right + 1);
    let mut bar = col().flex_none().w_full().bg(t.chrome);
    if c.limit > 0 && w > GUTTER + 20. {
        let view = w - GUTTER;
        let track = Track::new(view, c.limit as f32 * c.width, s.column_offset() * c.width);
        let origin = Rc::new(std::cell::Cell::new(0.));
        let measured = origin.clone();
        let grip = div()
            .absolute()
            .left(px(track.start))
            .h(px(8.))
            .w(px(track.thumb))
            .rounded_full()
            .bg(mix(t.line, t.muted, 0.78))
            .group_hover("grid-track", move |d| d.bg(t.accent));
        let rail = div()
            .relative()
            .flex_none()
            .group("grid-track")
            .cursor_pointer()
            .ml(px(GUTTER))
            .w(px(view))
            .h(px(16.))
            .py(px(4.))
            .child(
                div()
                    .relative()
                    .h(px(8.))
                    .w_full()
                    .rounded_full()
                    .bg(mix(t.chrome, t.muted, 0.16))
                    .child(grip),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, _, _| measured.set(f32::from(b.left())),
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                    let drag = track.grab(origin.get(), f32::from(e.position.x));
                    let grab = Grab::Scroll(id, drag, c.width);
                    v.drag_button = MouseButton::Left;
                    v.drag = Some(Drag::Grid(grab));
                    grab.apply(e.position, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        bar = bar.child(rail);
    }
    if !immersive && let Some(book) = &f.office {
        bar = bar.child(
            row()
                .id("sheets")
                .w_full()
                .overflow_x_scroll()
                .h(px(32.))
                .gap_1()
                .px_2()
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .children(book.sheets().iter().map(|sh| {
                    let start = sh.start;
                    row()
                        .id(("sheet", start))
                        .flex_none()
                        .px_3()
                        .h(px(25.))
                        .rounded_md()
                        .cursor_pointer()
                        .when(start == top, |d| {
                            d.bg(t.soft)
                                .text_color(t.accent)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .hover(move |d| d.bg(t.soft))
                        .active(move |d| d.bg(mix(t.line, t.accent, 0.16)))
                        .child(sh.name.clone())
                        .when(sh.protected(), |d| d.child(tr(" · 已保护")))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            let s = tab_mut(cx, id).text_mut().unwrap();
                            s.set_column(0.);
                            s.choose((start, 0), Kind::Cells, false);
                            s.flow.scroll(start);
                            w.focus(&v.focus, cx);
                            cx.notify();
                        }))
                })),
        );
    }
    bar
}

#[test]
fn zoom_grid_whole_columns_rows_and_hit_geometry() {
    use config::PictureZoomMode::*;
    let w = GUTTER + 810.;
    let m = |mode| GridMetrics::solve(16., (w, 540.), 100, 100, Some(mode), 3.);
    let actual = m(ActualSize);
    assert_eq!((actual.scale, actual.width), (1., 128.));
    let width = m(FitWidth);
    assert!((width.width * 8. - 810.).abs() < 0.01);
    let page = m(FitWindow);
    assert!(page.scale >= 0.75 && page.scale <= width.scale);
    let c = Columns {
        metrics: width,
        width: width.width,
        first: 2,
        end: 10,
        limit: 92,
        skip: 0.,
    };
    assert_eq!(c.at(GUTTER + width.width * 3.5), 5);
    assert_eq!(
        GridMetrics::solve(16., (0., 0.), 0, 0, Some(FitWindow), 1.).scale,
        1.
    );
    assert!(GridMetrics::solve(16., (2000., 2000.), 1, 1, Some(FitWidth), 1.).scale <= 1.25);
}
