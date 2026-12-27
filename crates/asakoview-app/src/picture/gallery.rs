//! 联网图集保留原生 Picture 的页序、缩放、双页和图块预算。只有用户交给
//! open_gallery 的清单在内存中；临时文件不使用 URL 命名，不进入历史记录或备份。
use super::*;
use anyhow::{Result, ensure};
use asakoview_plugin::{
    DynamicGallerySpec, GalleryClient, GalleryError, GalleryPage, GalleryPrefetch, GalleryReason,
    OnlineGallery, RemoteImage, Script,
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
            title: gallery.title.unwrap_or_else(|| tr("在线图集").into()),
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
    pub(super) fn request(&self, path: &Path) -> Option<Request> {
        Some(Request {
            client: self.client.clone(),
            source: if let Some(d) = &self.dynamic {
                let n = path.file_stem()?.to_str()?.parse().ok()?;
                Source::Dynamic(d.clone(), n)
            } else {
                Source::Static(self.remote.get(path)?.clone())
            },
        })
    }
}

struct Dynamic {
    script: Script,
    spec: DynamicGallerySpec,
    // 章内共享服务器冷却；F5、另一侧、过期续签都不能绕过。
    cooldown: Mutex<Option<(Instant, Duration)>>,
}
impl Dynamic {
    fn check(&self) -> Result<()> {
        ensure!(self.spec.is_current(), GalleryError::Cancelled);
        if let Some((start, delay)) = *self.cooldown.lock().unwrap()
            && let Some(left) = delay.checked_sub(start.elapsed())
            && !left.is_zero()
        {
            return Err(GalleryError::RateLimited {
                retry_after_ms: Some(left.as_millis() as u64),
            }
            .into());
        }
        Ok(())
    }
    fn backoff(&self, error: &GalleryError) {
        if let GalleryError::RateLimited { retry_after_ms }
        | GalleryError::Http {
            status: 429,
            retry_after_ms,
        } = error
        {
            // 保留最长的剩余等待时间。直接算 Instant + 外部时长可能溢出并绕过限流。
            let mut cooldown = self.cooldown.lock().unwrap();
            let delay = Duration::from_millis(retry_after_ms.unwrap_or(1000));
            if cooldown.is_none_or(|(start, d)| d.saturating_sub(start.elapsed()) < delay) {
                *cooldown = Some((Instant::now(), delay));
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
        // 只按本体识别格式，支持没有扩展名的 CDN 地址。不让 HTML、SVG 或系统
        // 关联文件借图集进入另一条打开路径；完整像素校验仍由原生图片引擎完成。
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        ensure!(
            matches!(image::guess_format(&bytes), Ok(Jpeg | Png | Gif | WebP)),
            "unsupported_image"
        );
        Ok(Arc::new(bytes))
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
            d.check()?;
            let result = match resolved {
                Ok(p) => Self::download(self.client.clone(), p.image, cx).await,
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
    pub(crate) fn remote(&self) -> bool {
        self.is_remote(&self.path)
    }
    pub(crate) fn is_remote(&self, path: &Path) -> bool {
        self.network
            .as_ref()
            .is_some_and(|s| s.dynamic.is_some() || s.remote.contains_key(path))
    }
    /// 卡片与前台提示共用白名单，不把 URL、服务器正文或脚本错误传给界面。
    pub(crate) fn gallery_error(&self, e: &anyhow::Error) -> &'static str {
        use GalleryError::*;
        match e.downcast_ref::<GalleryError>() {
            Some(LoginRequired | Http { status: 401, .. }) => tr("需要登录才能查看此页。"),
            Some(RateLimited { .. } | Http { status: 429, .. }) => {
                tr("图集请求过于频繁，请稍后重试。")
            }
            _ => tr("网络图片加载失败，请检查网络或链接是否过期。"),
        }
    }
    pub(crate) fn gallery_current(&self, mods: &mods::Mods) -> bool {
        self.network
            .as_ref()
            .is_none_or(|s| s.current() && mods.activations.get(&s.owner) == Some(&s.activation))
    }
    pub(crate) fn gallery_title(&self) -> Option<&str> {
        self.network.as_ref().map(|s| s.title.as_str())
    }
    pub(super) fn retry_online(&mut self) {
        let end = self.index + self.visible().len();
        if let Some(s) = &mut self.network {
            let visible = &self.files[self.index..end];
            s.cache.0.retain(|(key, _)| !visible.contains(key));
        }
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
        session: Session,
        files: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let id = self.create_picture(files[index].clone(), false, w, cx);
        let p = pic_mut(cx, id);
        p.gallery = true;
        p.index = index;
        p.files = Arc::new(files);
        p.network = Some(Box::new(session));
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
fn resolve_page(ctx){#{error:"login_required"}}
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
