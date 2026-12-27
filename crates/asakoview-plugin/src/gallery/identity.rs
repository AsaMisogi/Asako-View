//! 图集归属由执行动作的插件实例签发。只给同一激活代的视图返回事件，
//! 不走 reader 广播，也不暴露 chapter、文件路径、请求参数或 Cookie。
use super::*;
use crate::SessionEpoch;
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct GalleryIdentity {
    pub gallery_id: Option<String>,
    pub owner_plugin: Option<String>,
    activation: Option<SessionEpoch>,
    count: usize,
}
impl fmt::Debug for GalleryIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GalleryIdentity(<redacted>)")
    }
}
impl GalleryIdentity {
    pub(crate) fn parse(
        map: &mut Map,
        owner: Option<&str>,
        activation: &SessionEpoch,
        count: usize,
    ) -> Result<Arc<Self>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        ensure!(
            !map.contains_key("owner_plugin") && !map.contains_key("ownerPlugin"),
            "图集归属由宿主指定"
        );
        ensure!(
            !map.contains_key("gallery_id") || !map.contains_key("galleryId"),
            "重复的图集标识"
        );
        let gallery_id = match map.remove("gallery_id").or_else(|| map.remove("galleryId")) {
            Some(v) => Some(
                v.into_string()
                    .ok()
                    .filter(|id| {
                        !id.trim().is_empty()
                            && id.len() <= 256
                            && !id.chars().any(char::is_control)
                    })
                    .context("无效的图集标识")?,
            ),
            None => owner.map(|_| format!("gallery-{}", NEXT.fetch_add(1, Ordering::Relaxed))),
        };
        Ok(Arc::new(Self {
            gallery_id,
            owner_plugin: owner.map(str::to_owned),
            activation: owner.map(|_| activation.clone()),
            count,
        }))
    }
    pub(crate) fn matches(&self, id: Option<&str>, activation: &SessionEpoch) -> bool {
        id.is_some()
            && self.owner_plugin.as_deref() == id
            && self.activation.as_ref() == Some(activation)
            && activation.is_current()
    }
    pub(crate) fn payload(&self, kind: GalleryEventKind, page: usize) -> Option<GalleryEvent> {
        if !(1..=self.count).contains(&page) {
            return None;
        }
        Some(GalleryEvent {
            kind,
            gallery_id: self.gallery_id.clone()?,
            page,
            count: self.count,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GalleryEventKind {
    GalleryProgress,
    GalleryClosed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryEvent {
    #[serde(rename = "type")]
    pub kind: GalleryEventKind,
    pub gallery_id: String,
    /// 与 open_gallery 一致，页码从 1 开始。
    pub page: usize,
    pub count: usize,
}

/// 保留宿主 OnlineGallery 三字段字面量和 Local/Remote 两分支。整章共享一次身份，
/// 可在宿主拆走 pages 之前通过 gallery.identity() 持有，不按路径或标题猜归属。
#[derive(Debug, PartialEq)]
pub struct LocalGalleryPage {
    pub(super) path: String,
    pub(super) identity: Arc<GalleryIdentity>,
}
impl From<LocalGalleryPage> for std::path::PathBuf {
    fn from(page: LocalGalleryPage) -> Self {
        page.path.into()
    }
}
impl From<String> for LocalGalleryPage {
    fn from(path: String) -> Self {
        Self {
            path,
            identity: Arc::default(),
        }
    }
}
impl From<&str> for LocalGalleryPage {
    fn from(path: &str) -> Self {
        path.to_owned().into()
    }
}
impl std::ops::Deref for LocalGalleryPage {
    type Target = str;
    fn deref(&self) -> &str {
        &self.path
    }
}
impl PartialEq<str> for LocalGalleryPage {
    fn eq(&self, other: &str) -> bool {
        self.path == other
    }
}

impl OnlineGallery {
    pub fn identity(&self) -> Option<&GalleryIdentity> {
        match self.pages.first()? {
            GalleryPage::Local(p) => Some(&p.identity),
            GalleryPage::Remote(p) => p.identity.as_deref(),
        }
    }
}
impl std::ops::Deref for OnlineGallery {
    type Target = GalleryIdentity;
    fn deref(&self) -> &Self::Target {
        static UNOWNED: OnceLock<GalleryIdentity> = OnceLock::new();
        self.identity()
            .unwrap_or_else(|| UNOWNED.get_or_init(Default::default))
    }
}
impl std::ops::Deref for DynamicGallerySpec {
    type Target = GalleryIdentity;
    fn deref(&self) -> &Self::Target {
        &self.identity
    }
}
