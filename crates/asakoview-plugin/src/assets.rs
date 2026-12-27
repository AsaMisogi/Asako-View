//! 私有资源只让页面持有登记号。根由宿主 Context 提供，不能从 WebMessage、
//! 图集或 Rhai 参数指定。登记时校验一次，实际读取仍检查同一个句柄和版本。
use crate::{ByteChunk, FileRevision, SessionEpoch, host};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fmt,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PrivateAsset {
    root: PathBuf,
    relative: PathBuf,
    activation: SessionEpoch,
    // 独立 readAsset 不借用登录态；动态图集拿到的副本额外绑定解析时的账号。
    pub(crate) session: Option<SessionEpoch>,
    revision: FileRevision,
}
impl fmt::Debug for PrivateAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateAsset(<redacted>)")
    }
}

#[cfg(windows)]
fn verify_handle(file: &File, canonical: &Path) -> Result<()> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut buf = vec![0u16; 32768];
    // SAFETY: 句柄借用贯穿调用；系统只写入给定长度的缓冲区和栈上结构。
    let n = unsafe {
        ensure!(
            GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0
                && info.nNumberOfLinks == 1,
            "invalid_asset"
        );
        GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
            as usize
    };
    ensure!(
        n > 0 && n < buf.len() && Path::new(&std::ffi::OsString::from_wide(&buf[..n])) == canonical,
        "invalid_asset"
    );
    Ok(())
}

#[cfg(unix)]
fn verify_handle(file: &File, canonical: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    let expected = fs::symlink_metadata(canonical)?;
    ensure!(
        meta.nlink() == 1 && meta.dev() == expected.dev() && meta.ino() == expected.ino(),
        "invalid_asset"
    );
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        ensure!(
            fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? == canonical,
            "invalid_asset"
        );
    }
    Ok(())
}

fn checked_open(root: &Path, relative: &Path) -> Result<File> {
    ensure!(
        root.is_absolute()
            && root.file_name().is_some()
            && !root
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "invalid_asset"
    );
    let text = relative.to_str().context("invalid_asset")?;
    // 同时拒绝两种分隔符下的上跳、Windows ADS、设备路径、宿主会话密文。
    ensure!(
        text.split(['/', '\\']).all(|s| !s.is_empty()
            && !s.ends_with(['.', ' '])
            && !s.contains(':')
            && !s.chars().any(char::is_control)
            && !s.to_ascii_lowercase().starts_with(".asako-session-"))
            && relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "invalid_asset"
    );
    let path = root.join(relative);
    for item in path.ancestors() {
        let meta = fs::symlink_metadata(item)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(meta.file_attributes() & 0x400 == 0, "invalid_asset");
        }
        ensure!(
            if item == path {
                meta.is_file()
            } else {
                meta.is_dir()
            },
            "invalid_asset"
        );
    }
    let base = root.canonicalize()?;
    let canonical = path.canonicalize()?;
    ensure!(
        canonical.starts_with(&base)
            && !canonical
                .file_name()
                .context("invalid_asset")?
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(".asako-session-"),
        "invalid_asset"
    );
    let file = File::open(&canonical)?;
    ensure!(file.metadata()?.is_file(), "invalid_asset");
    verify_handle(&file, &canonical)?;
    Ok(file)
}

impl PrivateAsset {
    pub(crate) fn new(root: &str, relative: &str, activation: &SessionEpoch) -> Result<Self> {
        ensure!(activation.is_current(), "stale_asset");
        let root = PathBuf::from(root);
        let relative = PathBuf::from(relative);
        let revision = host::revision(&checked_open(&root, &relative)?)?;
        Ok(Self {
            root,
            relative,
            revision,
            activation: activation.clone(),
            session: None,
        })
    }
    fn current(&self) -> bool {
        self.activation.is_current() && self.session.as_ref().is_none_or(SessionEpoch::is_current)
    }
    fn open(&self) -> Result<File> {
        ensure!(self.current(), "stale_asset");
        let file = checked_open(&self.root, &self.relative)?;
        ensure!(host::revision(&file)? == self.revision, "file_changed");
        Ok(file)
    }
    /// 与 readBytes 共用 1 MiB 分块，不返回文件系统路径、URL 或 Base64。
    pub fn read_bytes(&self, offset: u64, length: u64) -> Result<ByteChunk> {
        let chunk = host::read_open_bytes(&mut self.open()?, offset, length, Some(&self.revision))?;
        ensure!(self.current(), "stale_asset");
        Ok(chunk)
    }
    pub(crate) fn copy_to(
        &self,
        mut output: impl Write,
        limit: u64,
        active: impl Fn() -> bool,
    ) -> Result<u64> {
        let mut file = self.open()?;
        let size = file.metadata()?.len();
        ensure!((1..=limit).contains(&size), "invalid_asset");
        let mut copied = 0;
        let mut buffer = [0; 32 << 10];
        while copied < size {
            ensure!(active() && self.current(), crate::GalleryError::Cancelled);
            let n = (size - copied).min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            output.write_all(&buffer[..n])?;
            copied += n as u64;
        }
        ensure!(host::revision(&file)? == self.revision, "file_changed");
        ensure!(active() && self.current(), crate::GalleryError::Cancelled);
        Ok(size)
    }
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<BTreeMap<String, PrivateAsset>>);
impl Registry {
    pub fn register(&self, asset: PrivateAsset) -> Result<String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut items = self.0.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(asset.activation.is_current(), "stale_asset");
        let id = format!("asset-{:x}", NEXT.fetch_add(1, Ordering::Relaxed));
        items.insert(id.clone(), asset);
        Ok(id)
    }
    pub fn get(&self, id: &str, root: &str) -> Result<PrivateAsset> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|a| a.activation.is_current() && a.root == Path::new(root))
            .cloned()
            .context("invalid_asset")
    }
    pub fn release(&self, id: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
