//! 路径、URI 和锚点只在入口拆一次。尤其不能先解码 %23 再找 #，也不能把 D: 当协议。
use super::*;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use std::{
    io::{BufRead, BufReader, Seek, Write},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use ureq::ResponseExt;
use url::Url;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Reference {
    File(PathBuf),
    /// 由原生电子书提取的单张图片，不允许 SVG 再引用本地文件或网络。
    Embedded(PathBuf),
    Http(Url),
    Data(Arc<str>),
    Protocol(String),
    Anchor,
}

pub fn resolve(doc: Option<&Path>, raw: &str) -> (Reference, Option<String>) {
    let raw = raw.trim();
    let (path, fragment) = raw.split_once('#').map_or((raw, None), |(p, f)| {
        (
            p,
            Some(
                percent_encoding::percent_decode_str(f)
                    .decode_utf8_lossy()
                    .into_owned(),
            ),
        )
    });
    let target = if path.is_empty() {
        Reference::Anchor
    } else if path
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
    {
        Reference::Data(path.into())
    } else if path.as_bytes().get(1) != Some(&b':')
        && let Ok(mut url) = Url::parse(raw)
    {
        match url.scheme() {
            "file" => url
                .to_file_path()
                .map(Reference::File)
                .unwrap_or_else(|_| Reference::Protocol(raw.into())),
            "https" | "http" => {
                url.set_fragment(None);
                Reference::Http(url)
            }
            _ => Reference::Protocol(raw.to_owned()),
        }
    } else {
        let decoded = percent_encoding::percent_decode_str(path.split('?').next().unwrap())
            .decode_utf8_lossy();
        let root = doc.and_then(Path::parent).unwrap_or(Path::new(""));
        Reference::File(root.join(decoded.as_ref()))
    };
    (target, fragment)
}

/// HTTP 只在后台读取；命中时直接重新打开压缩文件，动图循环不重新请求网络。
/// 临时文件随最后一个解码器/缓存引用释放，不把带签名的 URL 作为文件名。
pub(super) struct Download {
    file: tempfile::NamedTempFile,
    base: Url,
}
#[derive(Default)]
pub(super) struct Network {
    agent: OnceLock<ureq::Agent>,
    dir: OnceLock<tempfile::TempDir>,
    files: Mutex<std::collections::VecDeque<(Url, Arc<Download>)>>,
}
pub(super) type Cancel = Arc<AtomicBool>;
impl Network {
    pub fn forget(&self, url: &Url) {
        self.files.lock().unwrap().retain(|(u, _)| u != url);
    }
    fn get(&self, url: &Url, cancel: &Cancel) -> Result<Arc<Download>> {
        if let Some((_, hit)) = self.files.lock().unwrap().iter().find(|(u, _)| u == url) {
            return Ok(hit.clone());
        }
        let agent = self.agent.get_or_init(|| {
            ureq::Agent::config_builder()
                .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
                .max_redirects(10)
                .timeout_connect(Some(Duration::from_secs(8)))
                .timeout_recv_response(Some(Duration::from_secs(15)))
                .timeout_recv_body(Some(Duration::from_secs(30)))
                .tls_config(
                    ureq::tls::TlsConfig::builder()
                        .provider(ureq::tls::TlsProvider::NativeTls)
                        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                        .build(),
                )
                .build()
                .new_agent()
        });
        let mut response = agent.get(url.as_str()).call()?;
        ensure!(response.status().is_success(), "HTTP {}", response.status());
        let base = Url::parse(&response.get_uri().to_string())?;
        if self.dir.get().is_none() {
            let _ = self
                .dir
                .set(tempfile::Builder::new().prefix("asako-md-").tempdir()?);
        }
        let mut file = tempfile::NamedTempFile::new_in(self.dir.get().unwrap().path())?;
        let mut reader = response.body_mut().as_reader();
        let mut buf = [0; 65536];
        loop {
            ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
        }
        let value = Arc::new(Download { file, base });
        let mut files = self.files.lock().unwrap();
        files.push_back((url.clone(), value.clone()));
        if files.len() > 128 {
            files.pop_front();
        }
        Ok(value)
    }
}

pub(super) enum Input {
    Local(PathBuf),
    Cached(Arc<Download>),
    Memory(Arc<[u8]>),
}
pub(super) trait Reader: BufRead + Seek {}
impl<T: BufRead + Seek> Reader for T {}
impl Input {
    pub fn load(r: &Reference, net: &Network, cancel: &Cancel) -> Result<Self> {
        Ok(match r {
            Reference::File(p) | Reference::Embedded(p) => Self::Local(p.clone()),
            Reference::Http(url) => Self::Cached(net.get(url, cancel)?),
            Reference::Data(data) => {
                let (meta, payload) = data
                    .split_once(',')
                    .ok_or_else(|| anyhow::anyhow!("data URI"))?;
                let bytes = percent_encoding::percent_decode_str(payload).collect::<Vec<_>>();
                let bytes = if meta
                    .rsplit(';')
                    .next()
                    .unwrap()
                    .eq_ignore_ascii_case("base64")
                {
                    BASE64_STANDARD.decode(
                        bytes
                            .into_iter()
                            .filter(|b| !b.is_ascii_whitespace())
                            .collect::<Vec<_>>(),
                    )?
                } else {
                    bytes
                };
                Self::Memory(bytes.into())
            }
            _ => anyhow::bail!(tr("插图暂不可用")),
        })
    }
    pub fn reader(&self) -> Result<Box<dyn Reader>> {
        Ok(match self {
            Self::Local(p) => Box::new(BufReader::new(std::fs::File::open(p)?)),
            Self::Cached(d) => Box::new(BufReader::new(d.file.reopen()?)),
            Self::Memory(bytes) => Box::new(Cursor::new(bytes.clone())),
        })
    }
    /// 相对地址以跳转后的 SVG 地址为基准；磁盘 SVG 则相对其真实文档路径。
    pub fn child(&self, href: &str, net: &Network, cancel: &Cancel) -> Option<Arc<Vec<u8>>> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let r = match self {
            Self::Cached(d) => resolve(None, d.base.join(href).ok()?.as_str()).0,
            Self::Local(p) => resolve(Some(p), href).0,
            Self::Memory(_) => resolve(None, href).0,
        };
        let mut bytes = Vec::new();
        Input::load(&r, net, cancel)
            .ok()?
            .reader()
            .ok()?
            .read_to_end(&mut bytes)
            .ok()?;
        Some(Arc::new(bytes))
    }
}
