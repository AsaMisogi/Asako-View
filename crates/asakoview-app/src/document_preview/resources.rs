//! 文档策略层只认识单一虚拟来源和显式项目根；没有映射真实盘符的 URL。
//! 主文档和正在编辑的样式表用不可变内存快照，其余只允许已知的静态资源。
use anyhow::{Context, Result, ensure};
use asakoview_core::storage::valid_component;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use url::Url;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Policy {
    pub scripts: bool,
    pub network: bool,
}
impl Policy {
    pub fn csp(self) -> String {
        let net = if self.network { " https: http:" } else { "" };
        let scripts = if self.scripts {
            format!("'self' 'unsafe-inline'{net}")
        } else {
            "'none'".into()
        };
        // 不授权 frame、worker、插件对象、表单提交和外部 base；即使打开 JS 也不能安装后台服务。
        format!(
            "default-src 'none'; script-src {scripts}; style-src 'self' 'unsafe-inline'{net}; img-src 'self' data: blob:{net}; font-src 'self' data:{net}; media-src 'self' blob:{net}; connect-src 'self'{net}; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'"
        )
    }
}
pub struct Response {
    pub bytes: Arc<[u8]>,
    pub mime: &'static str,
}
pub enum Route {
    Local(Response),
    Network,
    Reject,
}
#[derive(Clone)]
pub struct Site {
    pub entry: Url,
    pub css: Option<Url>,
    pub page: Arc<[u8]>,
    pub sheet: Option<Arc<[u8]>>,
    pub policy: Policy,
    root: Option<PathBuf>,
}
fn safe_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| match part {
            Component::Prefix(p) => matches!(
                p.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ),
            Component::RootDir => true,
            Component::Normal(s) => s.to_str().is_some_and(valid_component),
            _ => false,
        })
}
fn resource_url(origin: &Url, relative: &Path) -> Result<Url> {
    let mut url = origin.clone();
    {
        let mut path = url.path_segments_mut().unwrap();
        for part in relative.components() {
            let s = part.as_os_str().to_str().context("UTF-8")?;
            ensure!(valid_component(s));
            path.push(s);
        }
    }
    Ok(url)
}
fn mime(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "css" => "text/css",
            "js" | "mjs" | "cjs" => "text/javascript",
            "svg" => "image/svg+xml",
            "png" | "apng" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "gif" => "image/gif",
            "ico" => "image/x-icon",
            "bmp" => "image/bmp",
            "jxl" => "image/jxl",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "otf" => "font/otf",
            "ttf" => "font/ttf",
            "eot" => "application/vnd.ms-fontobject",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "ogg" => "audio/ogg",
            _ => return None,
        },
    )
}
impl Site {
    /// 尚未保存的 HTML 也可预览。没有目录授权，不能把当前工作目录误作项目根。
    pub fn draft(host: &str, title: &str, policy: Policy) -> Result<Self> {
        let origin = Url::parse(&format!("https://{host}.asako.invalid/"))?;
        let entry = resource_url(&origin, Path::new(title))?;
        Ok(Self {
            entry,
            css: None,
            page: Arc::from([]),
            sheet: None,
            policy,
            root: None,
        })
    }
    pub fn new(
        host: &str,
        page: &Path,
        root: &Path,
        css: Option<&Path>,
        policy: Policy,
    ) -> Result<Self> {
        // 先拒绝网络路径及设备路径，再做任何文件系统访问。
        let root = std::path::absolute(root)?;
        let page = std::path::absolute(page)?;
        ensure!(
            safe_absolute(&root)
                && safe_absolute(&page)
                && page.starts_with(&root)
                && root.is_dir(),
            "项目根目录必须包含网页"
        );
        let canonical = root.canonicalize()?;
        ensure!(
            safe_absolute(&canonical) && page.canonicalize()?.starts_with(&canonical),
            "项目根目录必须包含网页"
        );
        let origin = Url::parse(&format!("https://{host}.asako.invalid/"))?;
        let entry = resource_url(&origin, page.strip_prefix(&root)?)?;
        // 单独选取的外部 CSS 仅暴露这份内存响应，不自动放宽网页目录权限。
        let css = css
            .map(|p| {
                let p = std::path::absolute(p)?;
                match p.strip_prefix(&root) {
                    Ok(relative) => resource_url(&origin, relative),
                    Err(_) => resource_url(&origin, Path::new("__asako_preview__/linked.css")),
                }
            })
            .transpose()?;
        Ok(Self {
            entry,
            css,
            root: Some(canonical),
            policy,
            page: Arc::from([]),
            sheet: None,
        })
    }
    pub fn route(&self, uri: &str) -> Route {
        match self.lookup(uri) {
            Ok(r) => r,
            Err(_) => Route::Reject,
        }
    }
    fn lookup(&self, uri: &str) -> Result<Route> {
        // Url 会先消解编码点段；必须提前检查原始分段，不能把越权尝试重定向到同名文件。
        let plain = uri.split(['?', '#']).next().unwrap_or_default();
        ensure!(!plain.contains('\\'));
        let url = Url::parse(uri)?;
        ensure!(url.username().is_empty() && url.password().is_none());
        if url.origin() != self.entry.origin() {
            ensure!(
                self.policy.network
                    && matches!(url.scheme(), "https" | "http")
                    && !url.host_str().unwrap_or("").ends_with(".asako.invalid")
            );
            return Ok(Route::Network);
        }
        let raw = plain
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .context("path")?
            .1;
        let mut path = self.root.clone().unwrap_or_default();
        let mut parts = vec![];
        for segment in raw.split('/') {
            let name = percent_encoding::percent_decode_str(segment).decode_utf8()?;
            ensure!(valid_component(&name));
            path.push(name.as_ref());
            parts.push(name);
        }
        let matches = |target: &Url| {
            target.path_segments().is_some_and(|segments| {
                segments
                    .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy())
                    .map(|s| s.to_ascii_lowercase())
                    .eq(parts.iter().map(|s| s.to_ascii_lowercase()))
            })
        };
        if matches(&self.entry) {
            let mime = if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("xhtml"))
            {
                "application/xhtml+xml; charset=utf-8"
            } else {
                "text/html; charset=utf-8"
            };
            return Ok(Route::Local(Response {
                bytes: self.page.clone(),
                mime,
            }));
        }
        if self.css.as_ref().is_some_and(matches) {
            return Ok(Route::Local(Response {
                bytes: self.sheet.clone().context("CSS")?,
                mime: "text/css; charset=utf-8",
            }));
        }
        let mime = mime(&path).context("mime")?;
        ensure!(self.policy.scripts || mime != "text/javascript");
        // 每层先验链接/重解析点，再跟进下层；不允许经联接点触发跨卷或 UNC 移动。
        let root = self.root.as_ref().context("未授权本地目录")?;
        let mut checked = root.clone();
        for part in parts {
            checked.push(part.as_ref());
            let meta = fs::symlink_metadata(&checked)?;
            ensure!(!meta.is_symlink());
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0);
            }
        }
        let final_path = checked.canonicalize()?;
        ensure!(final_path.starts_with(root) && final_path.is_file());
        Ok(Route::Local(Response {
            bytes: fs::read(final_path)?.into(),
            mime,
        }))
    }
}
pub fn html(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml"))
}
/// 仅做候选排序。运行时再以真实 link.href 与 relList 判定，包括脚本生成的链接。
fn linked(text: &str, page: &Path, css: &Path) -> bool {
    let Ok(mut base) = Url::from_file_path(page) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    let mut tail = lower.as_str();
    while let Some((_, tag)) = tail.split_once('<') {
        if let Some(comment) = tag.strip_prefix("!--") {
            tail = comment.split_once("-->").map_or("", |(_, s)| s);
            continue;
        }
        let mut quote = None;
        let Some(end) = tag.find(|c| {
            if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && matches!(c, '\'' | '"') {
                quote = Some(c);
            }
            c == '>' && quote.is_none()
        }) else {
            break;
        };
        tail = &tag[end + 1..];
        let mut attrs = &tag[..end];
        let name = attrs.split_whitespace().next().unwrap_or("");
        if matches!(name, "script" | "style" | "textarea" | "title") {
            tail = tail
                .split_once(&format!("</{name}>"))
                .map_or("", |(_, s)| s);
            continue;
        }
        if !matches!(name, "link" | "base") {
            continue;
        }
        attrs = &attrs[name.len()..];
        let (mut rel, mut href) = (false, None);
        while !attrs.trim().is_empty() {
            attrs = attrs.trim_start();
            let n = attrs
                .find(|c: char| c.is_whitespace() || c == '=')
                .unwrap_or(attrs.len());
            let key = &attrs[..n];
            attrs = attrs[n..].trim_start();
            let Some(rest) = attrs.strip_prefix('=') else {
                continue;
            };
            attrs = rest.trim_start();
            let value = if let Some(q @ ('\'' | '"')) = attrs.chars().next() {
                let Some((v, rest)) = attrs[1..].split_once(q) else {
                    break;
                };
                attrs = rest;
                v
            } else {
                let n = attrs.find(char::is_whitespace).unwrap_or(attrs.len());
                let v = &attrs[..n];
                attrs = &attrs[n..];
                v
            };
            if key == "rel" {
                rel = value.split_whitespace().any(|s| s == "stylesheet");
            }
            if key == "href" {
                href = base.join(&value.replace("&amp;", "&")).ok();
            }
        }
        if let Some(url) = href {
            if name == "base" {
                base = url;
            } else if rel
                && url.to_file_path().is_ok_and(|p| {
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&css.to_string_lossy())
                })
            {
                return true;
            }
        }
    }
    false
}
#[derive(Clone)]
pub struct Candidate {
    pub path: PathBuf,
    pub linked: bool,
}
pub fn discover(css: &Path) -> Vec<Candidate> {
    let mut out = vec![];
    if let Some(folder) = css.parent().filter(|p| safe_absolute(p))
        && let Ok(entries) = folder.read_dir()
    {
        for e in entries.flatten() {
            let path = e.path();
            if !html(&path) || !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let linked = fs::read(&path)
                .is_ok_and(|bytes| linked(&String::from_utf8_lossy(&bytes), &path, css));
            out.push(Candidate { path, linked });
        }
    }
    out.sort_by_key(|c| {
        (
            !c.linked,
            c.path.file_stem() != css.file_stem(),
            c.path.clone(),
        )
    });
    out
}
