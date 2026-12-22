//! 会话与 GPU 图集生命周期。后台只产出像素，所有权交接与图集释放必须回主线程。
use super::*;
use asakoview_core::annotation::Annotation;
pub use asakoview_core::config::{PageLayoutMode, ScrollMode, SpreadOrder};
use std::sync::mpsc;
use std::thread;
pub type TabId = usize;
pub type Image = Arc<RenderImage>;

/// 写入串行化。滚动中连续更新的进度合并成最后一份快照，避免 fsync 阻塞 UI。
struct Writer {
    tx: Option<mpsc::Sender<AppConfig>>,
    thread: Option<thread::JoinHandle<anyhow::Result<()>>>,
}
impl Writer {
    fn start(path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<AppConfig>();
        let thread = thread::spawn(move || {
            let mut last = Ok(());
            while let Ok(mut config) = rx.recv() {
                while let Ok(next) = rx.recv_timeout(Duration::from_millis(350)) {
                    config = next;
                }
                last = config.save(&path);
                if let Err(e) = &last {
                    eprintln!("无法保存阅读设置：{e:#}");
                }
            }
            last
        });
        Self {
            tx: Some(tx),
            thread: Some(thread),
        }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 同一份文档在不同窗口有独立时间线；旋转属于 RasterKey，滤镜是应用层的像素变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(pub RasterKey, pub bool);
pub struct TextureCache {
    pub lru: LruByteBudget<Key, Image>,
    pub drops: usize,
    pub tiles: usize,
    pub stale: usize,
}
impl TextureCache {
    fn new(mb: usize) -> Self {
        Self {
            lru: LruByteBudget::new(mb << 20),
            drops: 0,
            tiles: 0,
            stale: 0,
        }
    }
    pub fn resize(mb: usize, w: &mut Window, cx: &mut App) {
        let removed = state(cx).cache.lru.set_budget(mb << 20);
        release(removed, Some(w), cx);
    }
}
pub(super) fn release(images: Vec<Image>, mut window: Option<&mut Window>, cx: &mut App) {
    state(cx).cache.drops += images.len();
    for img in images {
        cx.drop_image(img, window.as_deref_mut());
    }
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub hits: Vec<SearchMatch>,
    pub excerpts: Vec<String>,
    pub index: usize,
    pub pending: bool,
    pub task: Option<gpui::Task<()>>,
}
#[derive(Default)]
pub struct Selection {
    pub lines: Vec<TextRect>,
    pub text: Option<(usize, PageText)>,
    pub range: std::ops::Range<usize>,
    pub start: Option<(usize, f64, f64)>,
    pub end: Option<(f64, f64)>,
    pub clicks: usize,
}

impl Selection {
    pub fn clear(&mut self) {
        self.start = None;
        self.end = None;
        self.range = 0..0;
        self.lines.clear();
    }
}
pub struct DocumentSession {
    pub source: pdf_source_view::PdfSource,
    pub meta: Arc<DocumentMetadata>,
    pub layout: ContinuousLayout,
    pub view: ViewportState,
    /// 多页同屏且已滚到底时，单靠 scroll_y 无法区分用户指定的最后几页。
    pub destination: Option<usize>,
    /// 传统切页的独立页锁。自由缩放会清除跳页目标，但不能因此画出相邻行。
    pub paged: Option<usize>,
    /// 最后一次明确选择的适配方式；换排布时按新行重新计算，自由缩放后失效。
    pub fitted: Option<bool>,
    pub dimensions: (f64, f64, f64),
    pub content_gen: ViewportClock,
    pub thumb_range: std::ops::Range<usize>,
    pub rail_range: std::ops::Range<usize>,
    // wanted 是本帧需求并集；issued 只含排队、光栅化、转换中尚未交还的键。
    wanted: HashMap<Key, Priority>,
    issued: HashMap<Key, PaintTicket>,
    failures: HashMap<Key, Retry>,
    pub owner: gpui::EntityId,
    pub visible: bool,
    pub find: Option<Box<find::Pane>>,
    pub search: Search,
    // 与查询结构分开：Esc 清空结果后，再搜同一个词也不能复用代次。
    pub search_generation: u64,
    pub selection: Selection,
    pub draft: Option<Annotation>,
    pub error: Option<String>,
    pub motion: Option<motion::Motion>,
    pub input: motion::Kinetics,
    bookmark_task: Option<gpui::Task<()>>,
    pub free_anchor: bool,
    // 仅冒烟检查记录实际送入场景的键；不保存或重放旧屏幕坐标。
    pub painted: Vec<Key>,
}
impl DocumentSession {
    pub fn capabilities(&self) -> DocumentCapabilities {
        self.meta.capabilities()
    }

    /// 明确导航（含搜索跳转）允许再次尝试先前放弃的页，不影响在途任务和短期退避。
    pub fn advance(&mut self) {
        self.failures.retain(|_, retry| retry.next.is_some());
    }
    pub fn pending(&self, key: &Key) -> Option<&PaintTicket> {
        self.issued.get(key)
    }
    pub fn pending_tiles(&self) -> impl Iterator<Item = (&Key, &PaintTicket)> {
        self.issued
            .iter()
            .filter(|(k, _)| matches!(k.0.layer, Layer::Detail(_)))
    }
    pub fn invalidate_content(&mut self) {
        self.content_gen.advance();
        self.issued.clear();
        self.failures.clear();
        self.wanted.clear();
        self.painted.clear();
    }
    /// 只撤回离开并集且尚未开工的键。已开工的离屏工作保留到完成，
    /// 此时若反向滚回，同一张工单仍在 issued 中，不会发第二次。
    fn reconcile(&mut self, wanted: HashMap<Key, Priority>) {
        self.issued
            .retain(|key, ticket| wanted.contains_key(key) || !ticket.withdraw());
        self.failures.retain(|key, _| wanted.contains_key(key));
        self.wanted = wanted;
    }
    pub fn new(meta: Arc<DocumentMetadata>, owner: gpui::EntityId, config: &AppConfig) -> Self {
        let mut layout = ContinuousLayout::new(&meta.pages, config.page_gap);
        let caps = meta.capabilities();
        if caps.spread_layout {
            layout.arrange(config.page_layout, config.spread_order);
        }
        let paged = (caps.paginated && config.scroll_mode == ScrollMode::Paged).then_some(0);
        Self {
            source: Default::default(),
            meta,
            layout,
            view: ViewportState::default(),
            destination: None,
            paged,
            fitted: None,
            dimensions: (0., 0., 0.),
            content_gen: Default::default(),
            wanted: Default::default(),
            failures: Default::default(),
            thumb_range: 0..0,
            rail_range: 0..0,
            issued: Default::default(),
            owner,
            visible: true,
            find: None,
            search: Default::default(),
            search_generation: 0,
            selection: Default::default(),
            draft: None,
            error: None,
            motion: None,
            input: Default::default(),
            bookmark_task: None,
            free_anchor: config.free_zoom_anchor,
            painted: vec![],
        }
    }
}

#[cfg(test)]
pub fn test_session() -> DocumentSession {
    let meta = DocumentMetadata {
        id: DocumentId(1),
        path: "test.pdf".into(),
        kind: DocumentKind::Pdf,
        title: None,
        author: None,
        outline: vec![],
        pages: vec![
            PageMetrics {
                width: 600.,
                height: 800.
            };
            521
        ],
    };
    let mut s = DocumentSession::new(Arc::new(meta), 1u64.into(), &AppConfig::default());
    s.dimensions = (900., 720., 1.);
    s.gap(11.);
    s.jump(40);
    s
}

pub struct AppState {
    pub updates: updates::State,
    pub backup_busy: bool,
    pub font_index: font_index::Index,
    pub test: bool,
    pub focused: Option<gpui::WindowId>,
    pub tab_dock: Option<tabbar::TabDockTarget>,
    pub shutting_down: bool,
    #[cfg(windows)]
    pub tray: Option<tray::Tray>,
    pub mods: mods::Mods,
    pub notes: annotations::Notes,
    pub config: AppConfig,
    writer: Option<Writer>,
    pub warning: Option<String>,
    pub engine: Option<PdfEngine>,
    pub sessions: HashMap<TabId, TabEntry>,
    pub safe_mode: bool,
    pub data_dir: Option<PathBuf>,
    pub writing: HashSet<PathBuf>,
    pub next_id: TabId,
    pub cache: TextureCache,
    pub opens: usize,
}
impl gpui::Global for AppState {}
pub fn state(cx: &mut App) -> &mut AppState {
    cx.global_mut::<AppState>()
}
pub fn app(cx: &App) -> &AppState {
    cx.global::<AppState>()
}
pub fn doc(cx: &App, id: TabId) -> &DocumentSession {
    tab(cx, id).pdf().expect("纸面命令只能发给 PDF")
}
pub fn edit(cx: &mut App, id: TabId) -> &mut DocumentSession {
    state(cx)
        .sessions
        .get_mut(&id)
        .and_then(TabEntry::pdf_mut)
        .expect("标签应有对应会话")
}

impl AppState {
    pub fn new(test: bool) -> Self {
        let root = (!test).then(storage::data_dir).transpose();
        let data_dir = root.as_ref().ok().cloned().flatten();
        let path = data_dir.as_ref().map(|d| d.join("settings.toml"));
        let notes = if let Some(path) = &path {
            annotations::Notes::load(path.with_file_name("annotations.toml"))
        } else {
            annotations::Notes::default()
        };
        let (mut config, writer, warning) = if let Some(path) = path {
            match AppConfig::load(&path) {
                Ok(c) => (c, Some(Writer::start(path)), None),
                Err(e) => (
                    AppConfig::default(),
                    None,
                    Some(format!("配置读取失败，已暂停写入：{e}")),
                ),
            }
        } else {
            (
                AppConfig::default(),
                None,
                root.err().map(|e| format!("无法读取系统数据目录：{e}")),
            )
        };
        Self::normalize(&mut config);
        let cache = TextureCache::new(config.cache_limit_mb);
        Self {
            config,
            updates: Default::default(),
            test,
            data_dir,
            backup_busy: false,
            font_index: Default::default(),
            safe_mode: false,
            writing: Default::default(),
            focused: None,
            tab_dock: None,
            shutting_down: false,
            #[cfg(windows)]
            tray: None,
            mods: Default::default(),
            notes,
            writer,
            warning,
            cache,
            engine: None,
            sessions: HashMap::new(),
            next_id: 0,
            opens: 0,
        }
    }
    pub fn normalize(config: &mut AppConfig) {
        config.cache_limit_mb = config.cache_limit_mb.clamp(128, 1024);
        config.page_gap = config.page_gap.clamp(0., 24.);
        config.ui_font_scale = if config.ui_font_scale.is_finite() {
            config.ui_font_scale.clamp(0.85, 1.4)
        } else {
            1.
        };
        config.content_font_size = if config.content_font_size.is_finite() {
            config.content_font_size.clamp(9., 48.)
        } else {
            16.
        };
        if !config.keep_open_files {
            config.last_session = Default::default();
        }
    }
    /// 备份期间断开发送端，在工作线程等待最终原子写入；两个 join 都完成后才可恢复。
    pub fn pause_writers(&mut self) -> impl FnOnce() -> anyhow::Result<()> + Send + use<> {
        self.save();
        let mut writer = self.writer.take();
        let notes = self.notes.pause();
        self.backup_busy = true;
        move || {
            let side = notes();
            let w = writer
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("配置写入已暂停"))?;
            w.tx.take();
            w.thread
                .take()
                .unwrap()
                .join()
                .map_err(|_| anyhow::anyhow!("设置写入线程提前退出"))??;
            side
        }
    }
    pub fn resume_writers(&mut self) {
        let root = self.data_dir.as_ref().unwrap();
        self.writer = Some(Writer::start(root.join("settings.toml")));
        self.notes.resume(root.join("annotations.toml"));
        self.backup_busy = false;
    }
    pub fn writable(&self) -> bool {
        self.writer.is_some() && self.data_dir.is_some()
    }
    pub fn save(&self) {
        if let Some(tx) = self.writer.as_ref().and_then(|w| w.tx.as_ref()) {
            let _ = tx.send(self.config.clone());
        }
    }
    pub fn smoke_writer(&mut self, path: PathBuf) {
        assert!(self.test);
        self.data_dir = path.parent().map(Path::to_owned);
        self.notes = annotations::Notes::load(path.with_file_name("annotations.toml"));
        self.writer = Some(Writer::start(path));
    }
    /// 同一文件可能在多窗出现。先记普通标签，最后让活动标签决定该书的续读位置。
    pub fn snapshot(&mut self, tabs: &[TabId], active: Option<TabId>) {
        let mut index = 0;
        let mut files = vec![];
        for &id in tabs {
            if let Some(path) = self.sessions.get(&id).and_then(TabEntry::path) {
                if Some(id) == active {
                    index = files.len();
                }
                files.push(path);
            }
        }
        self.config.store_session(files, index);
        for &id in tabs
            .iter()
            .filter(|&&id| Some(id) != active)
            .chain(active.iter())
        {
            // 快照已经包含这一帧；不能让先前的节流任务跨过导入边界再写入旧位置。
            if let Some(s) = self.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
                s.bookmark_task = None;
            }
            self.update_bookmark(id);
        }
        self.save();
    }
    /// Ctrl+Q、托盘退出及系统退出时 GPUI 还没有释放窗口；普通最后关窗则在
    /// on_release 内取快照。两条路径不能相互覆盖，尤其不能用空列表覆盖已取的快照。
    pub fn shutdown(cx: &mut App) {
        let mut tabs = vec![];
        let mut active = None;
        let mut any = false;
        for h in cx.windows() {
            if let Some(handle) = h.downcast::<WorkspaceWindow>()
                && let Ok(window) = handle.read(cx)
            {
                any = true;
                if active.is_none()
                    || Some(h.window_id()) == app(cx).focused && window.nav.active.is_some()
                {
                    active = window.nav.active;
                }
                // 拆窗交接的一瞬间新旧视图都可能持有同一个标签引用。
                for &id in &window.nav.tabs {
                    if !tabs.contains(&id) {
                        tabs.push(id);
                    }
                }
            }
        }
        let a = state(cx);
        a.shutting_down = true;
        for run in a.mods.running.values() {
            run.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(windows)]
        drop(a.tray.take());
        if any {
            a.snapshot(&tabs, active);
        }
        // 关闭通道立即解除 350ms 写入合并等待，等原子替换完成再结束进程。
        drop(a.writer.take());
        a.notes.shutdown();
    }
    /// 连续输入每个标签只挂一个计时器；醒来再读最新位置、查书签、克隆配置。
    /// 不依赖触控板发 Ended。切换/关闭直接 remember，退出仍取完整 snapshot。
    pub fn remember_soon(id: TabId, cx: &mut App) {
        if doc(cx, id).bookmark_task.is_some() {
            return;
        }
        let task = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            cx.update(|cx| state(cx).remember(id));
        });
        edit(cx, id).bookmark_task = Some(task);
    }
    pub fn remember(&mut self, id: TabId) {
        if let Some(s) = self.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
            s.bookmark_task = None;
        }
        if self.update_bookmark(id) {
            self.save();
        }
    }
    fn update_bookmark(&mut self, id: TabId) -> bool {
        let Some(entry) = self.sessions.get(&id) else {
            return false;
        };
        if let Some(text) = entry.text() {
            return text.remember(&mut self.config);
        }
        let Some(s) = entry.pdf() else { return false };
        if s.dimensions.0 == 0. {
            return false;
        }
        let current = Bookmark::capture(&s.meta.path, s.current(), &s.layout, &s.view);
        if let Some(b) = self
            .config
            .bookmarks
            .iter_mut()
            .find(|b| b.path == current.path)
        {
            if *b == current {
                return false;
            }
            *b = current;
        } else {
            self.config.bookmarks.push(current);
        }
        true
    }
    /// 同一 DocumentId 的所有窗口共享像素版本。原书写回成功时在同一次主线程更新中
    /// 废止每条会话时间线并清空该书 LRU，保证相邻倍率检索永远看不到旧版本。
    /// 旋转、夜读已由 Key 区分，不必清空其他窗口仍在显示的变体；重开有新 DocumentId。
    pub fn written(document: DocumentId, cx: &mut App) {
        let a = state(cx);
        for s in a
            .sessions
            .values_mut()
            .filter_map(TabEntry::pdf_mut)
            .filter(|s| s.meta.id == document)
        {
            s.invalidate_content();
        }
        let removed = a.cache.lru.remove_where(|k| k.0.document == document);
        release(removed, None, cx);
    }
    /// 离开文档就释放专属贴图；若另一扇窗口还在看它，共享纹理必须继续存活。
    /// 拆窗不经过此处，保留在途请求及其代次。
    pub fn retire(id: TabId, close: bool, w: Option<&mut Window>, cx: &mut App) {
        if app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::picture)
            .is_some()
        {
            picture::retire(id, close, w, cx);
            return;
        }
        let a = state(cx);
        let Some(entry) = a.sessions.get(&id) else {
            return;
        };
        if entry.pdf().is_none() {
            if !a.shutting_down {
                a.remember(id);
            }
            if close {
                a.sessions.remove(&id);
            }
            return;
        }
        if entry.pdf().is_some_and(|s| s.visible) && !a.shutting_down {
            a.remember(id);
        }
        let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
        s.visible = false;
        if s.search.pending {
            s.search = Search::default();
        }
        if close {
            s.invalidate_content();
        } else {
            s.reconcile(HashMap::new());
            s.painted.clear();
        }
        s.stop_input();
        let document = s.meta.id;
        if close {
            a.sessions.remove(&id);
        }
        if !a
            .sessions
            .values()
            .filter_map(TabEntry::pdf)
            .any(|s| s.meta.id == document && s.visible)
        {
            let images = a.cache.lru.remove_where(|k| k.0.document == document);
            if !a
                .sessions
                .values()
                .filter_map(TabEntry::pdf)
                .any(|s| s.meta.id == document)
            {
                a.notes.close(document);
                drop(a.engine.as_ref().unwrap().close(document));
            }
            release(images, w, cx);
        }
    }
}

/// BGRA 直接交给 GPUI，不交换红蓝。夜读以暖灰替换高亮白纸，并压低墨色的峰值亮度。
fn convert(mut r: Raster, night: bool) -> anyhow::Result<Image> {
    if night {
        let table = |low: u8, high: u8| {
            std::array::from_fn::<_, 256, _>(|i| high - ((high - low) as usize * i / 255) as u8)
        };
        let (b, g, red) = (table(37, 193), table(32, 215), table(29, 224));
        for p in r.bgra.as_chunks_mut::<4>().0 {
            p[0] = b[p[0] as usize];
            p[1] = g[p[1] as usize];
            p[2] = red[p[2] as usize];
        }
    }
    let pixels = image::RgbaImage::from_raw(r.width, r.height, r.bgra)
        .ok_or_else(|| anyhow::anyhow!("BGRA 长度不匹配"))?;
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

/// 一帧只提交一次并集。按优先级预留真实 BGRA 字节，低优先级的预取不能
/// 挤走同帧可见块再触发无休止的补图。缓存命中也要计入这份工作集。
pub fn dispatch(id: TabId, ordered: Vec<(Key, Priority)>, cx: &mut App) {
    let a = state(cx);
    let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
    let mut room = a.cache.lru.budget();
    // 本轮差分只读 issued；复用上一帧的需求表，不在每次滚动重分配。
    let mut wanted = std::mem::take(&mut s.wanted);
    wanted.clear();
    wanted.reserve(ordered.len());
    let mut missing = Vec::new();
    let now = Instant::now();
    for (index, (key, priority)) in ordered.into_iter().enumerate() {
        let std::collections::hash_map::Entry::Vacant(entry) = wanted.entry(key) else {
            continue;
        };
        let Some(region) = key.0.layer.region(s.layout.size(key.0.page)) else {
            continue;
        };
        let bytes = region.width as usize * region.height as usize * 4;
        if bytes > room {
            continue;
        }
        room -= bytes;
        entry.insert(priority);
        if a.cache.lru.get(&key).is_some() {
            s.failures.remove(&key);
        } else if let Some(ticket) = s.pending(&key) {
            ticket.reprioritize(priority, index);
        } else if s
            .failures
            .get(&key)
            .is_none_or(|f| f.next.is_some_and(|t| t <= now))
        {
            missing.push((key, priority, index));
        }
    }
    s.reconcile(wanted);
    for (key, priority, index) in missing {
        request(id, key, priority, index, cx);
    }
}

/// 三次退避后停止自动重试；离开需求区、明确重新导航或内容变化可恢复。
#[derive(Default)]
struct Retry {
    attempts: usize,
    next: Option<Instant>,
}
impl Retry {
    fn fail(&mut self, now: Instant) -> Option<Instant> {
        self.next = [80, 240, 720]
            .get(self.attempts)
            .map(|&ms| now + Duration::from_millis(ms));
        self.attempts += 1;
        self.next
    }
}

/// 回调只捕获会话 id，拆窗后由 session.owner 找到新视图。撤回与旧代的回调
/// 不能移除后来为同一键新建的工单。成功和失败都先摘除本次 issued，再做交接。
fn request(id: TabId, key: Key, priority: Priority, index: usize, cx: &mut App) {
    let a = state(cx);
    let Some(engine) = &a.engine else { return };
    let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
    let generation = s.content_gen.current();
    let ticket = PaintTicket::new(priority, index);
    s.issued.insert(key, ticket.clone());
    let rx = engine.render_tracked(key.0, priority, generation.clone(), ticket.clone());
    let token = generation.clone();
    let task = cx.background_spawn(async move {
        let raster = rx.recv().await??;
        if !token.is_current() {
            anyhow::bail!("内容已失效");
        }
        let bytes = raster.bgra.len();
        Ok::<_, anyhow::Error>((convert(raster, key.1)?, bytes))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        let retry = cx.update(|cx| {
            let a = state(cx);
            if !generation.is_current() || ticket.withdrawn() {
                a.cache.stale += 1;
                return None;
            }
            let s = a.sessions.get_mut(&id)?.pdf_mut()?;
            s.issued.remove(&key);
            if !s.visible {
                return None;
            }
            let owner = s.owner;
            let current = s.wanted.get(&key).copied();
            let notify = current.is_some_and(|p| p != Priority::Prefetch);
            match result {
                Ok((image, bytes)) => {
                    s.failures.remove(&key);
                    // 预取可能已经变为可见，反之亦然。回调按最新优先级决定是否唤醒。
                    if a.cache.lru.get(&key).is_none() {
                        if matches!(key.0.layer, Layer::Detail(_)) {
                            a.cache.tiles += 1;
                        }
                        let removed = a.cache.lru.insert(key, image, bytes);
                        release(removed, None, cx);
                    }
                }
                Err(e) => {
                    current?;
                    if let Some(deadline) = s.failures.entry(key).or_default().fail(Instant::now())
                    {
                        return Some(deadline);
                    }
                    s.error = Some(format!("第 {} 页：{e:#}", key.0.page + 1));
                }
            }
            if notify {
                cx.notify(owner);
            }
            None
        });
        // 无动画时也要能从一次临时失败自行恢复。只唤醒仍需要此键的当前窗口。
        if let Some(deadline) = retry {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            cx.update(|cx| {
                if generation.is_current()
                    && let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf)
                    && s.failures
                        .get(&key)
                        .is_some_and(|f| f.next == Some(deadline))
                {
                    cx.notify(s.owner);
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_intersection_and_inflight_across_view_changes() {
        let mut s = test_session();
        let token = s.content_gen.current();
        let keys = [4, 5, 6].map(|p| canvas::thumbnail(&s, p, false));
        let tickets = keys.map(|k| {
            let ticket = PaintTicket::new(Priority::Thumbnail, 0);
            s.issued.insert(k, ticket.clone());
            ticket
        });
        assert!(tickets[1].start());
        s.roll((0., 1.), Instant::now());
        s.zoom_wheel((300., 100.), 1., Instant::now());
        s.reconcile(HashMap::from([(keys[0], Priority::Thumbnail)]));
        assert!(token.is_current());
        assert!(s.pending(&keys[0]).unwrap().start() && !tickets[0].start());
        assert!(s.pending(&keys[1]).is_some() && !tickets[1].withdrawn());
        assert!(s.pending(&keys[2]).is_none() && tickets[2].withdrawn());
        s.rotate();
        assert!(!token.is_current() && s.issued.is_empty());
    }

    #[test]
    fn failed_work_has_a_bounded_retry_budget() {
        let now = Instant::now();
        let mut retry = Retry::default();
        for delay in [80, 240, 720] {
            assert_eq!(retry.fail(now), Some(now + Duration::from_millis(delay)));
        }
        assert_eq!(retry.fail(now), None);
        let mut s = test_session();
        let key = canvas::thumbnail(&s, 0, false);
        s.failures.insert(key, retry);
        s.reconcile(HashMap::from([(key, Priority::Thumbnail)]));
        assert!(s.failures.contains_key(&key));
        s.advance();
        assert!(!s.failures.contains_key(&key));
    }
}
