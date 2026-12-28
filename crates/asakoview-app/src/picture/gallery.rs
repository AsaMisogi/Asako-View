//! 联网图集保留原生 Picture 的页序、缩放、双页和图块预算。只有用户交给
//! open_gallery 的清单在内存中；临时文件不使用 URL 命名，不进入历史记录或备份。
use super::*;
use anyhow::{Result, ensure};
use asakoview_plugin::{
    DynamicGallerySpec, GalleryClient, GalleryCode, GalleryError, GalleryFailure, GalleryIdentity,
    GalleryPage, GalleryPrefetch, GalleryReason, GallerySource, OnlineGallery, PrivateAsset,
    RemoteImage, Script,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{collections::VecDeque, io::Write, sync::LazyLock};
use tempfile::TempPath;

// 独立于大图解码槽。多个窗口的慢连接不能把本地 PNG、PDF 也堵住。
static SLOTS: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    LazyLock::new(|| async_channel::bounded(4));
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        let _ = SLOTS.1.try_recv();
    }
}

pub(super) struct Page {
    pub file: TempPath,
    pub jpeg: bool,
}
/// 原生路径解码器只在工作时持有临时输入；离开工作集后章节只缓存内存中的编码字节，
/// 不把临时文件当成可回看的磁盘缓存。授权、请求头和 URL 都不进入该层。
pub(super) type Encoded = Arc<Vec<u8>>;
#[derive(Default)]
struct Cache(VecDeque<(PathBuf, Encoded)>);
impl Cache {
    fn get(&mut self, key: &Path) -> Option<Encoded> {
        let i = self.0.iter().position(|(path, _)| path == key)?;
        let entry = self.0.remove(i)?;
        let bytes = entry.1.clone();
        self.0.push_front(entry);
        Some(bytes)
    }
    fn put(&mut self, key: &Path, bytes: Encoded) {
        self.0.retain(|(path, _)| path != key);
        self.0.push_front((key.to_owned(), bytes));
        self.0.truncate(24);
        self.trim(64 << 20);
    }
    fn trim(&mut self, budget: usize) -> usize {
        let mut used = 0;
        self.0.retain(|(_, bytes)| {
            if used + bytes.capacity() > budget {
                return false;
            }
            used += bytes.capacity();
            true
        });
        used
    }
}

pub(super) struct Session {
    owner: String,
    activation: u64,
    dynamic: Option<Arc<Dynamic>>,
    title: String,
    // 页序拆成原生路径前保留宿主签发的身份。不能从同名卷、路径或 URL 推断归属。
    identity: Option<GalleryIdentity>,
    // 拖出独立窗口后仍把进度回送给发起窗口；弱句柄不延长原视图生命周期。
    origin: Option<gpui::WeakEntity<WorkspaceWindow>>,
    // 每页独立保留 Retry-After，翻走再回来或 F5 也不能提前发请求。
    cooldowns: HashMap<PathBuf, Cooldown>,
    tick: Option<gpui::Task<()>>,
    remote: HashMap<PathBuf, RemoteImage>,
    client: Arc<GalleryClient>,
    cache: Cache,
}
impl Session {
    fn new(owner: &str, gallery: OnlineGallery) -> Result<(Self, Vec<PathBuf>)> {
        ensure!(
            (1..=gallery.pages.len()).contains(&gallery.page),
            "open_gallery: invalid page"
        );
        // RemoteImage 的动态会话含撤销位，但 SessionEpoch 的 Eq / Hash 只按
        // Arc 身份，不读取原子值。静态清单仍以完整请求去重，不能只比较 URL。
        #[expect(
            clippy::mutable_key_type,
            reason = "SessionEpoch 的哈希与相等性只依赖不可变的会话身份"
        )]
        let mut keys = HashMap::new();
        let identity = gallery.identity().cloned();
        let mut files = Vec::with_capacity(gallery.pages.len());
        for (index, item) in gallery.pages.into_iter().enumerate() {
            let path = match item {
                GalleryPage::Local(s) => {
                    let path = PathBuf::from(s);
                    ensure!(
                        path.is_absolute()
                            && (DocumentKind::from_path(&path) == Some(DocumentKind::Image)
                                || path
                                    .extension()
                                    .is_some_and(|e| e.eq_ignore_ascii_case("svg"))),
                        "open_gallery: expected absolute image path"
                    );
                    path
                }
                // 本地页必须绝对路径，故相对键绝不会和用户文件冲突。同 URL 及请求头
                // 复用一个键，但保留重复的页码。相对键绝不直接送进解码器或文件管理器。
                GalleryPage::Remote(image) => keys
                    .entry(image)
                    .or_insert_with(|| PathBuf::from(format!("page-{index}.avpage")))
                    .clone(),
            };
            files.push(path);
        }
        let session = Self {
            owner: owner.into(),
            activation: 0,
            dynamic: None,
            identity,
            origin: None,
            cooldowns: Default::default(),
            tick: None,
            title: gallery.title.unwrap_or_else(|| {
                if keys.is_empty() {
                    files[gallery.page - 1]
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    tr("在线图集").into()
                }
            }),
            remote: keys
                .into_iter()
                .map(|(image, path)| (path, image))
                .collect(),
            client: Default::default(),
            cache: Default::default(),
        };
        Ok((session, files))
    }
    pub(super) fn forget_cold(&mut self) {
        self.cache.0.clear();
    }
    pub(super) fn trim(&mut self, budget: usize) -> usize {
        self.cache.trim(budget)
    }
    pub(super) fn cached(&mut self, path: &Path) -> Option<Encoded> {
        self.current().then(|| self.cache.get(path)).flatten()
    }
    pub(super) fn remember(&mut self, path: &Path, entry: Encoded) {
        self.cache.put(path, entry)
    }
    fn dynamic(
        owner: &str,
        activation: u64,
        script: Script,
        spec: DynamicGallerySpec,
    ) -> (Self, Vec<PathBuf>) {
        // 占位键只有页码，不含章节 ID、签名或凭据。按标签隔离，切号即销毁。
        let files = (1..=spec.count())
            .map(|n| PathBuf::from(format!("{n}.avpage")))
            .collect();
        (
            Self {
                owner: owner.into(),
                activation,
                title: spec.title().to_string(),
                identity: Some((*spec.identity).clone()),
                origin: None,
                cooldowns: Default::default(),
                tick: None,
                remote: Default::default(),
                dynamic: Some(Arc::new(Dynamic {
                    script,
                    spec,
                    cooldown: Default::default(),
                })),
                client: Default::default(),
                cache: Default::default(),
            },
            files,
        )
    }
    pub(super) fn prefetch(&self) -> Option<GalleryPrefetch> {
        self.dynamic.as_ref().map(|d| d.spec.prefetch())
    }
    pub(super) fn current(&self) -> bool {
        self.dynamic.as_ref().is_none_or(|d| d.spec.is_current())
    }
    pub(super) fn failed(&mut self, path: &Path, error: &anyhow::Error) {
        // 翻回冷却中的同一页只复用原先的截止时间，不能以剩余时间再启动一轮。
        if let Some(e) = error.downcast_ref::<GalleryError>()
            && self.cooldowns.get(path).is_none_or(|c| c.left().is_zero())
            && !(e.details().code == GalleryCode::RateLimited
                && self
                    .dynamic
                    .as_ref()
                    .is_some_and(|d| !d.remaining().is_zero()))
            && let Some(wait) = Cooldown::from_error(*e)
        {
            self.cooldowns.insert(path.to_path_buf(), wait);
        }
    }

    /// 单页重试与 F5 共用过滤，连续按 F5 不能把“失败页正在重试”误当成“整组健康”。
    fn retry_keys(
        &mut self,
        visible: &[PathBuf],
        assets: &HashMap<PathBuf, raster::Asset>,
        target: Option<&Path>,
    ) -> Vec<PathBuf> {
        let failed = |k: &PathBuf| assets.get(k).is_some_and(|a| a.error.is_some());
        let refresh = target.is_none()
            && visible.iter().all(|k| {
                assets
                    .get(k)
                    .is_some_and(|a| a.error.is_none() && a.preview.is_some())
            });
        let keys = visible
            .iter()
            .filter(|k| {
                target.is_none_or(|path| path == k.as_path())
                    && (refresh || failed(k))
                    && self.remaining(k).is_zero()
            })
            .cloned()
            .collect::<Vec<_>>();
        self.cache.0.retain(|(key, _)| !keys.contains(key));
        for path in &keys {
            self.cooldowns.remove(path);
        }
        keys
    }

    fn remaining(&self, path: &Path) -> Duration {
        let page = self
            .cooldowns
            .get(path)
            .map_or(Duration::ZERO, Cooldown::left);
        // 429 还可能来自同一章的另一个并发请求；按两个时限中较晚的一个开放重试。
        page.max(
            self.dynamic
                .as_ref()
                .map_or(Duration::ZERO, |d| d.remaining()),
        )
    }

    pub(super) fn request(&self, path: &Path) -> Option<Request> {
        Some(Request {
            client: self.client.clone(),
            wait: self.cooldowns.get(path).copied(),
            source: if let Some(d) = &self.dynamic {
                let n = path.file_stem()?.to_str()?.parse().ok()?;
                Source::Dynamic(d.clone(), n)
            } else {
                Source::Static(self.remote.get(path)?.clone())
            },
        })
    }
}

/// 只记起点和时长，不对外部给出的超长秒数做 Instant 加法。计时期间切页、
/// 最小化或没有绘制回调都不会延长冷却；界面显示与请求判定使用同一单调时钟。
#[derive(Clone, Copy)]
struct Cooldown {
    reason: GalleryError,
    start: Instant,
    delay: Duration,
}
impl Cooldown {
    fn from_error(e: GalleryError) -> Option<Self> {
        let details = e.details();
        let secs = details
            .retry_after_secs
            .or_else(|| (details.code == GalleryCode::RateLimited).then_some(1))?;
        (secs > 0).then(|| Self {
            reason: e,
            start: Instant::now(),
            delay: Duration::from_secs(secs),
        })
    }
    fn left(&self) -> Duration {
        self.delay.saturating_sub(self.start.elapsed())
    }
    fn check(&self) -> Result<()> {
        // 例如配额用尽附有 Retry-After，折返后也不得改报为“请求太频繁”。
        ensure!(self.left().is_zero(), self.reason);
        Ok(())
    }
}

struct Dynamic {
    script: Script,
    spec: DynamicGallerySpec,
    // 章内共享服务器限流；F5、另一侧、过期续签都不能绕过。
    cooldown: Mutex<Option<Cooldown>>,
}
impl Dynamic {
    fn remaining(&self) -> Duration {
        self.cooldown
            .lock()
            .unwrap()
            .as_ref()
            .map_or(Duration::ZERO, Cooldown::left)
    }
    fn check(&self) -> Result<()> {
        ensure!(self.spec.is_current(), GalleryError::Cancelled);
        self.cooldown
            .lock()
            .unwrap()
            .as_ref()
            .map_or(Ok(()), Cooldown::check)
    }
    fn backoff(&self, error: &GalleryError) {
        if error.details().code == GalleryCode::RateLimited
            && let Some(wait) = Cooldown::from_error(*error)
        {
            let mut cooldown = self.cooldown.lock().unwrap();
            if cooldown.is_none_or(|old| old.left() < wait.delay) {
                *cooldown = Some(wait);
            }
        }
    }
}

enum Source {
    Static(RemoteImage),
    Dynamic(Arc<Dynamic>, usize),
}
/// Asset.loading 按 (TabId, page) 合并可见/预读。离开工作集撤销解析；进入下载
/// 后还由接收端存活性检查中止。后台任务不持有守卫，不能自己把自己保活。
#[derive(Default)]
struct Resolving(Arc<AtomicBool>);
impl Drop for Resolving {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
fn retry(e: &GalleryError, reason: GalleryReason) -> bool {
    reason != GalleryReason::Refresh
        && e.details().retry_after_secs.unwrap_or(0) == 0
        && matches!(
            e,
            GalleryError::Expired
                | GalleryError::Http {
                    status: 401 | 403,
                    ..
                }
        )
}
pub(super) struct Request {
    wait: Option<Cooldown>,
    client: Arc<GalleryClient>,
    source: Source,
}
impl Request {
    fn fetch(
        client: Arc<GalleryClient>,
        image: RemoteImage,
        active: impl Fn() -> bool,
    ) -> Result<Encoded> {
        let mut bytes = Vec::new();
        client.download(&image, &mut bytes, active)?;
        Self::validated(bytes)
    }
    fn validated(bytes: Vec<u8>) -> Result<Encoded> {
        // 只按本体识别格式，私有资产同样不能将 HTML 等内容交给系统关联程序。
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        ensure!(
            matches!(image::guess_format(&bytes), Ok(Jpeg | Png | Gif | WebP)),
            GalleryError::InvalidResponse
        );
        Ok(Arc::new(bytes))
    }
    fn local(asset: &PrivateAsset, stop: &AtomicBool) -> Result<Encoded> {
        // 只取受信句柄校验后的分块。沿用图集 32 MiB 编码上限，绝不索取插件私有路径。
        let mut bytes = Vec::new();
        loop {
            ensure!(!stop.load(Ordering::Acquire), GalleryError::Cancelled);
            let chunk = asset.read_bytes(bytes.len() as u64, 1 << 20)?;
            ensure!(
                (1..=32 << 20).contains(&chunk.size),
                GalleryError::InvalidResponse
            );
            bytes.extend_from_slice(&chunk.bytes);
            if bytes.len() as u64 == chunk.size {
                return Self::validated(bytes);
            }
        }
    }
    pub(super) fn stage(bytes: &[u8]) -> Result<Arc<Page>> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(bytes)?;
        Ok(Arc::new(Page {
            file: file.into_temp_path(),
            jpeg: image::guess_format(bytes).ok() == Some(image::ImageFormat::Jpeg),
        }))
    }
    pub(super) async fn load(
        self,
        cx: &mut gpui::AsyncApp,
        visible: Arc<AtomicBool>,
    ) -> Result<Encoded> {
        if let Some(wait) = self.wait {
            wait.check()?;
        }
        let Source::Dynamic(d, page) = self.source else {
            let Source::Static(image) = self.source else {
                unreachable!()
            };
            return Self::download(self.client, image, cx).await;
        };
        let mut reason = if visible.load(Ordering::Acquire) {
            GalleryReason::Visible
        } else {
            GalleryReason::Prefetch
        };
        if reason == GalleryReason::Prefetch && d.spec.prefetch() == GalleryPrefetch::None {
            return Err(GalleryError::Cancelled.into());
        }
        let guard = Resolving::default();
        loop {
            d.check()?;
            let worker = d.clone();
            let stop = guard.0.clone();
            // 先在后台解析；拿到 URL 以后才申请下载名额。相对键不落到本地 IO。
            let resolved = cx
                .background_spawn(async move {
                    worker
                        .script
                        .resolve_gallery_page(&worker.spec, page, reason, stop)
                })
                .await;
            ensure!(d.spec.is_current(), GalleryError::Cancelled);
            let result = match resolved {
                Ok(p) => match p.source() {
                    GallerySource::Asset(asset) => {
                        // 直接走本地文件读取和原生解码，不申请网络信号量，也不创建连接。
                        let asset = asset.clone();
                        let stop = guard.0.clone();
                        cx.background_spawn(async move { Self::local(&asset, &stop) })
                            .await
                    }
                    GallerySource::Remote(_) => {
                        d.check()?;
                        Self::download(self.client.clone(), p.image, cx).await
                    }
                },
                Err(e) => Err(e.into()),
            };
            if let Err(err) = &result
                && let Some(e) = err.downcast_ref::<GalleryError>()
            {
                d.backoff(e);
                if retry(e, reason) {
                    reason = GalleryReason::Refresh;
                    continue;
                }
            }
            return result;
        }
    }
    async fn download(
        client: Arc<GalleryClient>,
        image: RemoteImage,
        cx: &mut gpui::AsyncApp,
    ) -> Result<Encoded> {
        // 等候名额的任务可以直接丢弃。进入阻塞读取后由后台持有名额至真正结束；
        // 切页丢弃 rx，下一块读取便会停止，未提交的临时文件由 RAII 清理。
        SLOTS.0.send(()).await?;
        let slot = Permit;
        let (tx, rx) = async_channel::bounded(1);
        cx.background_spawn(async move {
            let _slot = slot;
            if !tx.is_closed() {
                let result = Self::fetch(client, image, || !tx.is_closed());
                let _ = tx.try_send(result);
            }
        })
        .detach();
        rx.recv().await?
    }
}
impl Picture {
    pub(crate) fn online(&self) -> bool {
        self.network.is_some()
    }
    // 带标题的纯本地清单也有归属会话，但不能误套网络预读策略和加载提示。
    pub(super) fn network_pages(&self) -> bool {
        self.network
            .as_ref()
            .is_some_and(|s| s.dynamic.is_some() || !s.remote.is_empty())
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn remote(&self) -> bool {
        self.is_remote(&self.path)
    }
    pub(crate) fn is_remote(&self, path: &Path) -> bool {
        self.network
            .as_ref()
            .is_some_and(|s| s.dynamic.is_some() || s.remote.contains_key(path))
    }
    pub(crate) fn gallery_origin(&self) -> Option<gpui::WeakEntity<WorkspaceWindow>> {
        self.network.as_ref()?.origin.clone()
    }
    pub(crate) fn gallery_identity(&self) -> Option<&GalleryIdentity> {
        self.network.as_ref()?.identity.as_ref()
    }

    // 只允许回到签发本章的、仍启用的同一激活代视图；不执行返回值里的任意命令或 URL。
    pub(super) fn login_view(&self, mods: &mods::Mods) -> Option<(usize, usize)> {
        let owner = self.gallery_identity()?.owner_plugin.as_deref()?;
        if !self.gallery_current(mods) || self.network.as_ref()?.owner != owner {
            return None;
        }
        // 显式声明的启动视图优先于同插件的次要面板，且仅允许独立可打开的入口。
        if let Some(entry) = mods.catalog.bar_entries().find_map(|(i, target)| {
            let m = &mods.catalog.installed[i].plugin.manifest;
            if m.id == owner
                && let asakoview_plugin::ContributionTarget::View(id) = target
            {
                return Some((i, m.views.iter().position(|v| v.id == id)?));
            }
            None
        }) {
            return Some(entry);
        }
        mods.catalog.views().find_map(|(i, j, view)| {
            let plugin = &mods.catalog.installed[i].plugin;
            (plugin.manifest.id == owner
                && !plugin.pending
                && view.standalone.unwrap_or(view.extensions.is_empty()))
            .then_some((i, j))
        })
    }

    pub(crate) fn gallery_current(&self, mods: &mods::Mods) -> bool {
        self.network
            .as_ref()
            .is_none_or(|s| s.current() && mods.activations.get(&s.owner) == Some(&s.activation))
    }
    pub(crate) fn gallery_title(&self) -> Option<&str> {
        self.network.as_ref().map(|s| s.title.as_str())
    }
    pub(super) fn retry_wait(&self, path: &Path) -> Duration {
        self.network
            .as_ref()
            .map_or(Duration::ZERO, |s| s.remaining(path))
    }
}

pub(super) fn details(e: &anyhow::Error) -> GalleryFailure {
    e.downcast_ref::<GalleryError>()
        .copied()
        .unwrap_or(GalleryError::InvalidResponse)
        .details()
}

/// UI 只显示白名单原因，不把内部句柄、请求参数或服务器正文拼到提示中。
pub(super) fn message(code: GalleryCode) -> &'static str {
    match code {
        GalleryCode::ChallengeRequired => tr("需要人工验证，请在扩展中完成验证。"),
        GalleryCode::LoginRequired => tr("需要登录才能查看此页。"),
        GalleryCode::RateLimited => tr("图集请求过于频繁，请稍后重试。"),
        GalleryCode::Forbidden => tr("无权访问此页（403）。"),
        GalleryCode::NotFound => tr("此页不存在或已被移除。"),
        GalleryCode::QuotaExhausted => tr("图集查看配额已用完。"),
        GalleryCode::Expired => tr("图片链接已过期，请重试。"),
        GalleryCode::Cancelled => tr("图集会话已失效，请重新登录后打开。"),
        GalleryCode::InvalidResponse => tr("此页不是有效的图片。"),
        GalleryCode::ResolverFailed | GalleryCode::InvalidRequest => tr("扩展未能解析此页。"),
        GalleryCode::NetworkError => tr("网络图片加载失败，请检查网络或链接是否过期。"),
    }
}

// 向上取整剩余秒数，并精确睡到下一次数字变化，不会显示“0 秒”却仍不能点击。
pub(super) fn countdown(wait: Duration) -> (u64, Duration) {
    let sub = wait.subsec_nanos();
    if sub == 0 {
        (wait.as_secs(), Duration::from_secs(1))
    } else {
        (
            wait.as_secs().saturating_add(1),
            Duration::from_nanos(sub.into()),
        )
    }
}

// 仅在可见错误卡的数字即将变化时唤醒所属窗口；不为数分钟的冷却常驻逐帧重绘。
pub(super) fn tick(id: TabId, wake: Option<Duration>, cx: &mut Context<WorkspaceWindow>) {
    let Some(s) = &mut pic_mut(cx, id).network else {
        return;
    };
    let Some(delay) = wake else {
        s.tick = None;
        return;
    };
    if s.tick.is_none() {
        let task = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                if let Some(p) = e.picture_mut()
                    && let Some(s) = &mut p.network
                {
                    s.tick = None;
                    if !p.window_hidden {
                        cx.notify(owner);
                    }
                }
            });
        });
        pic_mut(cx, id).network.as_mut().unwrap().tick = Some(task);
    }
}

/// 失败时只移走可重试的页，健康页、仍在解码的页和 PresentedSpread 继续原地显示。
/// F5 在没有错误时仍是用户主动刷新当前跨页。
pub(super) fn reload(id: TabId, target: Option<usize>, cx: &mut App) {
    let p = pic_mut(cx, id);
    let end = p.index + p.visible().len();
    if target.is_some_and(|i| !(p.index..end).contains(&i)) {
        return; // 按下到松开之间已经切组，旧卡片不能刷新新组。
    }
    let Some(session) = &mut p.network else {
        return;
    };
    let keys = session.retry_keys(
        &p.files[p.index..end],
        &p.assets,
        target.and_then(|i| p.files.get(i)).map(PathBuf::as_path),
    );
    for path in keys {
        raster::invalidate_page(id, &path, cx);
    }
}

impl WorkspaceWindow {
    pub(crate) fn open_online_gallery(
        &mut self,
        owner: &str,
        gallery: OnlineGallery,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let index = gallery.page.saturating_sub(1);
        let (mut session, files) = Session::new(owner, gallery)?;
        session.activation = app(cx).mods.activations[owner];
        self.attach_gallery(index, session, files, w, cx)
    }
    pub(crate) fn open_dynamic_gallery(
        &mut self,
        owner: &str,
        activation: u64,
        script: Script,
        spec: DynamicGallerySpec,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            spec.is_current() && app(cx).mods.activations.get(owner) == Some(&activation),
            "stale_session"
        );
        let index = spec.page() - 1;
        let (session, files) = Session::dynamic(owner, activation, script, spec);
        self.attach_gallery(index, session, files, w, cx)
    }
    fn attach_gallery(
        &mut self,
        index: usize,
        mut session: Session,
        files: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let id = self.create_picture(files[index].clone(), false, w, cx);
        session.origin = Some(cx.weak_entity());
        let p = pic_mut(cx, id);
        p.gallery = true;
        p.index = index;
        p.files = Arc::new(files);
        p.network = Some(Box::new(session));
        self.gallery_event(id, asakoview_plugin::GalleryEventKind::GalleryProgress, cx);
        self.attach(id, true, None, w, cx);
        Ok(())
    }
}

/// 退出也可能来自另一个窗口，不能只清理当前工作集。先释放纹理、解码任务、
/// 临时输入与编码缓存，再把旧标签退回空白页，后续帧没有可继续解析的章节。
pub(crate) fn revoke_stale(cx: &mut App) {
    let a = app(cx);
    let owners = a
        .sessions
        .values()
        .filter_map(|e| {
            e.picture()
                .filter(|p| !p.gallery_current(&a.mods))
                .map(|_| e.owner)
        })
        .collect::<HashSet<_>>();
    if owners.is_empty() {
        return;
    }
    // 必须由所属窗口同时收口导航/分栏和标签内容，不能先把仍在阅读的 Picture
    // 改成空白页，否则下一帧会把它当作 PDF 索取不存在的纸面会话。
    for h in cx
        .windows()
        .into_iter()
        .filter_map(|h| h.downcast::<WorkspaceWindow>())
    {
        if h.read(cx).is_ok_and(|v| owners.contains(&v.entity_id)) {
            let _ = h.update(cx, |v, w, cx| v.reconcile_views(false, w, cx));
        }
    }
}
pub(crate) fn release_online(id: TabId, cx: &mut App) {
    let p = pic_mut(cx, id);
    p.slides.stop();
    if let Some(session) = &mut p.network {
        session.forget_cold();
    }
    raster::clear(id, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamic_cache_retry_cooldown_and_revocation() -> Result<()> {
        use asakoview_plugin::{Action, Catalog, Context};
        let root = tempfile::tempdir()?;
        let dir = root.path().join("test");
        std::fs::create_dir(&dir)?;
        std::fs::write(
            dir.join("plugin.toml"),
            r#"api=2
id="test"
name="Test"
version="1"
[gallery_provider]
resolve="resolve_page"
[[commands]]
id="open"
title="open"
entry="open"
placement=["palette"]
"#,
        )?;
        std::fs::write(
            dir.join("main.rhai"),
            r#"
fn open(ctx){#{action:"open_dynamic_gallery",chapter:"demo",count:500,title:"Lazy",session:"test"}}
fn resolve_page(ctx){
    if ctx.page == 1 {return #{asset:"sample.jpg"};}
    if ctx.page == 2 {return #{asset_id:register_asset("sample.jpg")};}
    #{error:"login_required"}
}
fn local(ctx){#{action:"open_gallery",title:"Local",galleryId:"local-1",paths:[ctx.plugin_data_dir+"/sample.jpg"]}}
fn logout(ctx){https_session_clear("test");}
"#,
        )?;
        let catalog = Catalog::discover(&[root.path().to_owned()], &[]);
        if let Some(fault) = catalog.errors.first() {
            anyhow::bail!("{}", fault.message);
        }
        let ctx = || Context {
            plugin_data_dir: root.path().join("data").display().to_string(),
            ..Default::default()
        };
        let script = catalog.installed[0].script().unwrap();
        let Some(Action::OpenDynamicGallery(spec)) = script.run("open", ctx())?.pop() else {
            anyhow::bail!("gallery")
        };
        // 通过真实脚本发行私有资源，不依赖外网。两种来源均须能被原生解码器识别。
        let data = root.path().join("data");
        std::fs::create_dir_all(&data)?;
        let path = data.join("sample.jpg");
        image::RgbImage::new(23, 17).save(&path)?;
        for page in [1, 2] {
            let resolved =
                script.resolve_gallery_page(&spec, page, GalleryReason::Visible, Arc::default())?;
            let GallerySource::Asset(asset) = resolved.source() else {
                anyhow::bail!("未走本地资产")
            };
            let bytes = Request::local(asset, &AtomicBool::new(false))?;
            assert!(Request::local(asset, &AtomicBool::new(true)).is_err());
            let staged = Request::stage(&bytes)?;
            assert!(staged.jpeg);
            assert_eq!(
                image::load_from_memory(&std::fs::read(&staged.file)?)?.width(),
                23
            );
        }
        let Some(Action::OpenOnlineGallery(local)) = script.run("local", ctx())?.pop() else {
            anyhow::bail!("纯本地图集标题丢失")
        };
        let (offline, local_paths) = Session::new("test", local)?;
        assert_eq!(offline.title, "Local");
        assert_eq!(
            offline.identity.unwrap().gallery_id.as_deref(),
            Some("local-1")
        );
        assert!(offline.remote.is_empty());
        assert_eq!(local_paths, [path]);

        let (mut session, paths) = Session::dynamic("test", 1, script.clone(), spec);
        assert_eq!(paths.len(), 500);
        assert_eq!(session.prefetch(), Some(GalleryPrefetch::None));
        let bytes = Arc::new(vec![42]);
        session.remember(&paths[379], bytes.clone());
        assert!(Arc::ptr_eq(&session.cached(&paths[379]).unwrap(), &bytes));
        assert!(session.cached(&paths[380]).is_none());
        let d = session.dynamic.as_ref().unwrap();
        for err in [
            GalleryError::Expired,
            GalleryError::Http {
                status: 401,
                retry_after_ms: None,
            },
            GalleryError::Http {
                status: 403,
                retry_after_ms: None,
            },
        ] {
            assert!(retry(&err, GalleryReason::Visible));
            assert!(!retry(&err, GalleryReason::Refresh));
        }
        d.check()?;
        let err = GalleryError::RateLimited {
            retry_after_ms: Some(5000),
        };
        assert!(!retry(&err, GalleryReason::Visible));
        d.backoff(&err);
        d.backoff(&GalleryError::Http {
            status: 429,
            retry_after_ms: Some(0),
        });
        assert!(matches!(
            d.check().unwrap_err().downcast_ref::<GalleryError>(),
            Some(GalleryError::RateLimited { .. })
        ));
        script.run("logout", ctx())?;
        assert!(matches!(
            d.check().unwrap_err().downcast_ref::<GalleryError>(),
            Some(GalleryError::Cancelled)
        ));
        assert!(session.cached(&paths[379]).is_none());
        Ok(())
    }
    #[test]
    fn spread_retry_preserves_the_good_side_and_obeys_retry_after() -> Result<()> {
        let (mut s, paths) = Session::new(
            "owner",
            OnlineGallery {
                title: None,
                page: 1,
                pages: vec![
                    GalleryPage::Remote(RemoteImage::new("https://example.invalid/a")?),
                    GalleryPage::Remote(RemoteImage::new("https://example.invalid/b")?),
                ],
            },
        )?;
        let bytes = Arc::new(vec![1]);
        s.remember(&paths[0], bytes.clone());
        s.remember(&paths[1], Arc::new(vec![2]));
        let mut good = raster::Asset::default();
        good.preview = Some((1, raster::texture(image::RgbaImage::new(4, 4))));
        let mut bad = raster::Asset::default();
        let failure = GalleryError::Failure(GalleryFailure {
            code: GalleryCode::QuotaExhausted,
            retry_after_secs: Some(30),
            login_available: Some(false),
        });
        let error = anyhow::Error::new(failure);
        s.failed(&paths[1], &error);
        bad.error = Some(error);
        let mut assets = HashMap::from([(paths[0].clone(), good), (paths[1].clone(), bad)]);
        let before = s.cooldowns[&paths[1]].start;
        let bounced = s
            .request(&paths[1])
            .unwrap()
            .wait
            .unwrap()
            .check()
            .unwrap_err();
        assert_eq!(details(&bounced).code, GalleryCode::QuotaExhausted);
        s.failed(&paths[1], &bounced);
        assert_eq!(s.cooldowns[&paths[1]].start, before);
        assert!(s.retry_keys(&paths, &assets, None).is_empty());
        assert!(s.retry_keys(&paths, &assets, Some(&paths[1])).is_empty());
        s.cooldowns.get_mut(&paths[1]).unwrap().start -= Duration::from_secs(31);
        for target in [Some(paths[1].as_path()), None] {
            assert_eq!(s.retry_keys(&paths, &assets, target), paths[1..]);
        }
        assert!(Arc::ptr_eq(&s.cached(&paths[0]).unwrap(), &bytes));
        assert!(s.cached(&paths[1]).is_none());
        assets.remove(&paths[1]);
        assert!(s.retry_keys(&paths, &assets, None).is_empty());
        assert_eq!(
            countdown(Duration::from_millis(1001)),
            (2, Duration::from_millis(1))
        );
        assert_eq!(
            countdown(Duration::from_secs(1)),
            (1, Duration::from_secs(1))
        );
        Ok(())
    }
    #[test]
    fn private_identity_and_order() -> Result<()> {
        let url = |value| RemoteImage::new(value).map(GalleryPage::Remote);
        let (session, paths) = Session::new(
            "owner",
            OnlineGallery {
                title: Some("卷一".into()),
                page: 2,
                pages: vec![
                    url("https://example.invalid/file?token=one")?,
                    url("https://example.invalid/file?token=two")?,
                    url("https://example.invalid/file?token=one")?,
                ],
            },
        )?;
        assert_eq!(paths[0], paths[2]);
        assert_ne!(paths[0], paths[1]);
        assert_eq!(session.remote.len(), 2);
        assert!(
            paths
                .iter()
                .all(|s| !s.to_string_lossy().contains("token") && !s.is_absolute())
        );
        Ok(())
    }
    #[test]
    fn cache_reuses_and_releases_unpinned_files() -> Result<()> {
        let mut cache = Cache::default();
        let page = || Arc::new(vec![1u8; 32]);
        let path = Path::new("a");
        cache.put(path, page());
        cache.put(Path::new("b"), page());
        let bytes = cache.get(path).unwrap();
        let pinned = Request::stage(&bytes)?;
        let file = pinned.file.to_path_buf();
        cache.put(Path::new("c"), page());
        assert_eq!(cache.trim(64), 64);
        assert!(cache.get(Path::new("b")).is_none());
        assert!(Arc::ptr_eq(&cache.get(path).unwrap(), &bytes));
        assert!(file.exists());
        drop(pinned);
        assert!(!file.exists());
        assert!(cache.get(path).is_some(), "内存命中不依赖明文临时文件");
        Ok(())
    }
}
