//! 市场的只读请求统一在后台执行。每次操作共享连接池，按实际代理隔离；
//! 重试覆盖整个响应体，断流时绝不把半个 ZIP 交给安装器。
use super::{Duration, HashMap, Instant, proxy, tr};
use std::{
    io::{ErrorKind, Read},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use ureq::{Agent, Error, Proxy};
use url::Url;

#[cfg(test)]
mod tests;

pub(crate) struct Client {
    seconds: u64,
    agents: Mutex<HashMap<Option<Proxy>, Agent>>,
    cancelled: AtomicBool,
    #[cfg(test)]
    local: bool,
}

pub(crate) fn client(seconds: u64) -> Client {
    Client {
        seconds,
        agents: Mutex::default(),
        cancelled: AtomicBool::new(false),
        #[cfg(test)]
        local: false,
    }
}

#[derive(Debug)]
pub(super) enum Failure {
    Status(u16, Option<u64>),
    Request(Error),
    Cancelled,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(code @ (403 | 429), _) => {
                write!(f, "{} (HTTP {code})", tr("GitHub 接口限流或访问受限"))
            }
            Self::Status(code, _) => write!(f, "HTTP {code}"),
            Self::Request(e) => write!(f, "{e}"),
            Self::Cancelled => f.write_str(tr("已取消检查")),
        }
    }
}
impl std::error::Error for Failure {}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Request(e)
    }
}

impl Failure {
    pub(super) fn limited(&self) -> bool {
        matches!(self, Self::Status(403 | 429, _))
    }

    pub(super) fn transient(&self) -> bool {
        match self {
            Self::Status(408 | 500 | 502 | 503 | 504, _) | Self::Status(429, Some(0..=3)) => true,
            Self::Request(Error::Timeout(_) | Error::HostNotFound | Error::ConnectionFailed) => {
                true
            }
            Self::Request(Error::Io(e)) => {
                matches!(
                    e.kind(),
                    ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::NotConnected
                        | ErrorKind::BrokenPipe
                        | ErrorKind::TimedOut
                        | ErrorKind::Interrupted
                        | ErrorKind::UnexpectedEof
                        | ErrorKind::WouldBlock
                        | ErrorKind::ConnectionRefused
                        | ErrorKind::NetworkUnreachable
                        | ErrorKind::HostUnreachable
                ) || matches!(e.raw_os_error(), Some(11002 | -3))
            } // WSATRY_AGAIN / EAI_AGAIN
            Self::Request(Error::Tls(message)) => interrupted_tls(message),
            Self::Request(Error::NativeTls(e)) => interrupted_tls(&e.to_string()),
            _ => false,
        }
    }
}

fn interrupted_tls(message: &str) -> bool {
    // 不反复尝试被系统拒绝的证书、域名或协议版本。Schannel 也可能只给本地化错误码。
    let message = message.to_ascii_lowercase();
    [
        "eof",
        "reset",
        "interrupted",
        "timed out",
        "aborted",
        "closed",
        "0x80090317",
        "10054",
        "10053",
        "10060",
        "中断",
        "重置",
        "超时",
    ]
    .iter()
    .any(|s| message.contains(s))
}

fn retry_after(value: &str) -> Option<u64> {
    use time::{OffsetDateTime, format_description::well_known::Rfc2822};
    let value = value.trim();
    value.parse().ok().or_else(|| {
        let then = OffsetDateTime::parse(value, &Rfc2822).ok()?;
        Some((then.unix_timestamp() - OffsetDateTime::now_utc().unix_timestamp()).max(0) as u64)
    })
}

impl Client {
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(super) fn check(&self) -> Result<(), Failure> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(Failure::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn agent(&self, url: &Url) -> Agent {
        #[cfg(test)]
        if self.local {
            assert_eq!(url.host_str(), Some("127.0.0.1"));
            return Agent::config_builder()
                .proxy(None)
                .http_status_as_error(false)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(2)))
                .build()
                .new_agent();
        }
        let proxy = proxy::resolve(url);
        self.agents
            .lock()
            .unwrap()
            .entry(proxy.clone())
            .or_insert_with(|| {
                Agent::config_builder()
                    .proxy(proxy)
                    .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
                    .https_only(true)
                    .http_status_as_error(false)
                    .max_redirects(0)
                    .timeout_global(Some(Duration::from_secs(self.seconds)))
                    .timeout_resolve(Some(Duration::from_secs(6)))
                    .timeout_connect(Some(Duration::from_secs(6)))
                    .timeout_per_read(Some(Duration::from_secs(6)))
                    .timeout_per_write(Some(Duration::from_secs(6)))
                    .tls_config(
                        ureq::tls::TlsConfig::builder()
                            .provider(ureq::tls::TlsProvider::NativeTls)
                            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                            .build(),
                    )
                    .build()
                    .new_agent()
            })
            .clone()
    }

    pub(super) fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, Failure> {
        self.request(url, Some(limit))
    }

    pub(super) fn head(&self, url: &str) -> Result<(), Failure> {
        self.request(url, None).map(drop)
    }

    fn request(&self, url: &str, limit: Option<u64>) -> Result<Vec<u8>, Failure> {
        let url = Url::parse(url).map_err(|_| Error::BadUri("URL".into()))?;
        for delay in [350, 900] {
            let err = match self.once(url.clone(), limit) {
                Err(err) if err.transient() => err,
                result => return result,
            };
            let wait = match err {
                Failure::Status(429, Some(n)) => Duration::from_secs(n),
                _ => Duration::from_millis(delay),
            };
            let end = Instant::now() + wait;
            while Instant::now() < end {
                self.check()?;
                std::thread::sleep((end - Instant::now()).min(Duration::from_millis(40)));
            }
        }
        self.once(url, limit)
    }

    fn once(&self, mut url: Url, limit: Option<u64>) -> Result<Vec<u8>, Failure> {
        for _ in 0..=3 {
            self.check()?;
            let agent = self.agent(&url);
            self.check()?;
            let mut request = if limit.is_some() {
                agent.get(url.as_str())
            } else {
                agent.head(url.as_str())
            };
            if url.host_str() == Some("api.github.com") {
                request = request.header("Accept", "application/vnd.github+json");
            }
            let response = request.call()?;
            let status = response.status().as_u16();
            // 不能把上一跳 PAC 选出的代理带到另一台主机；也不允许降级到 HTTP。
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                url = response
                    .headers()
                    .get("Location")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| url.join(s).ok())
                    .filter(|u| {
                        u.scheme() == "https" && u.username().is_empty() && u.password().is_none()
                    })
                    .ok_or(Error::RedirectFailed)?;
                continue;
            }
            if status != 200 && !(limit.is_none() && response.status().is_success()) {
                let wait = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(retry_after);
                return Err(Failure::Status(status, wait));
            }
            let Some(limit) = limit else {
                return Ok(Vec::new());
            };
            let length = response
                .headers()
                .get("Content-Length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            if length.is_some_and(|len| len > limit) {
                return Err(Error::BodyExceedsLimit(limit).into());
            }
            let mut body = response
                .into_body()
                .into_with_config()
                .limit(limit)
                .reader();
            let mut bytes = Vec::new();
            let mut buffer = [0; 16384];
            loop {
                self.check()?;
                let n = body.read(&mut buffer).map_err(Error::from)?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buffer[..n]);
            }
            if length.is_some_and(|n| n != bytes.len() as u64) {
                return Err(Error::Io(ErrorKind::UnexpectedEof.into()).into());
            }
            return Ok(bytes);
        }
        Err(Error::TooManyRedirects.into())
    }
}
