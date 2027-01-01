//! 标签内的短历史只存页内偏移或虚拟列表锚点，不持有文档、纹理或布局。
//! 普通滚轮、翻页、联动和历史回放都不产生新记录。
use super::*;
#[derive(Default)]
pub struct Trail {
    back: Vec<Anchor>,
    ahead: Vec<Anchor>,
}
#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    Paper(usize, f64, f64, f64),
    Flow(usize, Pixels, f32),
}
impl Trail {
    fn push(&mut self, anchor: Anchor) {
        if self.back.last() != Some(&anchor) {
            if self.back.len() == 24 {
                self.back.remove(0);
            }
            self.back.push(anchor);
        }
        self.ahead.clear();
    }
    fn step(&mut self, current: Anchor, next: bool) -> Option<Anchor> {
        let (from, to) = if next {
            (&mut self.ahead, &mut self.back)
        } else {
            (&mut self.back, &mut self.ahead)
        };
        while let Some(a) = from.pop() {
            if a != current {
                to.push(current);
                return Some(a);
            }
        }
        None
    }
}
impl DocumentSession {
    fn anchor_before_jump(&self) -> Anchor {
        if self.source.active {
            let f = &self.source.flow;
            let p = f.list.logical_scroll_top();
            return Anchor::Flow(p.item_ix, p.offset_in_item, f.x);
        }
        let v = self.displayed();
        let i = self.current_at(&v);
        let p = self.layout.page_rect(i, v.zoom());
        Anchor::Paper(i, v.scroll_x - p.x, v.scroll_y - p.y, v.zoom())
    }
    pub fn remember_jump(&mut self) {
        self.jumps.push(self.anchor_before_jump())
    }
    fn revisit(&mut self, next: bool) -> bool {
        let Some(a) = self.jumps.step(self.anchor_before_jump(), next) else {
            return false;
        };
        self.freeze();
        let page = match a {
            Anchor::Flow(i, ..) | Anchor::Paper(i, ..) => i.min(self.meta.pages.len() - 1),
        };
        self.jump(page);
        if self.source.active {
            self.source.target = None;
            self.source.destination = Some(page);
            let f = &mut self.source.flow;
            f.move_to(0, false);
            f.reveal = false;
            let offset = if let Anchor::Flow(_, dy, x) = a {
                f.x = x;
                dy
            } else {
                px(0.)
            };
            f.list.scroll_to(gpui::ListOffset {
                item_ix: page,
                offset_in_item: offset,
            });
        } else if let Anchor::Paper(_, dx, dy, z) = a {
            self.view.zoom_at(&self.layout, (0., 0.), z);
            let p = self.layout.page_rect(page, z);
            self.view.scroll_x = p.x + dx;
            self.view.scroll_y = p.y + dy;
            self.constrain();
        }
        self.advance();
        true
    }
}
impl TextSession {
    fn anchor_before_jump(&self) -> Anchor {
        let p = self.flow.list.logical_scroll_top();
        Anchor::Flow(
            self.book_byte(&self.file.borrow()),
            p.offset_in_item,
            self.flow.x,
        )
    }
    pub fn remember_jump(&mut self) {
        self.jumps.push(self.anchor_before_jump())
    }
    fn revisit(&mut self, next: bool) -> bool {
        let Some(Anchor::Flow(byte, offset, x)) = self.jumps.step(self.anchor_before_jump(), next)
        else {
            return false;
        };
        let file = self.file.borrow();
        let pos = file.display(self.mode).text().floor_char_boundary(byte);
        drop(file);
        self.end_cell();
        self.flow.move_to(pos, false);
        self.sync_structure(false);
        let file = self.file.borrow();
        let item_ix = self.item(&file, pos);
        if self.flow.list.item_count() != self.count(&file) {
            self.flow.list.reset(self.count(&file));
        }
        if file.native_ebook() {
            self.flow.book_line = Some((
                gpui::ListOffset {
                    item_ix,
                    offset_in_item: offset,
                },
                pos,
            ));
        }
        self.flow.reveal = false;
        self.flow.jump = None;
        self.flow.x = x;
        self.flow.list.scroll_to(gpui::ListOffset {
            item_ix,
            offset_in_item: offset,
        });
        true
    }
}
impl WorkspaceWindow {
    pub fn jump_key(&self, k: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let m = k.modifiers;
        if !m.alt
            || m.control
            || m.shift
            || m.platform
            || !matches!(k.key.as_str(), "left" | "right")
            || self.modal != Modal::None
            || self.typing()
            || self.editing_pdf(cx).is_some()
        {
            return false;
        }
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let next = k.key == "right";
        let moved = match &mut tab_mut(cx, id).content {
            TabContent::Pdf(s) => s.revisit(next),
            TabContent::Text(s) if !s.editable() && s.flow.marked.is_none() => s.revisit(next),
            _ => return false,
        };
        if moved {
            state(cx).remember(id);
            cx.notify();
        }
        true
    }
}

#[test]
fn history_for_every_paper_kind() {
    for kind in [
        DocumentKind::Pdf,
        DocumentKind::Epub,
        DocumentKind::Comic,
        DocumentKind::Presentation,
    ] {
        let mut s = test_session();
        Arc::get_mut(&mut s.meta).unwrap().kind = kind;
        s.zoom(1.25);
        let initial = s.current();
        s.remember_jump();
        s.jump(18);
        s.zoom(1.75);
        let current = s.current();
        assert!(s.revisit(false));
        assert_eq!(s.current(), initial);
        assert_eq!(s.zoom_state.factor, Some(1.75));
        assert!(s.revisit(true));
        assert_eq!(s.current(), current);
        assert_eq!(s.zoom_state.factor, Some(1.75));
    }
}
