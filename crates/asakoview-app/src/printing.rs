//! 只在用户要求打印时冻结当前栏的内容。阅读器不持有打印设备，不枚举打印机，
//! 也不导出临时 PDF 或调用文件关联程序。取消、输出失败都不改变阅读会话和保存点。
use super::*;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod text;

impl WorkspaceWindow {
    pub(crate) fn can_print(&self, cx: &App) -> bool {
        let Some(id) = self.nav.reading() else {
            return false;
        };
        match &tab(cx, id).content {
            TabContent::Pdf(s) => {
                app(cx).engine.is_some() && !app(cx).notes.reopen.contains(&s.meta.id)
            }
            TabContent::Picture(p) => {
                !p.online() && !p.editor.active() && !p.path.as_os_str().is_empty() && !p.failed()
            }
            TabContent::Text(s) => {
                let f = s.file.borrow();
                // 大文件试读分段不等于全文，避免用户把片段当成完整文档。
                f.block.is_none() && !f.buf.text().is_empty()
            }
            TabContent::Home | TabContent::Extension(_) => false,
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn print_document(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.notify(tr("当前文档不支持打印。"), cx);
    }

    #[cfg(windows)]
    pub(crate) fn print_document(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).isolated() {
            return;
        }
        let Some(owner) = frame::hwnd(w) else { return };
        let Some(id) = self.nav.reading().filter(|_| self.can_print(cx)) else {
            return self.notify(tr("当前文档不支持打印。"), cx);
        };
        let entry = tab(cx, id);
        if entry
            .text()
            .is_some_and(|s| s.mode == ViewMode::Reading && s.page.enabled(s.file.borrow().rich))
        {
            return self.print_html(id, w, cx);
        }
        if entry.pdf().is_some() && entry.dirty(&app(cx).notes) {
            return self.notify(tr("请先保存 PDF 修改和批注，再打印。"), cx);
        }
        let Some(ticket) = Ticket::claim() else {
            return self.notify(tr("已有打印任务正在处理。"), cx);
        };
        let source = match &entry.content {
            TabContent::Pdf(s) => Source::Pages {
                engine: app(cx).engine.clone().expect("can_print 检查过后端"),
                id: s.meta.id,
                current: if s.source.active {
                    s.source.current()
                } else {
                    s.current()
                },
            },
            TabContent::Picture(p) => {
                // 双页右键可能命中第二张；连续翻页期间也只能打印屏幕上已出现的帧。
                let Some((path, stamp)) = p.print_source() else {
                    return self.notify(tr("当前文档不支持打印。"), cx);
                };
                Source::Picture(path, stamp)
            }
            TabContent::Text(s) => {
                let f = s.file.borrow();
                let body = f.buf.text().to_owned();
                match (s.mode, f.rich) {
                    (ViewMode::Reading, RichViewKind::Svg) => Source::Svg(body),
                    (ViewMode::Reading, RichViewKind::Markdown) => Source::Markdown(body),
                    _ => Source::Text(body),
                }
            }
            TabContent::Home | TabContent::Extension(_) => return,
        };
        let title = match &source {
            Source::Picture(path, _) => filename(path),
            _ => entry.title(),
        };
        let owner = owner as usize;
        let (tx, rx) = async_channel::bounded(1);
        // PrintDlgEx 会启动嵌套消息循环，驱动还可能等待网络或弹出保存框。
        // 临时 STA 线程负责整次任务，不在 GPUI 的事件处理栈中重入窗口。
        let worker = std::thread::Builder::new()
            .name("asakoview-print".into())
            .spawn(move || {
                let result = native::run(owner, &title, source);
                drop(ticket);
                let _ = tx.try_send(result);
            });
        if let Err(e) = worker {
            return self.notify(trf!("打印失败：{}", e), cx);
        }
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |this, cx| match result {
                Ok(true) => this.notify(tr("已发送到打印队列"), cx),
                Ok(false) => {} // 用户取消或仅应用驱动设置，不报错、不显示成功。
                Err(e) => this.notify(trf!("打印失败：{}", diagnostics::reason(&e)), cx),
            });
        })
        .detach();
    }
}

#[cfg(windows)]
enum Source {
    Pages {
        engine: PdfEngine,
        id: DocumentId,
        current: usize,
    },
    Picture(PathBuf, Option<asakoview_image::edit::SourceStamp>),
    Svg(String),
    Markdown(String),
    Text(String),
}

// 防止多窗口或长按快捷键重复送印。同一时间最多解码一份任务，
// 连启动线程失败时，闭包析构也会自动归还许可。
#[cfg(windows)]
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(windows)]
struct Ticket;
#[cfg(windows)]
impl Ticket {
    fn claim() -> Option<Self> {
        (!BUSY.swap(true, std::sync::atomic::Ordering::AcqRel)).then(|| Self)
    }
}
#[cfg(windows)]
impl Drop for Ticket {
    fn drop(&mut self) {
        BUSY.store(false, std::sync::atomic::Ordering::Release);
    }
}
