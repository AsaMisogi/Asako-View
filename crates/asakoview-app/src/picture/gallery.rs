//! 联网图集保留原生 Picture 的页序、缩放、双页和图块预算。只有用户交给
//! open_gallery 的清单在内存中；临时文件不使用 URL 命名，不进入历史记录或备份。
use super::*;
use anyhow::{Result, ensure};
use asakoview_plugin::{GalleryClient, GalleryPage, OnlineGallery, RemoteImage};
use std::{
    collections::VecDeque,
    io::{Read, Seek},
    sync::LazyLock,
};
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
    size: u64,
}
/// 冷缓存同时限制数量和字节数；当前解码、播放的文件单独持有引用，淘汰不会截断读取。
#[derive(Default)]
struct Cache(VecDeque<(PathBuf, Arc<Page>)>);
impl Cache {
    fn get(&mut self, key: &Path) -> Option<Arc<Page>> {
        let i = self.0.iter().position(|(path, _)| path == key)?;
        let entry = self.0.remove(i)?;
        let file = entry.1.clone();
        self.0.push_front(entry);
        Some(file)
    }
    fn put(&mut self, key: &Path, page: Arc<Page>) {
        self.0.retain(|(path, _)| path != key);
        self.0.push_front((key.to_owned(), page));
        let mut used = 0;
        self.0.truncate(24);
        self.0.retain(|(_, entry)| {
            used += entry.size;
            used <= 64 << 20
        });
    }
}

pub(super) struct Session {
    owner: String,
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
    pub(super) fn cached(&mut self, path: &Path) -> Option<Arc<Page>> {
        self.cache.get(path)
    }
    pub(super) fn remember(&mut self, path: &Path, entry: Arc<Page>) {
        self.cache.put(path, entry)
    }
    pub(super) fn request(&self, path: &Path) -> Option<Request> {
        Some(Request {
            client: self.client.clone(),
            image: self.remote.get(path)?.clone(),
        })
    }
}

pub(super) struct Request {
    client: Arc<GalleryClient>,
    image: RemoteImage,
}
impl Request {
    fn fetch(self, active: impl Fn() -> bool) -> Result<Arc<Page>> {
        let mut file = tempfile::NamedTempFile::new()?;
        let size = self
            .client
            .download(&self.image, file.as_file_mut(), active)?;
        // 只按本体识别格式，支持没有扩展名的 CDN 地址。不让 HTML、SVG 或系统
        // 关联文件借图集进入另一条打开路径；完整像素校验仍由原生图片引擎完成。
        file.rewind()?;
        let mut head = [0; 16];
        file.read_exact(&mut head)?;
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        ensure!(
            matches!(image::guess_format(&head), Ok(Jpeg | Png | Gif | WebP)),
            "unsupported_image"
        );
        Ok(Arc::new(Page {
            file: file.into_temp_path(),
            size,
        }))
    }

    pub(super) async fn load(self, cx: &mut gpui::AsyncApp) -> Result<Arc<Page>> {
        // 等候名额的任务可以直接丢弃。进入阻塞读取后由后台持有名额至真正结束；
        // 切页丢弃 rx，下一块读取便会停止，未提交的临时文件由 RAII 清理。
        SLOTS.0.send(()).await?;
        let slot = Permit;
        let (tx, rx) = async_channel::bounded(1);
        cx.background_spawn(async move {
            let _slot = slot;
            if !tx.is_closed() {
                let result = self.fetch(|| !tx.is_closed());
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
            .is_some_and(|s| s.remote.contains_key(path))
    }
    pub(crate) fn gallery_owner(&self) -> Option<&str> {
        self.network.as_ref().map(|s| s.owner.as_str())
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
        let (session, files) = Session::new(owner, gallery)?;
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

pub(crate) fn release_online(id: TabId, cx: &mut App) {
    pic_mut(cx, id).slides.stop();
    raster::clear(id, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let page = || -> Result<_> {
            Ok(Arc::new(Page {
                file: tempfile::NamedTempFile::new()?.into_temp_path(),
                size: 32 << 20,
            }))
        };
        let path = Path::new("a");
        cache.put(path, page()?);
        cache.put(Path::new("b"), page()?);
        let pinned = cache.get(path).unwrap();
        let file = pinned.file.to_path_buf();
        cache.put(Path::new("c"), page()?);
        assert!(cache.get(Path::new("b")).is_none());
        assert!(Arc::ptr_eq(&cache.get(path).unwrap(), &pinned));
        drop(cache);
        assert!(file.exists());
        drop(pinned);
        assert!(!file.exists());
        Ok(())
    }
}
