//! 拖条专用的轻量通道。任务依附于现有 Asset，退出热区时和普通请求一起撤销；
//! 不遍历目录，不另建整本漫画的缩略图缓存。只有读文件头的小图允许绕过原图解码槽。
use super::*;

#[derive(Default)]
pub(super) enum Probe {
    #[default]
    Fresh,
    Reading {
        _task: gpui::Task<()>,
    },
    Missing,
    Draft,
}

impl Probe {
    pub(super) fn can_preview(&self) -> bool {
        matches!(self, Self::Reading { .. } | Self::Draft)
    }
    pub(super) fn is_draft(&self) -> bool {
        matches!(self, Self::Draft)
    }
}

/// 输入比绘制更频繁，不能等画布开始绘制才去读新目标。只抢跑当前这一对，
/// 暂存上限为最近快览加两组热区（每组最多 2 张当前图、2 张邻图），绘制时淘汰跳过的请求。
pub(in crate::picture) fn prime(id: TabId, cx: &mut Context<WorkspaceWindow>) {
    let p = pic(cx, id);
    let count = p.visible().len();
    const PREPARE_LIMIT: usize = RECENT_LIMIT + 2 * 4;
    if p.assets.len() + count > PREPARE_LIMIT {
        return;
    }
    let files = p.files.clone();
    let index = p.index;
    let orientation = p.orientation;
    for path in &files[index..index + count] {
        let mut a = pic_mut(cx, id).assets.remove(path).unwrap_or_default();
        probe(id, path, &mut a, orientation, cx);
        pic_mut(cx, id).assets.insert(path.clone(), a);
    }
}

pub(super) fn probe(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    orientation: Orientation,
    cx: &mut Context<WorkspaceWindow>,
) {
    if a.preview.is_some()
        || a.error.is_some()
        || !matches!(a.strip, Probe::Fresh)
        || image::ImageFormat::from_path(path).ok() != Some(image::ImageFormat::Jpeg)
    {
        return;
    }
    let key = path.to_owned();
    let token = Arc::downgrade(&a.visible);
    let work = cx.background_spawn(async move {
        let level = if let Some(embedded) = asakoview_image::embedded_preview(&key) {
            Some(embedded)
        } else {
            // 有些扫描件只有原图。系统原生降档仍可能要解析整个压缩流，
            // 和普通解码共用两个并发名额；离开热区即撤销还在等候的任务。
            let _slot = permit().await;
            asakoview_image::scaled_jpeg_preview(&key)
        };
        let thumb = level.map(|l| {
            let size = if orientation.turns.is_multiple_of(2) {
                (l.width, l.height)
            } else {
                (l.height, l.width)
            };
            // 1 专指可以交给剪贴板的原件，即便 EXIF 小图恰好和原图等大也不能复用。
            (size, (l.scale.max(2), texture(orientation.apply(l.pixels))))
        });
        (key, thumb)
    });
    let task = cx.spawn(async move |_, cx| {
        let (path, thumb) = work.await;
        cx.update(|cx| {
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(p) = e.picture_mut() else { return };
            let Some(a) = p.assets.get_mut(&path) else {
                return;
            };
            // 同路径也可能已经重载、旋转或接到了正式预览，迟到的小图不可覆盖。
            if !token.ptr_eq(&Arc::downgrade(&a.visible))
                || a.preview.is_some()
                || a.error.is_some()
            {
                return;
            }
            if let Some((size, preview)) = thumb {
                a.size = Some(size);
                a.stamp = None;
                a.file_stamp = None;
                a.preview = Some(preview);
                a.strip = Probe::Draft;
            } else {
                a.strip = Probe::Missing;
            }
            if a.visible.load(Ordering::Relaxed) && !p.window_hidden {
                cx.notify(owner);
            }
        });
    });
    a.strip = Probe::Reading { _task: task };
}
