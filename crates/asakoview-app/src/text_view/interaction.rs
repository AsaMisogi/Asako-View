//! 只有源字节和文件修订能跨帧。热区、折叠偏好和回跳栈全在当前分栏，
//! 从不写入共享 MarkdownDoc 或撤销栈。
use super::*;
use std::cell::RefCell;

#[derive(Default, Clone, Copy)]
pub(super) struct Local {
    pub open: Option<bool>,
    pub toggled: Option<Instant>,
    pub wrap: bool,
    pub source: bool,
    pub diagram: media::Diagram,
    pub image_width: Option<f32>,
    pub x: f32,
    pub y: f32,
}
#[derive(Clone)]
pub(super) enum Follow {
    Canvas(Point<Pixels>),
    Note(usize),
    Link(String),
    Enlarge(media::Asset),
}
pub(super) struct Region {
    pub bounds: Bounds<Pixels>,
    pub raw: Range<usize>,
    pub action: Option<Follow>,
    pub limit: (f32, f32),
}
#[derive(Default)]
pub struct Reading {
    /// 编辑资格归 inline，语法透视单独按分栏保存；重排、撤销都不应切换它。
    pub show_syntax: bool,
    pub(super) local: HashMap<usize, Local>,
    pub(super) regions: Rc<RefCell<Vec<Region>>>,
    pub(super) viewer: Option<media::Viewer>,
    pub(super) menu: Option<formatting::Menu>,
    pub(super) code_layouts: RefCell<HashMap<usize, code::Layout>>,
    pressed: Option<(u64, Follow)>,
    pub(super) focused: Option<usize>,
    returns: HashMap<usize, usize>,
    pub(super) flash: Option<(usize, Instant)>,
    pub(super) target: Option<usize>,
}
impl Reading {
    pub fn viewing(&self) -> bool {
        self.viewer.is_some()
    }
    pub fn changed(&mut self, r: Range<usize>, len: usize) {
        // 只迁移整个在编辑范围外的键。修订变化使旧命中、未提交工具和光栅查看器失效。
        let local = std::mem::take(&mut self.local)
            .into_iter()
            .filter_map(|(n, v)| {
                if n < r.start {
                    Some((n, v))
                } else if n >= r.end {
                    Some((n - r.len() + len, v))
                } else {
                    None
                }
            })
            .collect();
        *self = Self {
            local,
            show_syntax: self.show_syntax,
            ..Default::default()
        };
    }
    pub fn reset_transient(&mut self) {
        self.menu = None;
        self.viewer = None;
        self.pressed = None;
        self.focused = None;
        self.target = None;
        self.regions.borrow_mut().clear();
    }
    fn open_to(&mut self, b: &Block, n: usize) {
        if n < b.source_range.start || n > b.source_range.end {
            return;
        }
        let blocks = match &b.kind {
            BlockKind::BlockQuote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                self.local.entry(b.source_range.start).or_default().open = Some(true);
                blocks
            }
            BlockKind::Footnote { blocks, .. } | BlockKind::HtmlGroup { blocks } => blocks,
            BlockKind::List { items, .. } => {
                for item in items {
                    for child in &item.blocks {
                        self.open_to(child, n);
                    }
                }
                return;
            }
            _ => return,
        };
        for child in blocks {
            self.open_to(child, n);
        }
    }
    pub(super) fn back(&self, def: usize) -> usize {
        self.returns.get(&def).copied().unwrap_or(0)
    }
    pub(super) fn local(&self, n: usize) -> Local {
        self.local.get(&n).copied().unwrap_or_default()
    }
    /// 图内优先于全局字号；使用未裁剪的画布中心，半屏可见时缩放也不漂移。
    pub fn zoom_diagram(&mut self, p: Point<Pixels>, control: bool, power: f32) -> bool {
        let regions = self.regions.borrow();
        let hit = regions.iter().rev().find_map(|r| {
            if let Some(Follow::Canvas(center)) = &r.action
                && r.bounds.contains(&p)
                && (control || self.focused == Some(r.raw.start))
            {
                Some((r.raw.start, *center))
            } else {
                None
            }
        });
        let Some((at, center)) = hit else {
            return false;
        };
        self.local
            .entry(at)
            .or_default()
            .diagram
            .scale(power.clamp(-0.6, 0.6).exp(), p - center);
        true
    }
    pub fn wheel(&mut self, p: Point<Pixels>, delta: Point<Pixels>, shift: bool) -> bool {
        let regions = self.regions.borrow();
        let Some(hit) = regions
            .iter()
            .rev()
            .find(|r| r.action.is_none() && r.bounds.contains(&p))
        else {
            return false;
        };
        let at = hit.raw.start;
        let (x, y) = hit.limit;
        let dx = if shift && delta.x == px(0.) {
            delta.y
        } else {
            delta.x
        };
        let item = self.local.entry(at).or_default();
        if x > 0. && dx != px(0.) {
            item.x = (item.x - f32::from(dx)).clamp(0., x);
            return true;
        }
        if !shift && y > 0. && self.focused == Some(at) {
            let next = (item.y - f32::from(delta.y)).clamp(0., y);
            if next != item.y {
                item.y = next;
                return true;
            }
        }
        false
    }
}
impl TextSession {
    pub fn jump_markdown(&mut self, n: usize) {
        self.finish_inline();
        self.locate(n);
        let f = self.file.borrow();
        let i = self.item(&f, n);
        if self.mode == ViewMode::Reading
            && let Some(b) = f.preview.md.as_ref().and_then(|m| m.blocks.get(i))
        {
            self.reading.open_to(b, n);
            self.reading.target = Some(n);
            self.reading.flash = Some((n, Instant::now()));
            self.flow.list.remeasure_items(i..i + 1);
        }
        self.flow.jump = Some((i, anim::Tween::at(18.)));
    }
    pub(super) fn note(&mut self, n: usize) {
        let target = {
            let f = self.file.borrow();
            let Some(md) = self.markdown(&f) else { return };
            md.notes.entries.iter().find_map(|note| {
                let index = note.references.iter().position(|p| p.raw.start == n)?;
                Some((note.definition.raw.start, index))
            })
        };
        if let Some((dest, index)) = target {
            self.reading.returns.insert(dest, index);
            self.jump_markdown(dest);
        }
    }
    pub fn press_markdown(
        &mut self,
        e: &gpui::MouseDownEvent,
        link: Option<String>,
    ) -> Option<usize> {
        self.reading.pressed = None;
        self.reading.menu = None;
        let regions = self.reading.regions.borrow();
        let mut under = regions
            .iter()
            .rev()
            .filter(|r| r.bounds.contains(&e.position));
        self.reading.focused = under.clone().find(|r| r.limit.1 > 0.).map(|r| r.raw.start);
        let hit = under.find(|r| r.action.is_some());
        if e.click_count == 1
            && !e.modifiers.shift
            && self.flow.marked.is_none()
            && (!self.editable() || e.modifiers.control)
        {
            self.reading.pressed = hit
                .and_then(|h| h.action.clone())
                .or_else(|| link.map(Follow::Link))
                .map(|action| (self.file.borrow().buf.revision(), action));
        }
        hit.map(|h| {
            if e.position.x > h.bounds.center().x {
                h.raw.end
            } else {
                h.raw.start
            }
        })
    }
    pub fn media_at(&self, p: Point<Pixels>) -> Option<usize> {
        self.reading
            .regions
            .borrow()
            .iter()
            .find(|r| r.action.is_some() && r.bounds.contains(&p))
            .map(|r| {
                if p.x > r.bounds.center().x {
                    r.raw.end
                } else {
                    r.raw.start
                }
            })
    }
}
impl WorkspaceWindow {
    pub fn release_markdown(
        &mut self,
        id: TabId,
        from: Point<Pixels>,
        to: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return false;
        };
        let Some((rev, action)) = s.reading.pressed.take() else {
            // 预览态单击只聚焦内滚，双击、选字后输入或展开后点击仍走原位编辑。
            return s.reading.focused.is_some() && !s.editable();
        };
        if (from.x - to.x).abs() + (from.y - to.y).abs() >= px(4.)
            || rev != s.file.borrow().buf.revision()
            || s.flow.marked.is_some()
        {
            return false;
        }
        match action {
            Follow::Canvas(_) => return true,
            Follow::Note(n) => s.note(n),
            Follow::Enlarge(asset) => s.reading.viewer = Some(media::Viewer::new(asset)),
            Follow::Link(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    cx.open_url(&url);
                } else if let Some(frag) = url.strip_prefix('#') {
                    let slug = percent_encoding::percent_decode_str(frag).decode_utf8_lossy();
                    let n = {
                        let f = s.file.borrow();
                        s.markdown(&f)
                            .and_then(|m| {
                                m.anchors
                                    .get(slug.as_ref())
                                    .or_else(|| m.anchors.get(&slug.to_lowercase()))
                            })
                            .map(|t| t.raw.start)
                    };
                    if let Some(n) = n {
                        s.jump_markdown(n);
                    }
                } else {
                    let path = s
                        .file
                        .borrow()
                        .path
                        .as_deref()
                        .and_then(|doc| mm::relative(doc, &url));
                    if let Some(path) = path.filter(|p| {
                        p.extension().is_some_and(|ext| {
                            ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
                        })
                    }) {
                        cx.spawn_in(w, async move |this, cx| {
                            let path = cx
                                .background_spawn(async move { mm::checked(&path).map(|_| path) })
                                .await;
                            let _ = this.update_in(cx, |v, w, cx| match path {
                                Ok(path) => v.open_files(vec![path], false, w, cx),
                                Err(error) => v.notify(error.to_string(), cx),
                            });
                        })
                        .detach();
                    }
                }
            }
        }
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
        true
    }
}
impl Painter<'_> {
    pub(super) fn reading(&self) -> &Reading {
        &self.session.unwrap().reading
    }
    pub(super) fn file(&self) -> std::cell::Ref<'_, TextFile> {
        self.session.unwrap().file.borrow()
    }
    pub(super) fn search(&self, r: &Range<usize>) -> bool {
        self.flow
            .hits
            .get(self.flow.index)
            .is_some_and(|m| m.range.start < r.end && m.range.end > r.start)
    }
    pub(super) fn active(&self, r: &Range<usize>) -> bool {
        self.live && (r.start..=r.end).contains(&self.flow.head)
    }
    pub(super) fn lit(&self, at: usize) -> bool {
        self.reading()
            .flash
            .is_some_and(|(n, t)| n == at && t.elapsed() < Duration::from_millis(950))
    }
    /// 按本帧实际位置注册热区，不能用虚拟行号或估计高度推算坐标。
    pub(super) fn region(
        &self,
        d: Div,
        raw: Range<usize>,
        action: Option<Follow>,
        limit: (f32, f32),
    ) -> Div {
        let regions = self.reading().regions.clone();
        let id = self.fmt.id;
        let caret = self.show_caret
            && !self.live
            && (self.flow.head == raw.start || self.flow.head == raw.end)
            && matches!(&action,Some(Follow::Enlarge(a)) if !matches!(a.key.source.content,mm::Content::Diagram(_)));
        let right = self.flow.head == raw.end;
        let ink = self.fmt.t.accent;
        d.relative().child(
            gpui::canvas(
                |_, _, _| (),
                move |b, _, w, cx| {
                    let clip = w.content_mask().bounds;
                    let rect = b.intersect(&clip);
                    if rect.size.width > px(0.) && rect.size.height > px(0.) {
                        // 图片与公式是原子对象，不能把插入点放到 URL 或 LaTeX 内部。
                        if caret {
                            let x = if right { b.right() - px(1.5) } else { b.left() };
                            w.paint_quad(gpui::fill(
                                Bounds::new(point(x, b.top()), size(px(1.5), b.size.height)),
                                ink,
                            ));
                        }
                        regions.borrow_mut().push(Region {
                            bounds: rect,
                            raw: raw.clone(),
                            action: match action {
                                Some(Follow::Canvas(_)) => Some(Follow::Canvas(b.center())),
                                other => other,
                            },
                            limit,
                        });
                    }
                    // 记录实际纵坐标以修正引用/列表内的深层目标；仅在动画结束后校正一次。
                    if let Some(s) = tab_mut(cx, id).text_mut()
                        && s.flow.jump.is_none()
                        && s.reading.target == Some(raw.start)
                    {
                        s.reading.target = None;
                        let viewport = s.flow.list.viewport_bounds();
                        if b.top() < viewport.top() || b.top() > viewport.bottom() - px(48.) {
                            s.flow.list.scroll_by(b.top() - viewport.top() - px(56.));
                            w.refresh();
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
    pub(super) fn button(
        &self,
        key: &'static str,
        at: usize,
        label: impl Into<String>,
        handler: impl Fn(&mut TextSession) + 'static,
    ) -> gpui::Stateful<Div> {
        let id = self.fmt.id;
        let t = self.fmt.t;
        let view = self.fmt.view.clone();
        row()
            .id((key, at))
            .cursor_pointer()
            .flex_none()
            .justify_center()
            .px(px(7.))
            .h(px(26.))
            .rounded(px(6.))
            .text_color(t.muted)
            .text_size(ui_size(12.))
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .child(label.into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |_, cx| {
                    if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                        && s.flow.marked.is_none()
                    {
                        handler(s);
                        cx.notify();
                    }
                });
            })
    }
    pub(super) fn scroll_box(&self, b: &Block, width: f32, total: f32, child: Div) -> Div {
        let limit = (total - width).max(0.);
        let offset = self.reading().local(b.source_range.start).x.min(limit);
        let d = div()
            .w(px(width))
            .overflow_hidden()
            .child(child.flex_none().w(px(total)).ml(px(-offset)));
        self.region(d, b.source_range.clone(), None, (limit, 0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn note_in_details_and_exact_return() {
        let text = "---\ntitle: 展示\n---\n\n# 中文\n\n甲[^a]乙[^A]丙【^1】[^missing]\n\n<details><summary>展开</summary>正文</details>尾文\n\n[^a]: 第一段\n\n    第二段\n";
        let mut file = TextFile::draft("fixture.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(text);
        file.preview = Preview::build(text, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f.clone(), &AppConfig::default(), false);
        let file = f.borrow();
        let md = file.preview.md.as_ref().unwrap();
        assert_eq!(file.preview.outline.len(), 1);
        let n = md.notes.get("a").unwrap();
        assert_eq!(n.references.len(), 2);
        let second = n.references[1].raw.start;
        s.note(second);
        assert_eq!(s.flow.head, n.definition.raw.start);
        let back = s.reading.back(n.definition.raw.start);
        assert_eq!(back, 1);
        s.jump_markdown(n.references[back].raw.start);
        assert_eq!(s.flow.head, second);
        s.jump_markdown(text.find("正文").unwrap());
        assert_eq!(
            s.reading.local(text.find("<details>").unwrap()).open,
            Some(true)
        );
        assert!(!file.buf.is_dirty());
    }
    #[test]
    fn showcase_editing_never_implies_reveal() {
        let raw = include_str!("../../../../docs/MARKDOWN_SHOWCASE.md").replace("\r\n", "\n");
        let mut file = TextFile::draft("showcase.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(&raw);
        file.preview = Preview::build(&raw, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f.clone(), &AppConfig::default(), false);
        assert!(!s.reading.show_syntax);
        for needle in [
            "全面渲染测试文档",
            "建议这样测试",
            "修复同块正文",
            "单元格内联公式与符号",
            "flowchart LR",
            "折叠状态下",
        ] {
            let pos = raw
                .find(needle)
                .unwrap_or_else(|| panic!("示例中缺少：{needle}"));
            s.flow.move_to(pos, false);
            s.bind_inline(&f.borrow());
            let i = s.inline.as_ref().unwrap().index;
            assert!(s.editable() && !s.syntax_at(i));
            s.reading.show_syntax = true;
            s.reading.changed(pos..pos, 3);
            assert!(s.syntax_at(i) && !s.syntax_at(i + 1));
            s.flow.anchor = pos + needle.len();
            assert!(!s.syntax_at(i));
            s.reading.show_syntax = false;
        }
        assert!(!f.borrow().is_dirty());
    }
    #[test]
    fn task_edits_only_marker_and_remains_undoable() {
        let text = "- [ ] **甲**\n- [x] 乙";
        let mut buf = asakoview_text::TextBuffer::new(text);
        let mut doc = md::MarkdownDoc::for_editor(text);
        let task = |doc: &md::MarkdownDoc| {
            let BlockKind::List { items, .. } = &doc.blocks[0].kind else {
                panic!()
            };
            items[0].task.clone().unwrap()
        };
        let first = task(&doc);
        assert!(first.toggle(&mut buf));
        assert!(!first.toggle(&mut buf));
        let at = first.source_range.start + 1;
        doc.edit_blocks(buf.text(), at..at + 1, 1);
        assert!(task(&doc).checked);
        assert_eq!(buf.text(), "- [x] **甲**\n- [x] 乙");
        buf.undo();
        assert_eq!(buf.text(), text);
    }
    #[test]
    fn diagram_zoom_is_local_and_anchored() {
        let mut state = Reading::default();
        let p = point(px(40.), px(45.));
        let center = point(px(50.), px(100.));
        state.regions.borrow_mut().push(Region {
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))),
            raw: 5..25,
            action: Some(Follow::Canvas(center)),
            limit: (0., 0.),
        });
        assert!(!state.zoom_diagram(p, false, 0.2));
        assert!(state.zoom_diagram(p, true, 0.2));
        let d = state.local(5).diagram;
        assert_eq!(d.pan, (p - center) - (p - center) * d.zoom);
        assert_eq!(state.local(26).diagram.zoom, 1.);
        state.focused = Some(5);
        for _ in 0..10 {
            assert!(state.zoom_diagram(p, false, 0.6));
        }
        assert_eq!(state.local(5).diagram.zoom, 4.);
        for _ in 0..10 {
            state.zoom_diagram(p, false, -0.6);
        }
        assert_eq!(state.local(5).diagram.zoom, 0.4);
        state.local.get_mut(&5).unwrap().diagram.reset();
        let d = state.local(5).diagram;
        assert_eq!(d.zoom, 1.);
        assert_eq!(d.pan, Point::default());
        assert!(!state.local(5).source);
    }
    #[test]
    fn focused_wheel_and_edges() {
        let mut state = Reading::default();
        let p = point(px(8.), px(8.));
        state.regions.borrow_mut().push(Region {
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))),
            raw: 5..25,
            action: None,
            limit: (50., 60.),
        });
        let down = point(px(0.), px(-60.));
        assert!(!state.wheel(p, down, false));
        assert!(state.wheel(p, down, true));
        assert_eq!(state.local(5).x, 50.);
        state.focused = Some(5);
        assert!(state.wheel(p, down, false));
        assert!(!state.wheel(p, down, false));
    }
}
