//! 按需单页解析：动作只交一份轻量章节描述。解析结果在宿主内传递，签名与凭据不回到页面。
use super::*;
use crate::{
    SessionCheckpoint, SessionEpoch,
    host::session::{Sessions, validate_name},
};
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GalleryPrefetch {
    /// 默认不提前消耗站点额度；只有明确声明 next 才可预取行进方向一页。
    #[default]
    None,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GalleryReason {
    Visible,
    Prefetch,
    Refresh,
}

impl GalleryReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Prefetch => "prefetch",
            Self::Refresh => "refresh",
        }
    }
}

/// 仅传可采取行动的状态，不携带请求地址、响应头、脚本异常或服务端原文。
/// download 保留已有 anyhow::Result 签名，调用方可 downcast_ref::<GalleryError>()。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GalleryError {
    Failure(GalleryFailure),
    LoginRequired,
    NotFound,
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    Http {
        status: u16,
        retry_after_ms: Option<u64>,
    },
    Expired,
    Cancelled,
    InvalidRequest,
    InvalidResponse,
    ResolverFailed,
}

impl fmt::Display for GalleryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Failure(f) => match f.code {
                GalleryCode::ChallengeRequired => "图集需要浏览器验证",
                GalleryCode::Forbidden => "图集拒绝访问",
                GalleryCode::QuotaExhausted => "图集配额已用完",
                GalleryCode::NetworkError => "网络图片请求失败",
                GalleryCode::LoginRequired => "图集需要登录",
                GalleryCode::NotFound => "图集页面不存在",
                GalleryCode::RateLimited => "图集请求受限",
                _ => "图集解析失败",
            },
            Self::LoginRequired => "图集需要登录",
            Self::NotFound => "图集页面不存在",
            Self::RateLimited { .. } => "图集请求受限",
            Self::Http { status, .. } => return write!(f, "网络图片返回 HTTP {status}"),
            Self::Expired => "图片链接已过期",
            Self::Cancelled => "图集请求已取消",
            Self::InvalidRequest => "图集页码或解析请求无效",
            Self::InvalidResponse => "图集解析结果无效",
            Self::ResolverFailed => "图集解析失败",
        })
    }
}
impl std::error::Error for GalleryError {}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Validity {
    activation: SessionEpoch,
    session: Option<SessionEpoch>,
    cookies: Vec<crate::host::session::ImageCookie>,
    expires_at: Option<i64>,
}

impl Validity {
    /// 只在初始源的各跳调用。路径变化可丢弃窄路径 Cookie，但保留仍有效的站点级项。
    pub(super) fn cookie(&self, url: &Url) -> Result<Option<HeaderValue>, GalleryError> {
        let mut pairs = self.cookies.iter().filter_map(|c| c.at(url));
        let Some(first) = pairs.next() else {
            return Ok(None);
        };
        let mut header = first.to_owned();
        for pair in pairs {
            header.push_str("; ");
            header.push_str(pair);
        }
        let mut value = HeaderValue::from_str(&header).map_err(|_| GalleryError::ResolverFailed)?;
        value.set_sensitive(true);
        Ok(Some(value))
    }
    pub(super) fn current(&self) -> bool {
        self.activation.is_current() && self.session.as_ref().is_none_or(SessionEpoch::is_current)
    }
    pub(super) fn check(&self) -> Result<(), GalleryError> {
        if !self.current() {
            return Err(GalleryError::Cancelled);
        }
        if self
            .expires_at
            .is_some_and(|t| t <= OffsetDateTime::now_utc().unix_timestamp())
        {
            return Err(GalleryError::Expired);
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DynamicGallerySpec {
    pub identity: Arc<GalleryIdentity>,
    chapter: String,
    count: usize,
    page: usize,
    title: String,
    session: Option<String>,
    proxy: Route,
    prefetch: GalleryPrefetch,
    // 绑定原插件实例与宿主目录，不能拿另一份同名脚本解析或在重新登录后复用。
    pub(crate) root: String,
    validity: Validity,
}

impl fmt::Debug for DynamicGallerySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DynamicGallerySpec(<redacted>)")
    }
}

fn positive(v: Dynamic) -> Option<usize> {
    usize::try_from(v.as_int().ok()?).ok().filter(|n| *n > 0)
}

impl DynamicGallerySpec {
    pub(crate) fn parse(
        mut map: Map,
        sessions: &Sessions,
        checkpoint: &SessionCheckpoint,
        root: &str,
        activation: SessionEpoch,
        owner: Option<&str>,
    ) -> Result<Self> {
        map.remove("action");
        let chapter = map
            .remove("chapter")
            .and_then(|v| v.into_string().ok())
            .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            .context("chapter 应为非空章节标识")?;
        let count = map
            .remove("count")
            .and_then(positive)
            .filter(|n| *n <= 10_000)
            .context("图集应有 1 至 10000 张图片")?;
        let page = map
            .remove("page")
            .map(|v| {
                positive(v)
                    .filter(|n| *n <= count)
                    .context("起始页应在图集范围内")
            })
            .transpose()?
            .unwrap_or(1);
        let title = title(map.remove("title"))?.context("动态图集需要标题")?;
        let session = map
            .remove("session")
            .map(|v| {
                let name = v.into_string().ok().context("session 需要字符串")?;
                validate_name(&name)?;
                Ok::<_, anyhow::Error>(name)
            })
            .transpose()?;
        let proxy = Route::from_dynamic(map.remove("proxy"))?;
        let prefetch = match map.remove("prefetch") {
            None => GalleryPrefetch::None,
            Some(v) => match v.into_string().ok().as_deref() {
                Some("none") => GalleryPrefetch::None,
                Some("next") => GalleryPrefetch::Next,
                _ => anyhow::bail!("prefetch 应为 none 或 next"),
            },
        };
        let identity = GalleryIdentity::parse(&mut map, owner, &activation, count)?;
        ensure!(map.is_empty(), "动态图集含未知字段");
        let epoch = session
            .as_ref()
            .map(|name| sessions.gallery_epoch(name, root, checkpoint))
            .transpose()?;
        Ok(Self {
            identity,
            chapter,
            count,
            page,
            title,
            session,
            proxy,
            prefetch,
            root: root.to_owned(),
            validity: Validity {
                activation,
                session: epoch,
                cookies: Vec::new(),
                expires_at: None,
            },
        })
    }

    pub fn chapter(&self) -> &str {
        &self.chapter
    }
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn page(&self) -> usize {
        self.page
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }
    pub fn proxy(&self) -> &Route {
        &self.proxy
    }
    pub fn prefetch(&self) -> GalleryPrefetch {
        self.prefetch
    }
    pub fn is_current(&self) -> bool {
        self.validity.current()
    }
    pub(crate) fn belongs_to(&self, epoch: &SessionEpoch) -> bool {
        self.validity.activation == *epoch
    }
}

/// image 内持有规范化 URL 和标记为敏感的受控请求头，直接交给 GalleryClient 即可。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedGalleryPage {
    pub image: RemoteImage,
    /// UTC Unix 秒，不是毫秒；重新下载前可先决定是否需要一次 refresh。
    pub expires_at: Option<i64>,
}

impl ResolvedGalleryPage {
    /// 宿主应先按来源分流，本地页不占下载名额。旧调用者直接传 image 到
    /// GalleryClient 也只会复制已验证的文件，不初始化连接池。
    pub fn source(&self) -> GallerySource<'_> {
        match &self.image.asset {
            Some(asset) => GallerySource::Asset(asset),
            None => GallerySource::Remote(&self.image),
        }
    }
    /// 兼容旧远程接口。资产只返回不可联网、无路径的固定 URN。
    pub fn url(&self) -> &Url {
        &self.image.url
    }
    /// 只返回脚本提供的受控头。会话 Cookie 在实际发送时按目标路径和有效期另行筛选。
    pub fn headers(&self) -> &BTreeMap<String, HeaderValue> {
        &self.image.headers
    }

    pub(crate) fn parse(
        result: Dynamic,
        spec: &DynamicGallerySpec,
        sessions: &Sessions,
        assets: &crate::assets::Registry,
    ) -> Result<Self, GalleryError> {
        use GalleryError::*;
        let mut map = result.try_cast::<Map>().ok_or(InvalidResponse)?;
        if let Some(error) = map.remove("error") {
            return Err(GalleryError::from_resolver(error, map));
        }

        if map.contains_key("asset") || map.contains_key("asset_id") {
            // 资产与 URL、请求头、重定向、凭据完全互斥，不能拼接成带副作用的动作。
            if map.len() != 1 {
                return Err(InvalidResponse);
            }
            spec.validity.check()?;
            let mut asset = if let Some(v) = map.remove("asset_id") {
                assets.get(&v.into_string().map_err(|_| InvalidResponse)?, &spec.root)
            } else {
                let path = map
                    .remove("asset")
                    .and_then(|v| v.into_string().ok())
                    .ok_or(InvalidResponse)?;
                crate::PrivateAsset::new(&spec.root, &path, &spec.validity.activation)
            }
            .map_err(|_| InvalidResponse)?;
            asset.session.clone_from(&spec.validity.session);
            return Ok(Self {
                image: RemoteImage {
                    identity: Some(spec.identity.clone()),
                    asset: Some(asset),
                    url: Arc::new(Url::parse("urn:asako:private-asset").unwrap()),
                    headers: Arc::default(),
                    route: Route::Default,
                    validity: Some(Arc::new(spec.validity.clone())),
                },
                expires_at: None,
            });
        }
        let raw = map
            .remove("url")
            .and_then(|v| v.into_string().ok())
            .ok_or(InvalidResponse)?;
        let url = https::address(&raw, None).map_err(|_| InvalidResponse)?;
        let authority = raw[8..]
            .split(['/', '?', '#'])
            .next()
            .ok_or(InvalidResponse)?;
        if authority.contains('@')
            || authority.ends_with(':')
            || !https::valid_host(&url)
            || url.port() == Some(0)
        {
            return Err(InvalidResponse);
        }
        let fields = headers(map.remove("headers"), true).map_err(|_| InvalidResponse)?;
        let expires_at = map
            .remove("expires_at")
            .map(|v| {
                v.as_int()
                    .ok()
                    .filter(|n| OffsetDateTime::from_unix_timestamp(*n).is_ok())
                    .ok_or(InvalidResponse)
            })
            .transpose()?;
        // 明确拒绝额外字段（尤其 action）；这里只解析数据，不调用普通动作分派或日志缓冲区。
        if !map.is_empty() {
            return Err(InvalidResponse);
        }
        let mut validity = Validity {
            expires_at,
            ..spec.validity.clone()
        };
        validity.check()?;
        if let Some(session) = spec.session() {
            if fields.contains_key("cookie") {
                return Err(InvalidResponse);
            }
            // 按真实图片 URL 选择可见 Cookie；绝不把登录站的头直接套用在任意 CDN 上。
            validity.cookies = sessions
                .image_cookies(
                    session,
                    &spec.root,
                    &url,
                    validity.session.as_ref().ok_or(Cancelled)?,
                )
                .map_err(|_| ResolverFailed)?;
            validity.check()?;
        }
        Ok(Self {
            image: RemoteImage {
                identity: Some(spec.identity.clone()),
                asset: None,
                url: Arc::new(url),
                headers: Arc::new(fields),
                route: spec.proxy.clone(),
                validity: Some(Arc::new(validity)),
            },
            expires_at,
        })
    }
}

pub enum GallerySource<'a> {
    Remote(&'a RemoteImage),
    Asset(&'a crate::PrivateAsset),
}
