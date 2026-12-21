//! 会话与 GPU 图集生命周期。后台只产出像素，所有权交接与图集释放必须回主线程。
use super::*;
use asako_core::annotation::Annotation;
use std::sync::mpsc;
use std::thread;
pub type TabId = usize;
pub type Image = Arc<RenderImage>;

/// 写入串行化。滚动中连续更新的进度合并成最后一份快照，避免 fsync 阻塞 UI。
struct Writer {
    tx: Option<mpsc::Sender<AppConfig>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Writer {
    fn start(path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<AppConfig>();
        let thread = thread::spawn(move || {
            while let Ok(mut config) = rx.recv() {
                while let Ok(next) = rx.recv_timeout(Duration::from_millis(350)) {
                    config = next;
                }
                if let Err(e) = config.save(&path) {
                    eprintln!("无法保存阅读设置：{e:#}");
                }
            }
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
fn release(images: Vec<Image>, mut window: Option<&mut Window>, cx: &mut App) {
    state(cx).cache.drops += images.len();
    for img in images {
        cx.drop_image(img, window.as_deref_mut());
    }
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub hits: Vec<SearchMatch>,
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
    pub meta: Arc<DocumentMetadata>,
    pub layout: ContinuousLayout,
    pub view: ViewportState,
    /// 多页同屏且已滚到底时，单靠 scroll_y 无法区分用户指定的最后几页。
    pub destination: Option<usize>,
    pub dimensions: (f64, f64, f64),
    pub clock: ViewportClock,
    pub thumbs: ViewportClock,
    pub thumb_range: std::ops::Range<usize>,
    pub rail_range: std::ops::Range<usize>,
    pub issued: HashSet<Key>,
    pub owner: gpui::EntityId,
    pub visible: bool,
    pub search: Search,
    pub selection: Selection,
    pub draft: Option<Annotation>,
    pub error: Option<String>,
    pub motion: Option<motion::Motion>,
    pub input: motion::Kinetics,
    pub free_anchor: bool,
    pub last_frame: Vec<(Key, TextRect)>,
}
impl DocumentSession {
    pub fn advance(&mut self) {
        self.clock.advance();
        self.issued.retain(|k| k.is_thumb());
    }
    pub fn invalidate_thumbs(&mut self) {
        self.thumbs.advance();
        self.issued.retain(|k| !k.is_thumb());
    }
    pub fn new(meta: Arc<DocumentMetadata>, owner: gpui::EntityId, config: &AppConfig) -> Self {
        let layout = ContinuousLayout::new(&meta.pages, config.page_gap);
        Self {
            meta,
            layout,
            view: ViewportState::default(),
            destination: None,
            dimensions: (0., 0., 0.),
            clock: Default::default(),
            thumbs: Default::default(),
            thumb_range: 0..0,
            rail_range: 0..0,
            issued: Default::default(),
            owner,
            visible: true,
            search: Default::default(),
            selection: Default::default(),
            draft: None,
            error: None,
            motion: None,
            input: Default::default(),
            free_anchor: config.free_zoom_anchor,
            last_frame: vec![],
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
    pub test: bool,
    pub focused: Option<gpui::WindowId>,
    pub shutting_down: bool,
    #[cfg(windows)]
    pub tray: Option<tray::Tray>,
    pub mods: mods::Mods,
    pub notes: annotations::Notes,
    pub config: AppConfig,
    writer: Option<Writer>,
    pub warning: Option<String>,
    pub engine: Option<PdfEngine>,
    pub sessions: HashMap<TabId, DocumentSession>,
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
    &app(cx).sessions[&id]
}
pub fn edit(cx: &mut App, id: TabId) -> &mut DocumentSession {
    state(cx).sessions.get_mut(&id).expect("标签应有对应会话")
}

impl AppState {
    pub fn new(test: bool) -> Self {
        let path = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("AsakoView/settings.toml");
        let notes = if test {
            annotations::Notes::default()
        } else {
            annotations::Notes::load(path.with_file_name("annotations.toml"))
        };
        let (mut config, writer, warning) = if test {
            (AppConfig::default(), None, None)
        } else {
            match AppConfig::load(&path) {
                Ok(c) => (c, Some(Writer::start(path)), None),
                Err(e) => (
                    AppConfig::default(),
                    None,
                    Some(format!("配置读取失败，已暂停写入：{e}")),
                ),
            }
        };
        config.cache_limit_mb = config.cache_limit_mb.clamp(128, 1024);
        config.page_gap = config.page_gap.clamp(0., 24.);
        if !config.keep_open_files {
            config.last_session = Default::default();
        }
        let cache = TextureCache::new(config.cache_limit_mb);
        Self {
            config,
            test,
            focused: None,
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
    pub fn save(&self) {
        if let Some(tx) = self.writer.as_ref().and_then(|w| w.tx.as_ref()) {
            let _ = tx.send(self.config.clone());
        }
    }
    pub fn smoke_writer(&mut self, path: PathBuf) {
        assert!(self.test);
        self.writer = Some(Writer::start(path));
    }
    /// 同一文件可能在多窗出现。先记普通标签，最后让活动标签决定该书的续读位置。
    pub fn snapshot(&mut self, tabs: &[TabId], active: Option<TabId>) {
        let index = tabs
            .iter()
            .position(|&id| Some(id) == active)
            .unwrap_or_default();
        let files = tabs
            .iter()
            .map(|id| self.sessions[id].meta.path.clone())
            .collect();
        self.config.store_session(files, index);
        for &id in tabs
            .iter()
            .filter(|&&id| Some(id) != active)
            .chain(active.iter())
        {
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
        #[cfg(windows)]
        drop(a.tray.take());
        if any {
            a.snapshot(&tabs, active);
        }
        // 关闭通道立即解除 350ms 写入合并等待，等原子替换完成再结束进程。
        drop(a.writer.take());
    }
    pub fn remember(&mut self, id: TabId) {
        if self.update_bookmark(id) {
            self.save();
        }
    }
    fn update_bookmark(&mut self, id: TabId) -> bool {
        let s = &self.sessions[&id];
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
    /// 离开文档就释放专属贴图；若另一扇窗口还在看它，共享纹理必须继续存活。
    /// 拆窗不经过此处，保留在途请求及其代次。
    pub fn retire(id: TabId, close: bool, w: Option<&mut Window>, cx: &mut App) {
        let a = state(cx);
        if !a.sessions.contains_key(&id) {
            return;
        }
        if a.sessions[&id].visible && !a.shutting_down {
            a.remember(id);
        }
        let s = a.sessions.get_mut(&id).unwrap();
        s.visible = false;
        s.advance();
        s.invalidate_thumbs();
        s.last_frame.clear();
        s.stop_input();
        let document = s.meta.id;
        if close {
            a.sessions.remove(&id);
        }
        if !a
            .sessions
            .values()
            .any(|s| s.meta.id == document && s.visible)
        {
            let images = a.cache.lru.remove_where(|k| k.0.document == document);
            if !a.sessions.values().any(|s| s.meta.id == document) {
                a.notes.close(document);
                drop(a.engine.as_ref().unwrap().close(document));
            }
            release(images, w, cx);
        }
    }
}

impl Key {
    pub fn is_thumb(self) -> bool {
        matches!(self.0.layer,Layer::Base{long_edge} if long_edge!=BASE_LONG_EDGE)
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

/// 先查共享缓存。每视口、每代、每键最多排队一次；即使总工作集大于预算也不会反复驱逐、重绘。
/// 回调不能捕获旧窗口：拆窗过程中由 session.owner 指向新的视图。
pub fn request(id: TabId, key: Key, priority: Priority, cx: &mut App) -> Option<Image> {
    if let Some(img) = state(cx).cache.lru.get(&key) {
        return Some(img.clone());
    }
    let s = edit(cx, id);
    if !s.issued.insert(key) {
        return None;
    }
    let generation = if priority == Priority::Thumbnail {
        s.thumbs.current()
    } else {
        s.clock.current()
    };
    let rx = app(cx)
        .engine
        .as_ref()?
        .render(key.0, priority, generation.clone());
    let token = generation.clone();
    let task = cx.background_spawn(async move {
        let raster = rx.recv().await??;
        if !token.is_current() {
            anyhow::bail!("请求已失效");
        }
        let bytes = raster.bgra.len();
        Ok::<_, anyhow::Error>((convert(raster, key.1)?, bytes))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let a = state(cx);
            if !generation.is_current() {
                a.cache.stale += 1;
                return;
            }
            let Some(s) = a.sessions.get_mut(&id) else {
                return;
            };
            let owner = s.owner;
            match result {
                Ok((image, bytes)) => {
                    // 两个窗口可能同时首次请求同一页。仅接纳第一份，另一份从未入图集。
                    if a.cache.lru.get(&key).is_none() {
                        if priority == Priority::VisibleTile {
                            a.cache.tiles += 1;
                        }
                        let removed = a.cache.lru.insert(key, image, bytes);
                        release(removed, None, cx);
                    }
                }
                Err(e) => s.error = Some(format!("第 {} 页：{e:#}", key.0.page + 1)),
            }
            if priority != Priority::Prefetch {
                cx.notify(owner);
            }
        });
    })
    .detach();
    None
}
