//! 首次打开并行启动两个任务：开篇只需读少量原始记录，正式副本继续排版。
//! 试读不是 TextFile，也不是 PDF 伪页；不会污染书签、标注、插件或保存目标。
use super::{comic, excerpt, is_comic};
use crate::*;
use gpui::{ListAlignment, ListState, SharedString};

pub type Ticket = (usize, usize);

/// 同一窗口可能同时接收两批拖入请求。用批号和原批次下标做标记，而不是路径：
/// 同一本书被再次打开时，前一个迟到的试读或正式副本不能抢走焦点。
#[derive(Default)]
pub struct Opening {
    batch: usize,
    // 任务可能还没有全本标签。由窗口拥有订阅，而非由等待结果的异步任务拥有。
    jobs: HashMap<Ticket, (Option<TabId>, super::scheduler::Subscription)>,
    pending: Option<Ticket>,
    preview: Option<Preview>,
}

struct Preview {
    title: String,
    ready: Option<TabId>,
    content: Content,
}

enum Content {
    Text(ListState, Arc<Vec<SharedString>>),
    Comic(Image),
}

enum Raw {
    Text(Vec<String>),
    Comic(image::RgbaImage),
}

impl Raw {
    fn load(path: &Path, dir: &Path) -> Option<Self> {
        let path = std::path::absolute(path).ok()?;
        if super::cached(&path, &dir.join("books")).ok()?.is_some() {
            return None;
        }
        if is_comic(&path) {
            comic::cover(&path).ok().map(Self::Comic)
        } else {
            excerpt::read(&path).ok().map(Self::Text)
        }
    }

    fn content(self) -> Content {
        match self {
            Raw::Text(lines) => Content::Text(
                ListState::new(lines.len(), ListAlignment::Top, px(100.)),
                Arc::new(lines.into_iter().map(Into::into).collect()),
            ),
            Raw::Comic(image) => {
                Content::Comic(Arc::new(RenderImage::new([image::Frame::new(image)])))
            }
        }
    }
}

impl Opening {
    pub(crate) fn subscribe(
        &mut self,
        ticket: Ticket,
        slot: Option<TabId>,
    ) -> super::scheduler::Request {
        let job = super::scheduler::Subscription::default();
        let handle = job.handle();
        self.jobs.insert(ticket, (slot, job));
        handle
    }
    pub(crate) fn complete(&mut self, ticket: Ticket) -> bool {
        self.jobs.remove(&ticket).is_some()
    }
    pub(crate) fn cancel_slot(&mut self, id: TabId) {
        self.jobs.retain(|_, (slot, _)| *slot != Some(id));
    }
    pub(crate) fn cancel_all(&mut self) {
        self.jobs.clear();
    }
    fn withdraw(&mut self, w: &mut Window, cx: &mut App) {
        if let Some(ticket) = self.pending {
            self.jobs.remove(&ticket);
        }
        self.dismiss(w, cx);
    }

    pub fn new_batch(&mut self, w: &mut Window, cx: &mut App) -> usize {
        self.dismiss(w, cx);
        self.batch += 1;
        self.batch
    }

    pub fn visible(&self) -> bool {
        self.preview.is_some()
    }

    pub fn dismiss(&mut self, w: &mut Window, cx: &mut App) {
        // 离开当前试读也放弃同批后续书籍自动占据前台的资格。
        if self.pending.take().is_some() {
            self.batch += 1;
        }
        if let Some(Preview {
            content: Content::Comic(image),
            ..
        }) = self.preview.take()
        {
            cx.drop_image(image, Some(w));
        }
    }

    pub fn activate(&mut self, id: TabId, w: &mut Window, cx: &mut App) {
        if !self.preview.as_ref().is_some_and(|p| p.ready == Some(id)) {
            self.dismiss(w, cx);
        }
    }

    /// 返回值决定正式标签是否还能自动激活。读者已滚动时，只把标题旁的状态
    /// 换成“进入全本”；段落位置保持不动，绝不用不可靠的字符比例猜 PDF 页码。
    pub fn finish(
        &mut self,
        ticket: Ticket,
        opened: Option<TabId>,
        w: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        if let Some(id) = opened
            && let Some(p) = &mut self.preview
            && let Content::Text(list, _) = &p.content
            && {
                let top = list.logical_scroll_top();
                top.item_ix != 0 || top.offset_in_item > px(0.)
            }
        {
            p.ready = Some(id);
        } else {
            self.dismiss(w, cx);
        }
        true
    }
}

impl WorkspaceWindow {
    pub fn peek_book(
        &mut self,
        ticket: Ticket,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ticket.0 != self.opening.batch || self.opening.visible() {
            return;
        }
        self.opening.pending = Some(ticket);
        let variant = PaperKey::resolve(&app(cx).config, prefs(cx));
        let Some(dir) = app(cx).data_dir.clone() else {
            return;
        };
        cx.spawn_in(w, async move |this, cx| {
            // 小型 JPEG 画册直接完成整本往往比单独解码缩略图还快。给它一小段
            // 时间，避免重复解码；大型画册和复杂格式仍可并行展示首图。
            if is_comic(&path) {
                cx.background_executor()
                    .timer(Duration::from_millis(35))
                    .await;
                if this
                    .update(cx, |this, _| this.opening.pending == Some(ticket))
                    .ok()
                    != Some(true)
                {
                    return;
                }
            }
            let title = filename(&path);
            let raw = cx
                .background_spawn(async move {
                    let mut raw = Raw::load(&path, &dir)?;
                    if let Raw::Comic(img) = &mut raw {
                        variant.bgra(img.as_mut());
                    }
                    Some(raw)
                })
                .await;
            if let Some(raw) = raw {
                let _ = this.update_in(cx, |this, _, cx| {
                    if this.opening.pending == Some(ticket)
                        && this.modal == Modal::None
                        && this.closing.is_none()
                        && this.drag.is_none()
                    {
                        this.opening.preview = Some(Preview {
                            title,
                            ready: None,
                            content: raw.content(),
                        });
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn finish_book_preview(
        &mut self,
        ticket: Ticket,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.opening.pending == Some(ticket)
            && (self.modal != Modal::None || self.closing.is_some() || self.drag.is_some())
        {
            // 调整设置、确认保存、拖标签期间不强行关闭用户正在操作的界面。
            self.opening.dismiss(w, cx);
            return false;
        }
        self.opening.finish(ticket, Some(id), w, cx)
    }

    pub fn preview_key(
        &mut self,
        key: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.modal == Modal::None
            && self.opening.pending.is_some()
            && (key.key == "escape" || (key.modifiers.control && key.key == "w"))
        {
            self.opening.withdraw(w, cx);
            cx.notify();
            return true;
        }
        let Some(preview) = &self.opening.preview else {
            return false;
        };
        if self.modal != Modal::None {
            return false;
        }
        let name = key.key.as_str();
        if key.modifiers.control && matches!(name, "o" | "q" | "tab" | "t") {
            self.opening.dismiss(w, cx);
            return false;
        }
        if name == "escape"
            || (name == "enter" && preview.ready.is_some())
            || (key.modifiers.control && name == "w")
        {
            self.opening.dismiss(w, cx);
        } else if let Content::Text(list, _) = &preview.content {
            let page = (w.viewport_size().height - px(140.)).max(px(60.));
            match name {
                "pagedown" | "space" => list.scroll_by(page),
                "pageup" => list.scroll_by(-page),
                "down" => list.scroll_by(px(34.)),
                "up" => list.scroll_by(px(-34.)),
                "home" => list.scroll_to(Default::default()),
                "end" => list.scroll_to_end(),
                _ => {}
            }
        }
        cx.notify();
        true
    }

    pub fn book_preview(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.opening.preview.as_ref()?;
        let t = theme(cx);
        let ready = p.ready.is_some();
        let header = row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(t.line)
            .bg(t.surface)
            .child(icon("book", 17.).text_color(t.accent))
            .child(div().flex_1().min_w_0().truncate().child(p.title.clone()))
            .child(div().text_color(t.muted).child(if ready {
                tr("全本已排好")
            } else {
                tr("开篇试读 · 正在排版")
            }))
            .child(
                row()
                    .id("ebook-background")
                    .cursor_pointer()
                    .rounded_md()
                    .px_3()
                    .py_1()
                    .text_color(t.accent)
                    .bg(t.soft)
                    .hover(|b| b.bg(t.accent).text_color(t.on_accent()))
                    .active(move |s| s.bg(mix(t.accent, t.ink, 0.23)).text_color(t.on_accent()))
                    .child(if ready {
                        tr("进入全本  ↵")
                    } else {
                        tr("转入后台")
                    })
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.opening.dismiss(w, cx);
                        cx.notify();
                    })),
            );
        let t = reading_theme(cx);
        let body = col()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.surface)
            .child(header);
        Some(match &p.content {
            Content::Comic(img) => body.child(
                div().flex_1().min_h_0().p_4().child(
                    gpui::img(img.clone())
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain),
                ),
            ),
            Content::Text(list, lines) => {
                let lines = lines.clone();
                let font = text_view::family(&prefs(cx).fonts.reading_font, "Microsoft YaHei");
                let em = prefs(cx).content_font_size;
                body.items_center().child(
                    col()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .max_w(px(820.))
                        .text_color(t.ink)
                        .bg(t.surface)
                        .child(
                            gpui::list(list.clone(), move |i, _, _| {
                                let lead = i == 0 && lines[i].chars().count() <= 40;
                                div()
                                    .w_full()
                                    .px(px(46.))
                                    .pb(px(13.))
                                    .font_family(font.clone())
                                    .text_size(px(em))
                                    .line_height(px(em * 1.9))
                                    .when(i == 0, |d| d.pt(px(36.)))
                                    .when(lead, |d| {
                                        d.text_size(px(em * 1.35))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .pb(px(24.))
                                    })
                                    .child(lines[i].clone())
                                    .into_any_element()
                            })
                            .size_full(),
                        ),
                )
            }
        })
    }
}
