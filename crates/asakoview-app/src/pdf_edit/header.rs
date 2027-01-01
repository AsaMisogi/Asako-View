//! 一个窗口只绑定一个原生输入端点。所有文本（包括尚未输入完的小数）只在本地草稿中保存；
//! 预览不碰共享快照，应用时重新核对文档、所属标签及版本，再产生一次历史操作。
use super::*;
use gpui::{Keystroke, Stateful};
type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Focus(usize),
    Insert(usize),
    Preset(usize),
    All(bool),
    Skip,
    Bold,
    Color(u32),
    Step(bool),
    Apply,
    Cancel,
    Clear,
}
const VARS: [&str; 5] = ["{page}", "{pages}", "{count}", "{file}", "{date}"];
fn presets() -> [String; 3] {
    [
        trf!("第 {} 页 / 共 {} 页", VARS[0], VARS[1]),
        "{page} / {pages}".into(),
        "- {page} -".into(),
    ]
}
fn today() -> String {
    #[cfg(windows)]
    {
        let mut date = windows_sys::Win32::Foundation::SYSTEMTIME::default();
        // SAFETY: GetLocalTime 不持有结构体指针；只在新建规则时冻结一次。
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut date) };
        format!("{:04}-{:02}-{:02}", date.wYear, date.wMonth, date.wDay)
    }
    #[cfg(not(windows))]
    String::new()
}

pub(crate) struct Draft {
    tab: TabId,
    book: DocumentId,
    revision: u64,
    rule: HeaderFooterSpec,
    // 0..6 槽位；6 范围，7 起始，8 字体，9 字号，10 不透明度，11..15 上下左右。
    values: [String; 15],
    active: usize,
    slot: usize,
    all: bool,
    skip_first: bool,
    error: Option<String>,
    fitted: Option<bool>,
    view: ViewportState,
    page: usize,
}
fn ranges(text: &str, n: usize) -> Option<Vec<std::ops::RangeInclusive<usize>>> {
    let mut raw = output::parse_ranges(text, n, false)?;
    if raw.is_empty() {
        return None;
    }
    raw.sort_by_key(|r| *r.start());
    let mut merged: Vec<std::ops::RangeInclusive<usize>> = vec![];
    for r in raw {
        if let Some(last) = merged.last_mut()
            && *r.start() <= last.end() + 1
        {
            *last = *last.start()..=(*last.end()).max(*r.end());
        } else {
            merged.push(r)
        }
    }
    Some(merged)
}
impl Draft {
    fn new(tab: TabId, book: DocumentId, cx: &App) -> Self {
        let e = session(cx, book);
        let s = doc(cx, tab);
        let r = e
            .snapshot
            .header_footer
            .rule()
            .cloned()
            .unwrap_or_else(|| HeaderFooterSpec {
                file: e
                    .original
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                date: today(),
                ..Default::default()
            });
        let slot = r.slots.iter().position(|v| !v.is_empty()).unwrap_or(4);
        let values = std::array::from_fn(|i| match i {
            0..=5 => r.slots[i].clone(),
            6 => r
                .ranges
                .iter()
                .map(|r| {
                    if r.start() == r.end() {
                        (r.start() + 1).to_string()
                    } else {
                        format!("{}-{}", r.start() + 1, r.end() + 1)
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
            7 => r.start.to_string(),
            8 => r.family.clone(),
            9 => r.pt.to_string(),
            10 => ((f32::from(r.rgba[3]) * 100. / 255.).round() as u8).to_string(),
            _ => r.margins[i - 11].to_string(),
        });
        Self {
            tab,
            book,
            revision: e.revision,
            all: r.ranges.is_empty(),
            skip_first: r.skip_first,
            rule: r,
            active: slot,
            slot,
            values,
            error: None,
            fitted: s.fitted,
            view: s.view.clone(),
            page: s.current(),
        }
    }
    fn parse(&self, n: usize) -> Result<HeaderFooterSpec, String> {
        let mut r = self.rule.clone();
        let v = &self.values;
        r.slots.clone_from_slice(&v[..6]);
        r.ranges = if self.all {
            vec![]
        } else {
            ranges(&v[6], n).ok_or(tr("页码范围无效，请输入如 1-3,5"))?
        };
        r.skip_first = self.skip_first;
        r.start = v[7]
            .trim()
            .parse()
            .map_err(|_| tr("起始页码须为非负整数"))?;
        if r.ranges != self.rule.ranges
            || r.start != self.rule.start
            || r.skip_first != self.rule.skip_first
        {
            r.fixed = Default::default()
        }
        r.family = v[8].trim().into();
        if r.family.is_empty() {
            return Err(tr("请填写字体名称").into());
        }
        r.pt = v[9]
            .trim()
            .parse()
            .ok()
            .filter(|x| (4.0..=144.).contains(x))
            .ok_or(tr("字号须为 4–144 pt"))?;
        let alpha = v[10]
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|x| *x <= 100)
            .ok_or(tr("不透明度须为 0–100%"))?;
        if alpha != (u32::from(r.rgba[3]) * 100 + 127) / 255 {
            r.rgba[3] = ((alpha * 255 + 50) / 100) as u8
        }
        for (m, text) in r.margins.iter_mut().zip(&v[11..]) {
            *m = text
                .trim()
                .parse()
                .ok()
                .filter(|x| (0.0..=1000.).contains(x))
                .ok_or(tr("边距须为 0–1000 mm"))?;
        }
        if r.count(n) == 0 {
            return Err(tr("未选中任何页面").into());
        }
        if r.slots.iter().all(|s| s.trim().is_empty()) {
            return Err(tr("请输入页眉或页脚").into());
        }
        r.validate(n).map_err(|err| {
            let msg = err.to_string();
            if let Some(var) = msg.strip_prefix("不支持的变量：") {
                trf!("不支持的变量：{}", var)
            } else if msg.contains("花括号") {
                trf!("不支持的变量：{}", "{…}")
            } else if msg.contains("单行") {
                tr("仅支持单行，每槽最多 2048 字节").into()
            } else {
                tr("页码或规则长度超限").into()
            }
        })?;
        Ok(r)
    }
    fn select(&mut self, i: usize, f: &mut crate::input::Field) {
        self.active = i;
        if i < 6 {
            self.slot = i
        }
        *f = Default::default();
        f.set(&self.values[i]);
        if i < 6 {
            let end = f.value.len();
            f.select(end, end);
        }
    }
}

/// 纸面坐标已包含本轮旋转。以基线减 ascent 定位，避免 GPUI 的行高居中再次偏移。
pub(super) fn paint(tab: TabId, i: usize, b: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
    let s = doc(cx, tab);
    let Some(e) = app(cx).notes.edits.get(&s.meta.id) else {
        return;
    };
    let Some(rule) = s
        .header_preview
        .as_deref()
        .or_else(|| e.snapshot.header_footer.rule())
    else {
        return;
    };
    let Some(num) = rule.number(i, e.snapshot.pages.len()) else {
        return;
    };
    let size = e.snapshot.pages[i].size();
    let z = f32::from(b.size.width) as f64 / size.width;
    if z <= 0. {
        return;
    }
    let style = rule.style();
    let system = w.text_system();
    let mut shapes = vec![];
    let Ok(lines) = rule.layout(size, num, |_, text| {
        let line = input::shape_text(text, &style, z, system);
        let width = f32::from(line.width) as f64 / z;
        shapes.push(line);
        Ok(width)
    }) else {
        return;
    };
    w.with_content_mask(Some(gpui::ContentMask { bounds: b }), |w| {
        for (line, shape) in lines.iter().zip(shapes) {
            let at = b.origin
                + point(
                    px((line.x * z) as f32),
                    px((line.baseline * z) as f32) - shape.ascent,
                );
            let _ = shape.paint(
                at,
                shape.ascent + shape.descent,
                gpui::TextAlign::Left,
                None,
                w,
                cx,
            );
        }
    })
}
pub(crate) fn mini_header(id: TabId, i: usize, cx: &App) -> Option<gpui::AnyElement> {
    let s = doc(cx, id);
    let e = app(cx).notes.edits.get(&s.meta.id)?;
    s.header_preview
        .as_deref()
        .or_else(|| e.snapshot.header_footer.rule())?;
    Some(
        gpui::canvas(|_, _, _| (), move |b, _, w, cx| paint(id, i, b, w, cx))
            .absolute()
            .inset_0()
            .into_any_element(),
    )
}

impl WorkspaceWindow {
    pub(super) fn open_header(&mut self, book: DocumentId, w: &mut Window, cx: &mut Cx) {
        let e = session(cx, book);
        if e.scanning.is_some() {
            return self.notify(tr("正在检查已有页眉和页脚…"), cx);
        }
        if let Some(err) = &e.scan_error {
            return self.notify(err.clone(), cx);
        }
        accept(book, false, cx);
        let id = self.nav.reading().unwrap();
        let mut d = Draft::new(id, book, cx);
        d.select(d.slot, &mut self.field);
        let n = doc(cx, id).meta.pages.len();
        let at = (d.page..n)
            .chain(0..d.page)
            .find(|&i| d.rule.number(i, n).is_some())
            .unwrap_or(d.page);
        self.header_draft = Some(d);
        self.modal = Modal::PdfPanel(Menu::Header);
        // 只在面板存在期间适配纸张；关闭时恢复原阅读线和倍率。
        let s = edit(cx, id);
        s.freeze();
        s.fitted = Some(false);
        s.jump(at);
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(crate) fn sync_header(&mut self, cx: &mut Cx) {
        let Some(d) = &mut self.header_draft else {
            return;
        };
        let live = self.modal == Modal::PdfPanel(Menu::Header)
            && self.nav.reading() == Some(d.tab)
            && app(cx)
                .notes
                .edits
                .get(&d.book)
                .is_some_and(|e| e.revision == d.revision);
        if !live {
            if let Some(s) = state(cx)
                .sessions
                .get_mut(&d.tab)
                .and_then(TabEntry::pdf_mut)
            {
                s.header_preview = None;
                if s.meta.id == d.book && d.page < s.meta.pages.len() {
                    s.fitted = d.fitted;
                    s.jump(d.page);
                    s.view = d.view.clone();
                    s.constrain();
                }
            }
            if self.modal == Modal::PdfPanel(Menu::Header) {
                self.modal = Modal::None;
                self.notify(tr("文档已修改，请重新打开面板"), cx)
            }
            self.header_draft = None;
            return;
        }
        d.values[d.active].clone_from(&self.field.value);
        let s = edit(cx, d.tab);
        let parsed = d.parse(s.meta.pages.len());
        d.error = parsed.as_ref().err().cloned();
        s.header_preview = parsed.ok().map(Arc::new);
    }
    pub(super) fn header_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Cx) -> KeyOutcome {
        if self.field.is_composing() {
            return KeyOutcome::PassToIme;
        }
        match k.key.as_str() {
            "escape" => self.header_action(Op::Cancel, w, cx),
            "enter" => self.header_action(Op::Apply, w, cx),
            "tab" => {
                if let Some(d) = &self.header_draft {
                    self.header_action(
                        Op::Focus((d.slot + if k.modifiers.shift { 5 } else { 1 }) % 6),
                        w,
                        cx,
                    )
                }
            }
            key => self.edit_key(key, k.modifiers.control, w, cx),
        }
        KeyOutcome::Consumed
    }
    fn header_action(&mut self, op: Op, w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        if self.modal != Modal::PdfPanel(Menu::Header)
            || app(cx).blocked()
            || self.closing.is_some()
        {
            return;
        }
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let Some(d) = &mut self.header_draft else {
            return;
        };
        let e = session(cx, book);
        if d.book != book
            || d.revision != e.revision
            || Some(d.tab) != self.nav.reading()
            || e.busy()
        {
            return;
        }
        let n = e.snapshot.pages.len();
        d.values[d.active].clone_from(&self.field.value);
        match op {
            Op::Focus(i) => d.select(i, &mut self.field),
            Op::Insert(i) | Op::Preset(i) => {
                if d.active >= 6 {
                    d.select(d.slot, &mut self.field)
                }
                if matches!(op, Op::Insert(_)) {
                    self.field.insert(None, VARS[i]);
                } else {
                    self.field.set(&presets()[i]);
                    let end = self.field.value.len();
                    self.field.select(end, end);
                }
            }
            Op::All(all) => {
                d.all = all;
                if !all {
                    d.select(6, &mut self.field)
                } else if d.active == 6 {
                    d.select(d.slot, &mut self.field)
                }
            }
            Op::Skip => d.skip_first = !d.skip_first,
            Op::Bold => d.rule.bold = !d.rule.bold,
            Op::Color(rgb) => d.rule.rgba[..3].copy_from_slice(&rgb.to_be_bytes()[1..]),
            Op::Step(next) => {
                let rule = match d.parse(n) {
                    Ok(r) => r,
                    Err(err) => return self.notify(err, cx),
                };
                let s = edit(cx, d.tab);
                let at = s.current();
                let to = (1..=n)
                    .map(|step| {
                        if next {
                            (at + step) % n
                        } else {
                            (at + n - step) % n
                        }
                    })
                    .find(|&i| rule.number(i, n).is_some());
                if let Some(i) = to {
                    s.jump(i)
                }
            }
            Op::Cancel => self.modal = Modal::None,
            Op::Apply | Op::Clear => {
                let after = if op == Op::Clear {
                    HeaderFooter::Clear
                } else {
                    let rule = match d.parse(n) {
                        Ok(r) => r,
                        Err(err) => return self.notify(err, cx),
                    };
                    let style = rule.style();
                    // 应用前用相同的排版器检查全部受影响页；最终写入还会按嵌入字面的真实 advance 复核。
                    for (i, slot) in e.snapshot.pages.iter().enumerate() {
                        if let Some(num) = rule.number(i, n)
                            && rule
                                .layout(slot.size(), num, |_, text| {
                                    Ok(f32::from(
                                        input::shape_text(text, &style, 1., w.text_system()).width,
                                    ) as f64)
                                })
                                .is_err()
                        {
                            return self.notify(
                                trf!("第 {} 页文字越界或重叠，请缩小字号或边距", i + 1),
                                cx,
                            );
                        }
                    }
                    HeaderFooter::Set(Arc::new(rule))
                };
                let before = e.snapshot.header_footer.clone();
                self.modal = Modal::None;
                self.sync_header(cx);
                if before != after {
                    let e = session_mut(cx, book);
                    Arc::make_mut(&mut e.snapshot).header_footer = after.clone();
                    e.history.record(Edit {
                        before: Change::HeaderFooter(before),
                        after: Change::HeaderFooter(after),
                    });
                    e.touch();
                    invalidate(book, 0..usize::MAX, cx);
                }
            }
        }
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
}

fn chip(label: impl Into<String>, op: Op, on: bool, cx: &Cx) -> Stateful<Div> {
    let t = theme(cx);
    row()
        .id(gpui::SharedString::from(format!("hf-{op:?}")))
        .rounded(px(6.))
        .h(px(27.))
        .px(px(7.))
        .gap_1()
        .justify_center()
        .text_size(ui_size(12.))
        .whitespace_nowrap()
        .text_color(if on { t.accent } else { t.ink })
        .bg(if on { t.soft } else { t.chrome })
        .cursor_pointer()
        .hover(move |d| {
            d.bg(if op == Op::Apply {
                mix(t.accent, t.ink, 0.1)
            } else {
                mix(t.soft, t.accent, 0.13)
            })
        })
        .active(move |d| d.bg(t.line))
        .child(label.into())
        .on_click(cx.listener(move |v, _, w, cx| v.header_action(op, w, cx)))
}
impl WorkspaceWindow {
    fn header_field(&self, i: usize, hint: &'static str, cx: &Cx) -> Div {
        let d = self.header_draft.as_ref().unwrap();
        let t = theme(cx);
        let selected = d.active == i;
        let outer = row()
            .flex_1()
            .min_w_0()
            .px(px(6.))
            .h(px(30.))
            .rounded(px(6.))
            .border_1()
            .bg(t.surface)
            .border_color(if selected { t.accent } else { t.line });
        if selected {
            return outer.child(self.editor(hint, cx));
        }
        let value = d.values[i].clone();
        outer
            .cursor_text()
            .hover(move |r| r.border_color(t.accent))
            .child(
                div()
                    .truncate()
                    .text_color(if value.is_empty() { t.muted } else { t.ink })
                    .child(if value.is_empty() {
                        hint.to_owned()
                    } else {
                        value
                    }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    v.header_action(Op::Focus(i), w, cx);
                    cx.stop_propagation()
                }),
            )
    }
    pub(super) fn header_panel(&self, w: &Window, cx: &Cx) -> Div {
        let Some(d) = &self.header_draft else {
            return div();
        };
        let t = theme(cx);
        let view = doc(cx, d.tab);
        let n = view.meta.pages.len();
        let active = view.current();
        let rect = self.chrome.drawer;
        let width = rect
            .map_or(402., |r| r.w - 8.)
            .max(344.)
            .min((f32::from(w.viewport_size().width) - 12.).max(1.));
        let left = rect
            .map_or(6., |r| r.x + 4.)
            .min((f32::from(w.viewport_size().width) - width - 6.).max(0.));
        let height = (f32::from(w.viewport_size().height) - self.header(cx) - 14.).max(110.);
        let mut body = col()
            .id("pdf-header-properties")
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(9.))
            .px_3()
            .py_2();
        let muted = |label: &'static str| div().text_color(t.muted).child(label);
        for (r, name) in [tr("页眉"), tr("页脚")].into_iter().enumerate() {
            let mut slots = row().gap_1().child(muted(name));
            for (c, label) in [tr("左侧"), tr("居中"), tr("右侧")].into_iter().enumerate() {
                slots = slots.child(self.header_field(r * 3 + c, label, cx));
            }
            body = body.child(slots);
        }
        let mut vars = row().gap_1().flex_wrap();
        for (i, label) in [
            tr("页码"),
            tr("总页数"),
            tr("编号页数"),
            tr("文件名"),
            tr("日期"),
        ]
        .into_iter()
        .enumerate()
        {
            let title = match i {
                3 => tr("原件文件名"),
                4 => tr("冻结本地日期"),
                _ => label,
            };
            vars = vars.child(chip(label, Op::Insert(i), false, cx).tooltip(move |_, cx| {
                cx.new(|_| Tip::text(format!("{title} · {}", VARS[i])))
                    .into()
            }));
        }
        let mut choices = row().gap_1().flex_wrap();
        for (i, label) in [
            trf!("第 {} 页 / 共 {} 页", 1, 10),
            "1 / 10".into(),
            "- 1 -".into(),
        ]
        .into_iter()
        .enumerate()
        {
            choices = choices.child(chip(label, Op::Preset(i), false, cx));
        }
        let divider = || div().w_full().h(px(1.)).flex_none().bg(t.line);
        body = body
            .child(vars)
            .child(choices)
            .child(divider())
            .child(
                row()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(tr("全部页面"), Op::All(true), d.all, cx))
                    .child(chip(tr("自定义范围"), Op::All(false), !d.all, cx))
                    .child(
                        chip(tr("跳过首页"), Op::Skip, d.skip_first, cx)
                            .when(d.skip_first, |b| b.child(icon("check", 12.))),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .when(!d.all, |r| r.child(self.header_field(6, "1-3,5", cx)))
                    .child(muted(tr("起始页码")))
                    .child(self.header_field(7, "1", cx)),
            )
            .child(divider())
            .child(
                row()
                    .gap_1()
                    .child(muted(tr("字体")))
                    .child(self.header_field(8, "Microsoft YaHei", cx))
                    .child(div().w(px(58.)).child(self.header_field(9, tr("字号"), cx)))
                    .child("pt")
                    .child(
                        chip("B", Op::Bold, d.rule.bold, cx)
                            .font_weight(FontWeight::BOLD)
                            .tooltip(|_, cx| cx.new(|_| Tip::text(tr("粗体").into())).into()),
                    ),
            );
        let mut palette = row().gap_1().flex_wrap();
        let selected = u32::from_be_bytes([0, d.rule.rgba[0], d.rule.rgba[1], d.rule.rgba[2]]);
        let mut colors = vec![0x343941];
        for c in app(cx)
            .config
            .brushes
            .pdf_colors
            .into_iter()
            .chain([selected])
        {
            if !colors.contains(&c) {
                colors.push(c)
            }
        }
        for color in colors {
            palette = palette.child(
                div()
                    .id(("header-color", color as usize))
                    .rounded_full()
                    .p(px(2.))
                    .border_1()
                    .border_color(if selected == color {
                        t.accent
                    } else {
                        t.elevated
                    })
                    .cursor_pointer()
                    .hover(move |d| d.border_color(t.accent))
                    .child(
                        div()
                            .rounded_full()
                            .size(px(16.))
                            .bg(rgb(color))
                            .border_1()
                            .border_color(t.line),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(format!("#{color:06X}"))).into())
                    .on_click(
                        cx.listener(move |v, _, w, cx| v.header_action(Op::Color(color), w, cx)),
                    ),
            );
        }
        let mut margins = row().gap_1();
        for (i, label) in [tr("上"), tr("下"), tr("左"), tr("右")]
            .into_iter()
            .enumerate()
        {
            margins = margins
                .child(muted(label))
                .child(self.header_field(11 + i, "0", cx))
        }
        body = body
            .child(palette)
            .child(
                row()
                    .gap_1()
                    .child(muted(tr("不透明度")))
                    .child(div().w(px(62.)).child(self.header_field(10, "100", cx)))
                    .child("%"),
            )
            .child(muted(tr("页边距 (mm)")))
            .child(margins);
        if session(cx, d.book).snapshot.header_footer.rule().is_some() {
            body = body.child(
                row().justify_center().child(
                    chip(tr("移除本应用添加的页眉和页脚"), Op::Clear, false, cx)
                        .text_color(rgb(0xd65548)),
                ),
            );
        }
        let count = view.header_preview.as_ref().map_or(0, |r| r.count(n));
        let nav = row()
            .gap_1()
            .flex_none()
            .px_3()
            .py_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(ui_size(15.))
                    .child(tr("页眉和页脚")),
            )
            .child(div().flex_1())
            .child(
                chip("‹", Op::Step(false), false, cx)
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("上一受影响页").into())).into()),
            )
            .child(trf!("第 {} 页", active + 1))
            .child(
                chip("›", Op::Step(true), false, cx)
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("下一受影响页").into())).into()),
            );
        let footer = row()
            .gap_2()
            .px_3()
            .py_2()
            .flex_none()
            .child(
                div()
                    .flex_1()
                    .text_color(if d.error.is_some() { t.muted } else { t.accent })
                    .child(d.error.clone().unwrap_or_else(|| trf!("影响 {} 页", count))),
            )
            .child(chip(tr("取消"), Op::Cancel, false, cx))
            .child(
                chip(tr("应用"), Op::Apply, true, cx)
                    .px_3()
                    .bg(t.accent)
                    .text_color(rgb(0xffffff)),
            );
        panel(t)
            .absolute()
            .top(px(self.header(cx) + 5.))
            .left(px(left))
            .w(px(width))
            .max_h(px(height))
            .text_size(ui_size(12.))
            .child(nav)
            .child(divider())
            .child(body)
            .child(divider())
            .child(footer)
    }
}

#[cfg(all(test, windows))]
mod tests;
