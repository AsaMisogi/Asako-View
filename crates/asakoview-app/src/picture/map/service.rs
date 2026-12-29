//! 图片详情独享两条后台线程。只排入当前视口和用户打开的这一处地名，
//! 磁盘 I/O、代理解析、TLS、图片解码均不进入 UI 或图片解码队列。
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const WEEK: u64 = 7 * 86400;
const LIMIT: u64 = 1 << 20;
static CACHE_LOCK: Mutex<()> = Mutex::new(());
static GENERATION: AtomicU64 = AtomicU64::new(0);
static LAST_PLACE: Mutex<Option<Instant>> = Mutex::new(None);
static HTTP: LazyLock<market::net::Client> = LazyLock::new(|| market::net::client(10));
pub(super) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}
fn directory() -> Option<PathBuf> {
    // 禁止空值或相对路径退化为工作目录（可能正是照片目录）。
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join("AsakoView").join("map-cache"))
}
pub(super) fn clear() -> bool {
    let _guard = CACHE_LOCK.lock().unwrap();
    GENERATION.fetch_add(1, Ordering::AcqRel);
    let Some(dir) = directory() else { return false };
    match fs::remove_dir_all(dir) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Tile(u8, i32, i32),
    // 键按千分之一度分格，不持久化原图路径、精确坐标或请求 URL。
    Place(i32, i32, usize),
}
impl Key {
    pub(super) fn place(g: &Location) -> Self {
        Self::Place(
            (g.lat * 1000.).round() as i32,
            (g.lon * 1000.).round() as i32,
            i18n::column(),
        )
    }
    fn name(self) -> String {
        match self {
            Self::Tile(z, x, y) => format!("tile-{z}-{x}-{y}"),
            Self::Place(lat, lon, col) => format!("place-{col}-{lat}-{lon}"),
        }
    }
    fn url(self) -> String {
        match self {
            Self::Tile(z, x, y) => format!("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
            Self::Place(lat, lon, _) => format!(
                "https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={:.3}&lon={:.3}&zoom=14&addressdetails=1",
                lat as f64 / 1000.,
                lon as f64 / 1000.
            ),
        }
    }
    fn decode(self, bytes: &[u8]) -> Option<Data> {
        match self {
            Self::Tile(..) => {
                let mut reader = image::ImageReader::with_format(
                    std::io::Cursor::new(bytes),
                    image::ImageFormat::Png,
                );
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(256);
                limits.max_image_height = Some(256);
                limits.max_alloc = Some(4 << 20);
                reader.limits(limits);
                let img = reader.decode().ok()?.into_rgba8();
                if img.dimensions() != (256, 256) {
                    return None;
                }
                Some(Data::Tile(raster::texture(img)))
            }
            Self::Place(..) => {
                let json: serde_json::Value = serde_json::from_slice(bytes).ok()?;
                let address = json.get("address")?;
                let mut names = Vec::new();
                for keys in [
                    &["city", "town", "village", "municipality", "state"][..],
                    &["city_district", "district", "county", "suburb"][..],
                    &[
                        "attraction",
                        "tourism",
                        "amenity",
                        "road",
                        "neighbourhood",
                        "quarter",
                    ][..],
                ] {
                    if let Some(s) = keys.iter().find_map(|k| address.get(*k)?.as_str())
                        && !s.is_empty()
                        && !names.contains(&s)
                    {
                        names.push(s);
                    }
                }
                if names.is_empty() {
                    names.push(json.get("display_name")?.as_str()?);
                }
                Some(Data::Place(names.join(" · ").chars().take(120).collect()))
            }
        }
    }
}

pub(super) enum Data {
    Tile(Arc<RenderImage>),
    Place(String),
}
#[derive(Default, Serialize, Deserialize)]
struct Headers {
    etag: Option<String>,
    modified: Option<String>,
    until: u64,
}
struct Response {
    headers: Headers,
    body: Option<Vec<u8>>,
    no_store: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn request(key: Key, old: &Headers, active: &dyn Fn() -> bool) -> Option<Response> {
    let url = url::Url::parse(&key.url()).ok()?;
    let agent = HTTP.agent(&url);
    let mut req = agent.get(url.as_str());
    if let Some(etag) = &old.etag {
        req = req.header("If-None-Match", etag);
    }
    if let Some(date) = &old.modified {
        req = req.header("If-Modified-Since", date);
    }
    // 在实际发送前限速，复查取消信号；不同窗口也不能各自领取一个配额。
    let mut gate = None;
    if let Key::Place(_, _, col) = key {
        req = req.header("Accept-Language", ["zh-CN", "zh-TW", "en", "ja"][col]);
        let last = LAST_PLACE.lock().unwrap();
        if let Some(t) = *last {
            std::thread::sleep(Duration::from_millis(1100).saturating_sub(t.elapsed()));
        }
        gate = Some(last);
    }
    if !active() {
        return None;
    }
    if let Some(mut last) = gate {
        *last = Some(Instant::now());
    }
    // 禁止把携带坐标的 URL 或 ureq 错误对象交给普通日志/提示。
    let mut res = req.call().ok()?;
    let header = |name: &str| res.headers().get(name)?.to_str().ok().map(str::to_owned);
    let controls = header("cache-control")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let flags = || controls.split(',').map(str::trim);
    let no_store = flags().any(|s| s == "no-store");
    let age = header("age")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let max_age = flags().find_map(|s| {
        s.strip_prefix("max-age=")?
            .trim_matches('"')
            .parse::<u64>()
            .ok()
    });
    // 服务端显式缓存指令优先；没有有效期时保鲜七天。过期条目仍可条件验证和离线展示。
    let expires = header("expires")
        .and_then(|s| {
            time::OffsetDateTime::parse(&s, &time::format_description::well_known::Rfc2822).ok()
        })
        .map(|t| t.unix_timestamp().max(0) as u64);
    let until = if flags().any(|s| s == "no-cache") {
        0
    } else if let Some(ttl) = max_age {
        now().saturating_add(ttl.saturating_sub(age))
    } else {
        expires.unwrap_or_else(|| now() + WEEK)
    };
    let unchanged = res.status().as_u16() == 304;
    let headers = Headers {
        etag: header("etag").or_else(|| unchanged.then(|| old.etag.clone()).flatten()),
        modified: header("last-modified")
            .or_else(|| unchanged.then(|| old.modified.clone()).flatten()),
        until,
    };
    let body = match res.status().as_u16() {
        304 => None,
        200 => Some(
            res.body_mut()
                .with_config()
                .limit(LIMIT)
                .read_to_vec()
                .ok()?,
        ),
        _ => return None,
    };
    Some(Response {
        headers,
        body,
        no_store,
    })
}

fn load(path: &Path) -> Option<(Headers, Vec<u8>)> {
    if fs::metadata(path).ok()?.len() > LIMIT + 16384 {
        return None;
    }
    let raw = fs::read(path).ok()?;
    let n = raw.iter().position(|&c| c == b'\n')?;
    Some((serde_json::from_slice(&raw[..n]).ok()?, raw[n + 1..].into()))
}
fn save(path: &Path, headers: &Headers, body: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    // 头和正文一次原子替换，断电不会把新版 ETag 贴到旧图上。
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, headers)?;
    temp.write_all(b"\n")?;
    temp.write_all(body)?;
    temp.persist(path)?;
    Ok(())
}
use std::io;
fn fetch(
    key: Key,
    dir: Option<&Path>,
    active: impl Fn() -> bool,
    send: impl FnOnce(&Headers) -> Option<Response>,
) -> Option<Data> {
    if !active() {
        return None;
    }
    let path = dir.map(|d| d.join(key.name()));
    let cached = path.as_deref().and_then(load);
    let (mut old, bytes) = cached.unwrap_or_default();
    let decoded = key.decode(&bytes);
    if decoded.is_none() {
        old = Headers::default();
    }
    if old.until > now() {
        return decoded;
    }
    if !active() {
        return None;
    }
    let Some(reply) = send(&old) else {
        return decoded;
    };
    let (body, data) = if let Some(v) = reply.body {
        let Some(data) = key.decode(&v) else {
            return decoded;
        };
        (v, data)
    } else {
        (bytes, decoded?)
    };
    if let Some(path) = path {
        let _guard = CACHE_LOCK.lock().unwrap();
        if active() {
            if reply.no_store {
                let _ = fs::remove_file(path);
            } else {
                let _ = save(&path, &reply.headers, &body);
            }
        }
    }
    Some(data)
}

struct Job {
    key: Key,
    epoch: u64,
    reply: async_channel::Sender<Option<Data>>,
    live: Arc<AtomicBool>,
}
impl Job {
    fn run(self) {
        let active = || {
            self.live.load(Ordering::Acquire)
                && self.epoch == generation()
                && !self.reply.is_closed()
        };
        if !active() {
            return;
        }
        if cfg!(test) {
            // 真窗测试只使用自制色块，决不把夹具坐标发往公网或读写用户缓存。
            let data = match self.key {
                Key::Tile(_, x, y) => Data::Tile(raster::texture(image::RgbaImage::from_pixel(
                    256,
                    256,
                    image::Rgba([193, 220 + (x % 2) as u8 * 15, 214 + (y % 2) as u8 * 15, 255]),
                ))),
                Key::Place(..) => Data::Place("测试城市 · 东区 · 湖畔路".into()),
            };
            let _ = self.reply.try_send(Some(data));
            return;
        }

        let result = fetch(self.key, directory().as_deref(), active, |h| {
            request(self.key, h, &active)
        });
        let _ = self.reply.try_send(result);
    }
}
static POOL: LazyLock<async_channel::Sender<Job>> = LazyLock::new(|| {
    let (tx, rx) = async_channel::bounded::<Job>(32);
    for i in 0..2 {
        let rx = rx.clone();
        let _ = std::thread::Builder::new()
            .name(format!("osm-{i}"))
            .spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    job.run();
                }
            });
    }
    tx
});
pub(super) struct Ticket(Arc<AtomicBool>);
impl Ticket {
    pub(super) fn identity(&self) -> std::sync::Weak<AtomicBool> {
        Arc::downgrade(&self.0)
    }
    pub(super) fn matches(&self, w: &std::sync::Weak<AtomicBool>) -> bool {
        w.ptr_eq(&self.identity())
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
pub(super) fn submit(
    key: Key,
    epoch: u64,
) -> Option<(Ticket, async_channel::Receiver<Option<Data>>)> {
    let (reply, rx) = async_channel::bounded(1);
    let live = Arc::new(AtomicBool::new(true));
    POOL.try_send(Job {
        key,
        epoch,
        reply,
        live: live.clone(),
    })
    .ok()?;
    Some((Ticket(live), rx))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mock_tile_validation_304_place_and_revocation() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = Some(temp.path());
        let tile = Key::Tile(15, 101, 501);
        let place = Key::Place(22500, 113800, 0);
        let mock = |body, until| {
            Some(Response {
                headers: Headers {
                    until,
                    etag: Some("tag".into()),
                    modified: Some("date".into()),
                },
                body,
                no_store: false,
            })
        };
        let offline = |_: &Headers| panic!("关闭授权或已缓存时不得联网");
        assert!(fetch(place, dir, || false, offline).is_none());
        assert!(fetch(tile, dir, || false, offline).is_none());
        assert_eq!(temp.path().read_dir()?.count(), 0);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(256, 256).write_to(&mut png, image::ImageFormat::Png)?;
        assert!(matches!(
            fetch(tile, dir, || true, |_| mock(Some(png.into_inner()), 0)),
            Some(Data::Tile(_))
        ));
        assert!(matches!(
            fetch(tile, dir, || true, |_| None),
            Some(Data::Tile(_))
        ));
        assert!(matches!(
            fetch(
                tile,
                dir,
                || true,
                |h| {
                    assert_eq!(h.etag.as_deref(), Some("tag"));
                    assert_eq!(h.modified.as_deref(), Some("date"));
                    mock(None, now() + WEEK)
                }
            ),
            Some(Data::Tile(_))
        ));
        assert!(matches!(
            fetch(tile, dir, || true, offline),
            Some(Data::Tile(_))
        ));
        let json = br#"{"address":{"city":"City","county":"County","road":"Street"}}"#.to_vec();
        assert!(matches!(
            fetch(place, dir, || true, |_| mock(Some(json), now() + WEEK)),
            Some(Data::Place(_))
        ));
        assert!(
            matches!(fetch(place,dir,||true,offline),Some(Data::Place(s)) if s=="City · County · Street")
        );
        Ok(())
    }
}
