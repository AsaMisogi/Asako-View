//! 目录快照只扫一层。Windows 的 DirEntry 已包含时间、大小，不为排序重复 stat。
use super::*;
use std::cmp::Ordering;
use std::time::SystemTime;

struct File {
    path: PathBuf,
    name: String,
    modified: Option<SystemTime>,
    size: u64,
}
/// 不把数字串转为整数，超长序号也能排在正确位置。相同数值的前导零最后决胜。
pub(crate) fn natural_cmp(left: &str, right: &str) -> Ordering {
    let (mut a, mut b) = (left.as_bytes(), right.as_bytes());
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
            let (na, nb) = (digits(a), digits(b));
            let (sa, sb) = (&a[..na], &b[..nb]);
            let zeros = |s: &[u8]| s.iter().take_while(|c| **c == b'0').count();
            let (sa, sb) = (&sa[zeros(sa)..], &sb[zeros(sb)..]);
            let cmp = sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb));
            if cmp != Ordering::Equal {
                return cmp;
            }
            a = &a[na..];
            b = &b[nb..];
        } else {
            if x != y {
                return x.cmp(y);
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}
fn scan(path: &Path, prefs: &PicturePrefs) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(path.parent().unwrap_or(Path::new(".")))?.flatten() {
        let f = entry.path();
        // 已经由签名入口打开的无后缀文件也参与正常排序，不必探测全目录。
        if f != path && !candidate(&f) {
            continue;
        }
        let Ok(m) = entry.metadata() else {
            continue;
        };
        if m.is_dir() {
            continue;
        }
        files.push(File {
            name: entry.file_name().to_string_lossy().to_lowercase(),
            path: f,
            modified: m.modified().ok(),
            size: m.len(),
        });
    }
    files.sort_unstable_by(|a, b| {
        let cmp = match prefs.sort {
            PictureSort::Modified => a.modified.cmp(&b.modified),
            PictureSort::Size => a.size.cmp(&b.size),
            PictureSort::Type => a.name.rsplit('.').next().cmp(&b.name.rsplit('.').next()),
            PictureSort::Name => Ordering::Equal,
        }
        .then_with(|| natural_cmp(&a.name, &b.name))
        .then_with(|| a.path.cmp(&b.path));
        if prefs.descending { cmp.reverse() } else { cmp }
    });
    Ok(files.into_iter().map(|f| f.path).collect())
}
impl WorkspaceWindow {
    pub(crate) fn refresh_folder(&mut self, id: TabId, _: &mut Window, cx: &mut Context<Self>) {
        if pic(cx, id).gallery {
            // 刷新当前页、切换排序或从编辑器返回时，都不能把图集偷换成所在目录。
            return;
        }
        let path = pic(cx, id).path.clone();
        let prefs = prefs(cx).pictures.clone();
        rescan(id, path, prefs, cx);
    }
}
/// 跨窗改名时按各标签自己的排序重扫，不借用发起窗口的偏好或生命周期。
pub(super) fn rescan(id: TabId, path: PathBuf, prefs: PicturePrefs, cx: &mut App) {
    let job = cx.background_spawn(async move { scan(&path, &prefs) });
    let task = cx.spawn(async move |cx| {
        let result = job.await;
        cx.update(|cx| {
            let Some(entry) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = entry.owner;
            let Some(p) = entry.picture_mut() else {
                return;
            };
            // 标识本轮扫描已经交付；回收文件时只需重启尚在读旧目录的任务。
            p.scan = None;
            if let Ok(mut files) = result {
                // 扫描完成前可能又切过一张；始终跟住“现在”在看的文件。
                let index = files
                    .iter()
                    .position(|f| f == &p.path)
                    .or_else(|| {
                        let name = p.path.file_name()?.to_string_lossy().to_lowercase();
                        files.iter().position(|f| {
                            f.file_name()
                                .is_some_and(|s| s.to_string_lossy().to_lowercase() == name)
                        })
                    })
                    .unwrap_or_else(|| {
                        files.push(p.path.clone());
                        files.len() - 1
                    });
                files[index] = p.path.clone();
                // 按住时发生重排，旧拖动代次不再拥有新列表。
                p.list_revision += 1;
                p.turns = Default::default();
                p.strip = None;
                p.wake = None;
                p.files = Arc::new(files);
                p.index = index;
            }
            cx.notify(owner);
        });
    });
    pic_mut(cx, id).scan = Some(task);
}
#[test]
fn folder_respects_time_direction_and_filters_non_images() -> std::io::Result<()> {
    use std::fs::{File, FileTimes};
    let dir = tempfile::tempdir()?;
    for (name, second) in [
        ("2.JPG", 100),
        ("10.png", 50),
        ("memo.md", 60),
        ("a.psd", 50),
    ] {
        File::create(dir.path().join(name))?.set_times(
            FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(second)),
        )?;
    }
    let mut p = PicturePrefs::default();
    let names = |p: &PicturePrefs| -> std::io::Result<Vec<String>> {
        Ok(scan(&dir.path().join("10.png"), p)?
            .into_iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect())
    };
    assert_eq!(names(&p)?, ["10.png", "a.psd", "2.JPG"]);
    p.descending = true;
    assert_eq!(names(&p)?, ["2.JPG", "a.psd", "10.png"]);
    p.sort = PictureSort::Name;
    assert_eq!(names(&p)?, ["a.psd", "10.png", "2.JPG"]);
    Ok(())
}
#[test]
fn current_extensionless_image_keeps_its_sort_position() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let current = dir.path().join("02");
    image::RgbaImage::new(4, 4).save_with_format(&current, image::ImageFormat::Png)?;
    for name in ["01.exr", "03.svg", "04"] {
        std::fs::write(dir.path().join(name), [])?;
    }
    assert_eq!(compat::detect(&current), Some(DocumentKind::Image));
    let p = PicturePrefs {
        sort: PictureSort::Name,
        descending: false,
        ..Default::default()
    };
    assert_eq!(
        scan(&current, &p)?,
        [
            dir.path().join("01.exr"),
            current,
            dir.path().join("03.svg")
        ]
    );
    Ok(())
}
#[test]
fn natural_names_do_not_overflow() {
    let mut names = ["pic10", "pic2", "pic999999999999999999999999999", "pic0003"];
    names.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(
        names,
        ["pic2", "pic0003", "pic10", "pic999999999999999999999999999"]
    );
}
