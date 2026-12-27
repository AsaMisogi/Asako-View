//! 在线图集只是可信脚本交给阅读器的页清单。解析时不联网、不读盘；
//! 网络地址和请求头只在本进程内传递，不拼进文件名、标签标题或错误信息。
use crate::{
    Action,
    host::https::{self, ProxyPlan as Route},
};
use anyhow::{Context as _, Result, ensure};
use rhai::{Array, Dynamic, Map};
use std::{
    collections::BTreeMap,
    fmt,
    io::Write,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use ureq::{
    Agent, Body,
    http::{HeaderValue, Response},
};
use url::Url;

const LIMIT: u64 = 32 << 20;
const MAX_REDIRECTS: usize = 3;
type Headers = BTreeMap<String, HeaderValue>;

mod dynamic;
mod failure;
mod identity;
pub use dynamic::{
    DynamicGallerySpec, GalleryError, GalleryPrefetch, GalleryReason, GallerySource,
    ResolvedGalleryPage,
};
pub use failure::{GalleryCode, GalleryFailure, retry_after_secs};
pub use identity::{GalleryEvent, GalleryEventKind, GalleryIdentity, LocalGalleryPage};

#[derive(Debug, PartialEq)]
pub struct OnlineGallery {
    pub pages: Vec<GalleryPage>,
    pub page: usize,
    pub title: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum GalleryPage {
    Local(LocalGalleryPage),
    Remote(RemoteImage),
}

/// 同一 URL 带不同请求头或代理可能对应不同账号、版本或内容。缓存必须以三者共同为键。
/// 整章复用公共头，单页覆盖时才按需复制，签名 URL 和凭据不进入 Debug。
#[derive(Clone, Hash, PartialEq, Eq)]
pub struct RemoteImage {
    identity: Option<Arc<GalleryIdentity>>,
    asset: Option<crate::PrivateAsset>,
    url: Arc<Url>,
    headers: Arc<Headers>,
    route: Route,
    // 只有动态页附加短时有效性；静态页的缓存键、下载方式和凭据语义不变。
    validity: Option<Arc<dynamic::Validity>>,
}

impl fmt::Debug for RemoteImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RemoteImage(<redacted>)")
    }
}

impl RemoteImage {
    pub fn new(url: &str) -> Result<Self> {
        Self::with_options(url, Arc::default(), Route::Default)
    }

    fn with_options(url: &str, headers: Arc<Headers>, route: Route) -> Result<Self> {
        Ok(Self {
            identity: None,
            asset: None,
            url: Arc::new(https::address(url, None)?),
            headers,
            route,
            validity: None,
        })
    }
}

fn headers(value: Option<Dynamic>, page: bool) -> Result<Headers> {
    let mut result = Headers::new();
    let Some(value) = value else {
        return Ok(result);
    };
    let fields = value.try_cast::<Map>().context("headers 应为请求头 Map")?;
    let mut total = 0;
    for (key, v) in fields {
        let name = key.to_ascii_lowercase();
        match name.as_str() {
            "referer" | "origin" | "user-agent" | "accept" => {}
            "authorization" | "cookie" => ensure!(page, "凭据只可在单页 headers 中指定"),
            _ => anyhow::bail!("在线图集不支持此请求头"),
        }
        let text = v.into_string().ok().context("请求头需要字符串")?;
        total += text.len();
        ensure!(total <= 16 << 10, "图集请求头过大");
        ensure!(
            !text.trim().is_empty() && text.is_ascii() && !text.chars().any(char::is_control),
            "请求头含无效字符"
        );
        let mut value = HeaderValue::from_str(&text).ok().context("无效的请求头")?;
        value.set_sensitive(true);
        ensure!(result.insert(name, value).is_none(), "重复的请求头");
    }
    Ok(result)
}

pub(crate) fn parse(
    items: Array,
    page: usize,
    mut action: Map,
    owner: Option<&str>,
    activation: &crate::SessionEpoch,
) -> Result<Action> {
    // 本地路径沿用旧动作，由宿主按操作系统检查绝对路径和支持的文件类型。
    // 随机签名 URL 允许没有后缀，不能用扩展名判断是否是网络页。
    let shared = Arc::new(headers(action.remove("headers"), false)?);
    let route = Route::from_dynamic(action.remove("proxy"))?;
    let title = title(action.remove("title"))?;
    let named = action.contains_key("gallery_id") || action.contains_key("galleryId");
    let identity = GalleryIdentity::parse(&mut action, owner, activation, items.len())?;
    let mut pages = Vec::with_capacity(items.len());
    let mut online = false;
    for item in items {
        let mut remote = if item.is_map() {
            let mut spec = item.cast::<Map>();
            let url = spec
                .remove("url")
                .and_then(|s| s.into_string().ok())
                .context("网络图片需要字符串 url")?;
            let mut merged = shared.clone();
            if let Some(per_page) = spec.remove("headers") {
                Arc::make_mut(&mut merged).extend(headers(Some(per_page), true)?);
            }
            RemoteImage::with_options(&url, merged, route.clone())?
        } else {
            let s = item
                .into_string()
                .ok()
                .filter(|s| !s.trim().is_empty())
                .context("图片路径应为非空字符串或网络图片 Map")?;
            // C:\... 和 \\?\C:\... 都是本地路径。其它 URI（含 http、file、data）
            // 一律走 HTTPS 校验，不能把签名、令牌等当作出错的文件名提交给宿主。
            if std::path::Path::new(&s).is_absolute() || s.find(':').is_none_or(|i| i <= 1) {
                pages.push(GalleryPage::Local(LocalGalleryPage {
                    path: s,
                    identity: identity.clone(),
                }));
                continue;
            }
            RemoteImage::with_options(&s, shared.clone(), route.clone())?
        };
        online = true;
        remote.identity = Some(identity.clone());
        pages.push(GalleryPage::Remote(remote));
    }
    // 旧二元动作没有标题槽位。带标题/身份的本地清单走已有混合清单通道，
    // 所有页仍为 Local，宿主不需要申请任何网络资源。
    if !online && title.is_none() && !named {
        let paths = pages
            .into_iter()
            .map(|p| match p {
                GalleryPage::Local(path) => path.path,
                _ => unreachable!(),
            })
            .collect();
        return Ok(Action::OpenGallery(paths, page));
    }
    Ok(Action::OpenOnlineGallery(OnlineGallery {
        pages,
        page,
        title,
    }))
}

fn title(value: Option<Dynamic>) -> Result<Option<String>> {
    value
        .map(|v| {
            v.into_string()
                .ok()
                .filter(|s| {
                    !s.trim().is_empty()
                        && s.chars().count() <= 256
                        && !s.chars().any(char::is_control)
                })
                .context("图集标题应为 1–256 个字符且不含控制符")
        })
        .transpose()
}

/// 同一图集使用一个惰性连接池，不借用 WebView、浏览器或其它插件的登录状态。
#[derive(Default)]
pub struct GalleryClient(OnceLock<Agent>);

impl GalleryClient {
    /// 输出目标由宿主管理，只有成功返回后才能对外发布。取消、超时和校验失败均须丢弃临时文件。
    pub fn download(
        &self,
        image: &RemoteImage,
        output: impl Write,
        active: impl Fn() -> bool,
    ) -> Result<u64> {
        fetch(image, output, active, |url, fields, remaining| {
            let mut req = self
                .0
                .get_or_init(https::client)
                .get(url.as_str())
                .header("Accept-Encoding", "identity");
            for (name, value) in fields {
                req = req.header(name.as_str(), value.clone());
            }
            // 由下层循环决定哪些头可以带到下一跳，不允许网络库自动转发。
            let config = req.config();
            let config = match &image.route {
                Route::Default => config,
                Route::Direct => config.proxy(None),
                Route::Proxy(p) => config.proxy(Some(p.0.clone())),
            };
            config
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(remaining))
                .build()
                .call()
                .map_err(|_| GalleryError::network().into())
        })
    }
}

fn fetch(
    image: &RemoteImage,
    output: impl Write,
    active: impl Fn() -> bool,
    mut get: impl FnMut(&Url, &Headers, Duration) -> Result<Response<Body>>,
) -> Result<u64> {
    if let Some(asset) = &image.asset {
        let valid = image.validity.as_ref().context("invalid_asset")?;
        valid.check()?;
        return asset.copy_to(output, LIMIT, || active() && valid.current());
    }
    let start = Instant::now();
    let mut url = image.url.as_ref().clone();
    let empty = Headers::new();
    let mut same_origin = true;
    for hop in 0..=MAX_REDIRECTS {
        ensure!(active(), "网络图片已取消");
        if let Some(v) = &image.validity {
            v.check()?;
        }
        let remaining = Duration::from_secs(45)
            .checked_sub(start.elapsed())
            .ok_or_else(GalleryError::network)?;
        let fields = if same_origin {
            image.headers.as_ref()
        } else {
            &empty
        };
        let response = if same_origin
            && let Some(v) = &image.validity
            && let Some(cookie) = v.cookie(&url)?
        {
            let mut scoped = fields.clone();
            scoped.insert("cookie".into(), cookie);
            get(&url, &scoped, remaining)?
        } else {
            get(&url, fields, remaining)?
        };
        if image.validity.as_ref().is_some_and(|v| !v.current()) {
            return Err(GalleryError::Cancelled.into());
        }
        let code = response.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            ensure!(hop < MAX_REDIRECTS, "网络图片重定向次数过多");
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .context("网络图片重定向缺少目标地址")?;
            let next = https::address(location, Some(&url))?;
            // 协议、主机和端口必须都相同。跨源后即使又跳回原站，也不再追加任何自定义头。
            same_origin &= next.origin() == url.origin();
            url = next;
            continue;
        }
        let challenge = response
            .headers()
            .get("cf-mitigated")
            .is_some_and(|v| v == "challenge");
        if code != 200 || challenge {
            let delay = response.headers().get("retry-after").and_then(|v| {
                retry_after_secs(
                    v.to_str().ok()?,
                    time::OffsetDateTime::now_utc().unix_timestamp(),
                )
            });
            if challenge {
                return Err(GalleryError::Failure(GalleryFailure {
                    code: GalleryCode::ChallengeRequired,
                    retry_after_secs: delay,
                    login_available: None,
                })
                .into());
            }
            let retry_after_ms = delay.and_then(|n| n.checked_mul(1000));
            return Err(GalleryError::Http {
                status: code,
                retry_after_ms,
            }
            .into());
        }
        if let Some(mime) = response.body().mime_type() {
            ensure!(
                !mime.eq_ignore_ascii_case("text/html")
                    && !mime.eq_ignore_ascii_case("application/xhtml+xml"),
                "服务器返回了网页而非图片"
            );
        }
        // 不将客户端底层错误原样返回，避免错误链中包含签名 URL 或站点凭据。
        // 无 Content-Type 的图床也可用；文件格式由宿主按真实图片魔数再次验证。
        let size = https::transfer_while(response.into_body(), output, LIMIT, || {
            ensure!(
                active() && image.validity.as_ref().is_none_or(|v| v.current()),
                "网络图片已取消"
            );
            Ok(())
        })
        .map_err(|_| {
            if active() && image.validity.as_ref().is_none_or(|v| v.current()) {
                GalleryError::network()
            } else {
                GalleryError::Cancelled
            }
        })?;
        ensure!(size > 0, "网络图片为空");
        if let Some(v) = &image.validity {
            ensure!(v.current() && active(), "网络图片已取消");
        }
        return Ok(size);
    }
    unreachable!()
}

#[cfg(test)]
mod tests;
