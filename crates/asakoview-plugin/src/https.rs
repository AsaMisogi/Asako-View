//! 可信 Rhai 后端的 HTTPS GET。每个插件独立持有延迟创建的连接池，不借浏览器
//! 的登录状态，也不将网络接口注入 HTML 页面。没有网络请求就不读取代理或初始化 TLS。
use anyhow::{Context as _, Result, ensure};
use rhai::{Engine, INT};
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ureq::{
    Agent, Body,
    http::{Uri, uri::Scheme},
};
use url::Url;

const TEXT_LIMIT: u64 = 8 << 20;
const FILE_LIMIT: u64 = 128 << 20;

/// 路由只作用于本次 API 请求或本章图片，绝不修改连接池或进程的默认代理。
/// direct 与省略不同：前者明确直连，后者沿用宿主为插件选择的默认设置。
#[derive(Clone, Default, Eq, PartialEq, Hash)]
pub enum ProxyPlan {
    #[default]
    Default,
    Direct,
    Proxy(ProxyEndpoint),
}

/// 唯一构造路径为 ProxyPlan::parse；不向调用者暴露可带用户名、口令和绕过规则的代理对象。
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct ProxyEndpoint(pub(crate) ureq::Proxy);

impl ProxyEndpoint {
    pub fn scheme(&self) -> &str {
        self.0.uri().scheme_str().unwrap()
    }
    pub fn host(&self) -> &str {
        self.0.host()
    }
    pub fn port(&self) -> u16 {
        self.0.port()
    }
}

impl std::fmt::Debug for ProxyPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Default => "Default",
            Self::Direct => "Direct",
            Self::Proxy(_) => "Proxy(<redacted>)",
        })
    }
}

const INVALID_PROXY: &str = "proxy 应为 direct 或无凭据的 HTTP(S) 代理地址";
impl ProxyPlan {
    pub(crate) fn from_dynamic(value: Option<rhai::Dynamic>) -> Result<Self> {
        let raw = value
            .map(|v| v.into_string().ok().context(INVALID_PROXY))
            .transpose()?;
        Self::parse(raw.as_deref())
    }

    pub fn parse(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Ok(Self::Default);
        };
        const INVALID: &str = INVALID_PROXY;
        if raw == "direct" {
            return Ok(Self::Direct);
        }
        // URL 解析前先拒绝路径、用户信息和空端口，防止解析器将非法配置“修正”为别的地址。
        let (scheme, authority) = raw
            .strip_suffix('/')
            .unwrap_or(raw)
            .split_once("://")
            .context(INVALID)?;
        ensure!(
            raw.len() <= 16 << 10
                && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
                && !authority.is_empty()
                && !authority.contains(['/', '\\', '@', '?', '#', '*'])
                && !authority.ends_with(':'),
            INVALID
        );
        let url = Url::parse(raw).ok().context(INVALID)?;
        // 只交出可安全表达为单个代理端点的规范主机，不接受代理列表或规则分隔符。
        ensure!(valid_host(&url) && url.port() != Some(0), INVALID);
        Ok(Self::Proxy(ProxyEndpoint(
            ureq::Proxy::new(url.as_str()).ok().context(INVALID)?,
        )))
    }

    /// 登录窗按实际目标查询宿主路由（包括环境和 Windows 手动代理的例外）。
    /// 仅给单个 URL 做决定；若同一浏览器环境无法落实各目标的路由，宿主必须拒绝导航。
    /// 不可将含认证信息或不支持的代理降级到直连。
    pub fn for_url(&self, target: &str) -> Result<Self> {
        let url = address(target, None)?;
        if !matches!(self, Self::Default) {
            return Ok(self.clone());
        }
        let Some(p) = default_proxy() else {
            return Ok(Self::Direct);
        };
        if p.is_no_proxy(&url.as_str().parse().ok().context("HTTPS 地址无效")?) {
            return Ok(Self::Direct);
        }
        const UNSUPPORTED: &str = "登录窗口无法应用默认代理";
        ensure!(
            p.username().is_none() && p.password().is_none(),
            UNSUPPORTED
        );
        Self::parse(Some(&p.uri().to_string()))
            .ok()
            .context(UNSUPPORTED)
    }
}

pub(crate) fn valid_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => {
            !host.trim_end_matches('.').is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }
        Some(_) => true,
        None => false,
    }
}

/// API 和在线图片允许携带显式凭据。解析前拒绝 URL 解析器会自动修补的歧义输入，
/// 避免给另一台主机发出请求。仅重定向时传入 base，允许站点给出相对 Location。
pub(crate) fn address(raw: &str, base: Option<&Url>) -> Result<Url> {
    const INVALID: &str = "HTTPS 地址无效";
    ensure!(
        !raw.is_empty()
            && raw.len() <= 16 << 10
            && !raw.contains('\\')
            && !raw.chars().any(char::is_control)
            && raw.trim() == raw,
        INVALID
    );
    let absolute = raw
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    ensure!(absolute || base.is_some(), "需要完整的 HTTPS 地址");
    ensure!(
        !raw.starts_with("///") && !(absolute && raw[8..].starts_with('/')),
        INVALID
    );
    let mut url = Url::options()
        .base_url(base)
        .parse(raw)
        .ok()
        .context(INVALID)?;
    ensure!(
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "仅接受不含账号的 HTTPS 地址"
    );
    url.set_fragment(None);
    Ok(url)
}

// 仅读取用户手动配置的代理，不启用全局 feature 改变更新器或插件市场的网络行为。
// 环境变量优先；按协议分别指定代理时，HTTPS 只认 https= 项，不猜用 HTTP 项。
#[cfg(windows)]
fn system_proxy() -> Option<ureq::Proxy> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let settings = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if settings.get_value::<u32, _>("ProxyEnable").ok()? != 1 {
        return None;
    }
    let server: String = settings.get_value("ProxyServer").ok()?;
    let bypass: String = settings.get_value("ProxyOverride").unwrap_or_default();
    manual_proxy(&server, &bypass)
}
#[cfg(windows)]
fn manual_proxy(server: &str, bypass: &str) -> Option<ureq::Proxy> {
    let authority = if server.contains('=') {
        server
            .split(';')
            .filter_map(|item| item.split_once('='))
            .find(|(scheme, _)| scheme.trim().eq_ignore_ascii_case("https"))?
            .1
            .trim()
    } else {
        server.trim()
    };
    let uri = if authority.contains("://") {
        authority.to_string()
    } else {
        format!("http://{authority}")
    };
    let ProxyPlan::Proxy(ProxyEndpoint(proxy)) = ProxyPlan::parse(Some(&uri)).ok()? else {
        return None;
    };
    let mut config = ureq::Proxy::builder(proxy.protocol())
        .host(proxy.host())
        .port(proxy.port());
    for item in bypass.split(';').filter(|s| !s.trim().is_empty()) {
        let item = item.trim();
        if item.eq_ignore_ascii_case("<local>") {
            config = config
                .no_proxy("localhost")
                .no_proxy("127.0.0.1")
                .no_proxy("::1");
        } else {
            config = config.no_proxy(item);
        }
    }
    config.build().ok()
}

fn default_proxy() -> Option<ureq::Proxy> {
    let env = ureq::Proxy::try_from_env();
    #[cfg(windows)]
    let env = env.or_else(system_proxy);
    env
}

pub(crate) fn client() -> Agent {
    let builder = Agent::config_builder().proxy(default_proxy());
    builder
        .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
        // 除初始地址外，重定向的每一跳也由传输层检查，禁止降级到明文 HTTP。
        .https_only(true)
        .max_redirects(3)
        .timeout_resolve(Some(Duration::from_secs(6)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_read(Some(Duration::from_secs(5)))
        .timeout_per_write(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(12)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

pub(super) fn check(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "脚本已取消");
    Ok(())
}

fn request(agent: &OnceLock<Agent>, url: &str, seconds: u64, cancel: &AtomicBool) -> Result<Body> {
    check(cancel)?;
    let uri: Uri = url.parse().context("需要完整的 HTTPS 地址")?;
    ensure!(
        uri.scheme() == Some(&Scheme::HTTPS)
            && uri
                .authority()
                .is_some_and(|a| !a.host().is_empty() && !a.as_str().contains('@')),
        "仅接受不含账号的 HTTPS 地址"
    );
    let response = agent
        .get_or_init(client)
        .get(uri)
        .header("Accept-Encoding", "identity")
        .config()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .call()?;
    check(cancel)?;
    // 不把部分内容（206）、重定向提示等误存成成功下载。
    ensure!(
        response.status().as_u16() == 200,
        "HTTP {}",
        response.status()
    );
    Ok(response.into_body())
}

/// Content-Length 只用于提前拒绝和终点核对，未知长度也按实际接收字节数限制。
/// 在阻塞读取前后分别检查取消；下载文件从不把整个响应放进内存。
fn transfer(body: Body, output: impl Write, limit: u64, cancel: &AtomicBool) -> Result<u64> {
    transfer_while(body, output, limit, || check(cancel))
}

/// 图集用页面是否仍在显示来判断取消，脚本用调用令牌。二者共用实际字节上限和截断检查。
pub(crate) fn transfer_while(
    body: Body,
    output: impl Write,
    limit: u64,
    active: impl Fn() -> Result<()>,
) -> Result<u64> {
    stream(body, output, limit, active, None)
}

fn stream(
    body: Body,
    mut output: impl Write,
    limit: u64,
    active: impl Fn() -> Result<()>,
    progress: Option<&crate::DownloadProgress>,
) -> Result<u64> {
    let expected = body.content_length();
    ensure!(expected.is_none_or(|n| n <= limit), "响应超过 {limit} 字节");
    let mut reader = body.into_reader();
    let mut buf = [0; 32 << 10];
    let mut total = 0;
    let mut last = std::time::Instant::now();
    loop {
        active()?;
        let n = reader.read(&mut buf)?;
        active()?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= limit, "响应超过 {limit} 字节");
        output.write_all(&buf[..n])?;
        // 限速到每秒十次；小文件只回报提交后的最终值。未知长度以 null 传给页面。
        if let Some(report) = progress
            && last.elapsed() >= Duration::from_millis(100)
            && expected != Some(total)
        {
            report(total, expected);
            last = std::time::Instant::now();
        }
    }
    ensure!(expected.is_none_or(|n| n == total), "响应不完整");
    Ok(total)
}

pub(super) fn text(body: Body, cancel: &AtomicBool) -> Result<String> {
    let mut bytes = Vec::new();
    transfer(body, &mut bytes, TEXT_LIMIT, cancel)?;
    String::from_utf8(bytes).context("响应不是 UTF-8 文本")
}

pub(super) fn save(
    body: Body,
    target: &Path,
    cancel: &AtomicBool,
    progress: Option<&crate::DownloadProgress>,
) -> Result<INT> {
    let dir = target.parent().context("无效的下载路径")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let size = stream(body, &mut tmp, FILE_LIMIT, || check(cancel), progress)?;
    tmp.as_file().sync_all()?;
    check(cancel)?;
    // 同目录提交且不覆盖，避免下载期间恰好出现同名文件。任何错误都由临时文件
    // 自身清理，不通过目标路径删除，从而不碰其他程序写入的文件。
    tmp.persist_noclobber(target).map_err(|e| e.error)?;
    if let Some(report) = progress {
        report(size, Some(size));
    }
    Ok(size as INT)
}

pub(super) fn register(
    engine: &mut Engine,
    cancel: Arc<AtomicBool>,
    agent: Arc<OnceLock<Agent>>,
    progress: Option<crate::DownloadProgress>,
) {
    let pool = agent.clone();
    let token = cancel.clone();
    engine.register_fn("https_get", move |url: &str| {
        request(&pool, url, 30, &token)
            .and_then(|body| text(body, &token))
            .map_err(super::error)
    });
    engine.register_fn("https_download", move |url: &str, path: &str| {
        let target = Path::new(path);
        let download = || {
            check(&cancel)?;
            ensure!(!target.try_exists()?, "下载目标已存在");
            save(
                request(&agent, url, 120, &cancel)?,
                target,
                &cancel,
                progress.as_ref(),
            )
        };
        download().map_err(super::error)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn proxy_plans_are_strict_redacted_and_do_not_fall_back() -> Result<()> {
        assert_eq!(ProxyPlan::parse(None)?, ProxyPlan::Default);
        assert_eq!(ProxyPlan::parse(Some("direct"))?, ProxyPlan::Direct);
        for (raw, scheme, host, port) in [
            ("https://SECRET.test/", "https", "secret.test", 443),
            ("http://[::1]:9000", "http", "[::1]", 9000),
            ("http://localhost", "http", "localhost", 80),
        ] {
            let plan = ProxyPlan::parse(Some(raw))?;
            let ProxyPlan::Proxy(p) = &plan else { panic!() };
            assert_eq!((p.scheme(), p.host(), p.port()), (scheme, host, port));
            assert_eq!(plan.for_url("https://site.test/")?, plan);
            assert_eq!(format!("{plan:?}"), "Proxy(<redacted>)");
        }
        for bad in [
            "",
            "direct ",
            "https://@secret",
            "socks://secret",
            "https://secret:0",
            "http://secret:",
            "http://secret:99999",
            "http://secret#",
            "http://secret//",
            "http://secret/..",
            "http://secret?x",
            "http://secret;direct",
            "http://*.secret",
            "http://%2A.secret",
            "http://a:b@secret",
        ] {
            assert!(
                !ProxyPlan::parse(Some(bad))
                    .unwrap_err()
                    .to_string()
                    .contains("secret")
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_requests_without_starting_network() -> Result<()> {
        let agent = OnceLock::new();
        let cancel = AtomicBool::new(false);
        for url in [
            "http://example.invalid",
            "file:///x",
            "https://u@example.invalid",
            "missing",
        ] {
            assert!(request(&agent, url, 1, &cancel).is_err());
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(request(&agent, "https://example.invalid", 1, &cancel).is_err());
        assert!(agent.get().is_none());
        let mut engine = Engine::new();
        super::register(&mut engine, Arc::default(), Arc::default(), None);
        let error = engine
            .eval::<String>(r#"https_get("http://example.invalid")"#)
            .unwrap_err();
        assert!(error.to_string().contains("HTTPS"));
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("existing");
        fs::write(&target, "原文")?;
        let mut scope = rhai::Scope::new();
        scope.push("path", target.display().to_string());
        let error = engine
            .eval_with_scope::<INT>(
                &mut scope,
                r#"https_download("https://example.invalid", path)"#,
            )
            .unwrap_err();
        assert!(error.to_string().contains("已存在"));
        assert_eq!(fs::read_to_string(target)?, "原文");
        Ok(())
    }

    #[test]
    fn bounds_even_unknown_or_incorrect_lengths() -> Result<()> {
        let cancel = AtomicBool::new(false);
        assert_eq!(text(Body::builder().data("文本"), &cancel)?, "文本");
        assert!(text(Body::builder().data([0xff]), &cancel).is_err());
        assert_eq!(
            transfer(Body::builder().data("1234"), io::sink(), 4, &cancel)?,
            4
        );
        for body in [
            Body::builder().data("12345"),
            Body::builder().reader(io::repeat(1)),
            Body::builder().limit(4).data("12"),
        ] {
            assert!(transfer(body, io::sink(), 4, &cancel).is_err());
        }
        Ok(())
    }

    #[test]
    fn publishes_only_complete_new_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("插画.bin");
        let cancel = Arc::new(AtomicBool::new(false));
        // 在第一段数据已经落入临时文件后分别模拟断线和取消。
        struct Stop(Option<Arc<AtomicBool>>);
        impl Read for Stop {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if let Some(token) = &self.0 {
                    token.store(true, Ordering::Relaxed);
                    Ok(0)
                } else {
                    Err(io::Error::other("断线"))
                }
            }
        }
        for stop in [Stop(None), Stop(Some(cancel.clone()))] {
            let body = Body::builder().reader(io::Cursor::new([1, 2]).chain(stop));
            assert!(save(body, &target, &cancel, None).is_err());
            assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        }
        cancel.store(false, Ordering::Relaxed);
        let data = [0, 255, 128];
        assert_eq!(save(Body::builder().data(data), &target, &cancel, None)?, 3);
        // 即使调用前的存在性检查已经通过，最终的提交也不能覆盖同名文件。
        assert!(save(Body::builder().data([3]), &target, &cancel, None).is_err());
        assert_eq!(fs::read(&target)?, data);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
    #[cfg(windows)]
    #[test]
    fn windows_proxy_for_https_only() {
        let p = manual_proxy("http=wrong:80;https=localhost:7890", "*.internal;<local>").unwrap();
        assert_eq!((p.host(), p.port()), ("localhost", 7890));
        assert!(p.is_no_proxy(&"https://test.internal/".parse().unwrap()));
        assert!(manual_proxy("http=wrong:80", "").is_none());
    }
}
