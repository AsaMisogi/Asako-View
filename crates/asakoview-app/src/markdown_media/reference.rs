//! 路径、URI 和锚点只在入口拆一次。尤其不能先解码 %23 再找 #，也不能把 D: 当协议。
use super::*;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use std::{
    io::{BufRead, BufReader, Seek, Write},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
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

/// 上限按实际读出的字节计算，不能只相信 Content-Length 或文件元数据。
pub(super) const RESOURCE: u64 = 32 << 20;
pub(super) const DOCUMENT: u64 = 128 << 20;

/// 同一文件的分栏、编辑重排、主题切换和重试共用一个计数器。关书后随快照和
/// 最后一个任务释放；不在进程全局按路径累计，避免一本书耗尽另一本的预算。
#[derive(Clone, Debug)]
pub struct MediaEpoch {
    id: u64,
    remaining: Arc<AtomicU64>,
}
impl Default for MediaEpoch {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            remaining: Arc::new(AtomicU64::new(DOCUMENT)),
        }
    }
}
impl MediaEpoch {
    #[cfg(test)]
    pub(super) fn remaining(&self) -> u64 {
        self.remaining.load(Ordering::Relaxed)
    }
    pub fn id(&self) -> u64 {
        self.id
    }
}
// 预算余额不参与相等性和哈希，否则进行中的下载会令缓存键失效。
impl PartialEq for MediaEpoch {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for MediaEpoch {}
impl std::hash::Hash for MediaEpoch {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// 同时限制单个资源和共享总量。最多多探测一字节区分“恰好用完”和“超限”；
/// 两个工作线程必须先原子扣账再写入，半途取消、断流和超限也不返还已下载字节。
fn copy_bounded(
    mut input: impl Read,
    mut output: impl Write,
    remaining: &AtomicU64,
    cancel: &Cancel,
) -> Result<()> {
    let mut left = RESOURCE;
    let mut buf = [0; 64 * 1024];
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        let allowed = left.min(remaining.load(Ordering::Relaxed));
        let limit = buf.len().min(allowed as usize + 1);
        let n = input.read(&mut buf[..limit])?;
        if n == 0 {
            return Ok(());
        }
        let bytes = n as u64;
        let before = remaining.update(Ordering::Relaxed, Ordering::Relaxed, |balance| {
            balance.saturating_sub(bytes)
        });
        ensure!(bytes <= before, "媒体累计读取超过 128 MiB");
        ensure!(bytes <= left, "单个媒体资源超过 32 MiB");
        left -= bytes;
        output.write_all(&buf[..n])?;
    }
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
    fn get(&self, url: &Url, epoch: &MediaEpoch, cancel: &Cancel) -> Result<Arc<Download>> {
        if let Some((_, hit)) = self.files.lock().unwrap().iter().find(|(u, _)| u == url) {
            return Ok(hit.clone());
        }
        // 下载缓存命中无需再次占用网络额度，尤其不能让缩放或动画循环反复扣账。
        ensure!(
            epoch.remaining.load(Ordering::Relaxed) != 0,
            "文档媒体下载已达 128 MiB"
        );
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
        if let Some(size) = response.body().content_length() {
            ensure!(size <= RESOURCE, "单个媒体资源超过 32 MiB");
            ensure!(
                size <= epoch.remaining.load(Ordering::Relaxed),
                "文档媒体下载将超过 128 MiB"
            );
        }
        let base = Url::parse(&response.get_uri().to_string())?;
        if self.dir.get().is_none() {
            let _ = self
                .dir
                .set(tempfile::Builder::new().prefix("asako-md-").tempdir()?);
        }
        let mut file = tempfile::NamedTempFile::new_in(self.dir.get().unwrap().path())?;
        // 未完整写入的 NamedTempFile 只由栈持有；失败自动清理，绝不插入缓存。
        copy_bounded(
            response.body_mut().as_reader(),
            &mut file,
            &epoch.remaining,
            cancel,
        )?;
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
    pub fn load(r: &Reference, net: &Network, epoch: &MediaEpoch, cancel: &Cancel) -> Result<Self> {
        Ok(match r {
            Reference::File(p) | Reference::Embedded(p) => Self::Local(p.clone()),
            Reference::Http(url) => Self::Cached(net.get(url, epoch, cancel)?),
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
    pub fn child(
        &self,
        href: &str,
        net: &Network,
        epoch: &MediaEpoch,
        cancel: &Cancel,
        children: &AtomicU64,
    ) -> Option<Arc<Vec<u8>>> {
        if cancel.load(Ordering::Relaxed) || children.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let r = match self {
            Self::Cached(d) => resolve(None, d.base.join(href).ok()?.as_str()).0,
            Self::Local(p) => resolve(Some(p), href).0,
            Self::Memory(_) => resolve(None, href).0,
        };
        // 下载已在 get 内扣账。这里另限本次 SVG 光栅化持有的子图总量，
        // 包括本地文件和重复命中的缓存，避免同一个 href 被复制成海量 Vec。
        let input = Input::load(&r, net, epoch, cancel).ok()?;
        let mut bytes = Vec::new();
        copy_bounded(input.reader().ok()?, &mut bytes, children, cancel).ok()?;
        Some(Arc::new(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{repeat, sink};

    #[test]
    fn exact_boundary_and_unbounded_stream() {
        let epoch = MediaEpoch::default();
        let cancel = Cancel::default();
        // 不分配 128 MiB 测试样本。四次刚好达到实际文档上限，第五次必须拒绝。
        for _ in 0..4 {
            copy_bounded(repeat(0).take(RESOURCE), sink(), &epoch.remaining, &cancel).unwrap();
        }
        assert_eq!(epoch.remaining(), 0);
        assert!(copy_bounded(repeat(0), sink(), &epoch.remaining, &cancel).is_err());
        let next = MediaEpoch::default();
        let err = copy_bounded(repeat(1), sink(), &next.remaining, &cancel).unwrap_err();
        assert!(err.to_string().contains("32 MiB"));
        assert_eq!(next.remaining(), DOCUMENT - RESOURCE - 1);
    }

    #[test]
    fn two_workers_share_one_document() {
        let epoch = MediaEpoch::default();
        epoch.remaining.store(8, Ordering::Relaxed);
        let jobs = [epoch.clone(), epoch.clone()].map(|copy| {
            std::thread::spawn(move || {
                copy_bounded(&b"123456"[..], sink(), &copy.remaining, &Cancel::default()).is_ok()
            })
        });
        assert_eq!(
            jobs.into_iter()
                .filter_map(|job| job.join().unwrap().then_some(()))
                .count(),
            1
        );
        assert_eq!(epoch.remaining(), 0);
    }

    #[test]
    fn rejected_http_bodies_never_enter_cache() -> Result<()> {
        // 同时验证超大声明长度及无 Content-Length 的分块响应；不能靠响应头单独防守。
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/image", listener.local_addr()?))?;
        let server = std::thread::spawn(move || -> Result<()> {
            for body in [
                "Content-Length: 33554433\r\n\r\n",
                "Transfer-Encoding: chunked\r\n\r\n4\r\n1234\r\n4\r\n5678\r\n0\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept()?;
                let mut req = BufReader::new(&stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    ensure!(req.read_line(&mut headers)? != 0);
                }
                let response = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{body}");
                stream.write_all(response.as_bytes())?;
            }
            Ok(())
        });
        let net = Network::default();
        let epoch = MediaEpoch::default();
        let cancel = Cancel::default();
        assert!(net.get(&url, &epoch, &cancel).is_err());
        assert_eq!(epoch.remaining(), DOCUMENT);
        epoch.remaining.store(7, Ordering::Relaxed);
        assert!(net.get(&url, &epoch, &cancel).is_err());
        assert_eq!(epoch.remaining(), 0);
        assert!(net.files.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_dir(net.dir.get().unwrap().path())?.count(), 0);
        server.join().unwrap()
    }

    #[test]
    fn local_children_also_share_an_expansion_limit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let svg = Input::Local(root.path().join("parent.svg"));
        std::fs::write(root.path().join("child.svg"), "abc")?;
        let epoch = MediaEpoch::default();
        let children = AtomicU64::new(5);
        let load = || {
            svg.child(
                "child.svg",
                &Network::default(),
                &epoch,
                &Cancel::default(),
                &children,
            )
        };
        assert_eq!(load().unwrap().as_slice(), b"abc");
        assert!(load().is_none());
        assert_eq!(epoch.remaining(), DOCUMENT);
        Ok(())
    }
}
