//! 文件条只为当前一组抢跑。EXIF 首响不占重槽，中档和正式图共用全局两个槽；
//! 离开后令牌立刻失效，后台即使已经进入 WIC，也不能再提交旧页。
use super::*;
use asakoview_image::PreviewQuality;

#[derive(Default)]
pub(super) struct Probe {
    micro: Option<Flight>,
    mid: Option<Flight>,
}
struct Flight {
    _ticket: Arc<()>,
    _task: gpui::Task<()>,
}

pub(in crate::picture) fn prime(id: TabId, cx: &mut Context<WorkspaceWindow>) {
    let p = pic(cx, id);
    // 一帧内只允许积累两组待绘制目标，避免高采样率鼠标排队几百次。
    if p.assets.len() >= 8 {
        return;
    }
    let files = p.files.clone();
    let orientation = p.orientation;
    let range = p.index..p.index + p.visible().len();
    for path in &files[range] {
        if pic(cx, id).is_remote(path) {
            continue;
        }
        let mut a = pic_mut(cx, id)
            .assets
            .remove(path)
            .or_else(|| cache::take(id, path, cx))
            .unwrap_or_default();
        probe(id, path, &mut a, orientation, cx);
        pic_mut(cx, id).assets.insert(path.clone(), a);
    }
}
pub(super) fn jpeg(path: &Path, a: &Asset) -> bool {
    a.preview.is_none()
        && a.error.is_none()
        && image::ImageFormat::from_path(path).ok() == Some(image::ImageFormat::Jpeg)
}
pub(super) fn probe(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    orientation: Orientation,
    cx: &mut Context<WorkspaceWindow>,
) {
    if a.strip.micro.is_none() && a.draft.is_none() && jpeg(path, a) {
        a.strip.micro = Some(start(id, path, orientation, false, cx));
    }
}
pub(super) fn upgrade(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    orientation: Orientation,
    cx: &mut Context<WorkspaceWindow>,
) {
    if a.strip.mid.is_none()
        && jpeg(path, a)
        && a.draft.as_ref().is_none_or(|img| {
            let (w, h) = image_size(img);
            w.max(h) <= 320
        })
    {
        a.strip.mid = Some(start(id, path, orientation, true, cx));
    }
}
fn start(
    id: TabId,
    path: &Path,
    view: Orientation,
    mid: bool,
    cx: &mut Context<WorkspaceWindow>,
) -> Flight {
    if let Some(test) = &mut pic_mut(cx, id).strip_test {
        test.probes += 1;
    }
    let path = path.to_owned();
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let cancel = weak.clone();
    let job = cx.background_spawn(async move {
        let active = || cancel.strong_count() != 0;
        if !active() {
            return None;
        }
        let (size, pixels) = if !mid && let Some(l) = asakoview_image::embedded_preview(&path) {
            let size = if view.turns.is_multiple_of(2) {
                (l.width, l.height)
            } else {
                (l.height, l.width)
            };
            (size, view.apply(l.pixels))
        } else {
            let _slot = permit().await;
            let (edge, area) = if mid { (640, 500_000) } else { (320, 131_072) };
            let l =
                asakoview_image::decode_fast_preview(&path, edge, area, view.as_exif(), active)?;
            if mid && l.quality != PreviewQuality::Mid {
                return None;
            }
            ((l.width, l.height), l.pixels)
        };
        active().then(|| (path, size, texture(pixels)))
    });
    let task = cx.spawn(async move |_, cx| {
        let Some((path, size, image)) = job.await else {
            return;
        };
        cx.update(|cx| {
            if weak.strong_count() == 0 {
                return;
            }
            let Some(entry) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = entry.owner;
            let Some(p) = entry.picture_mut() else { return };
            let Some(a) = p.assets.get_mut(&path) else {
                return;
            };
            if a.preview.is_some()
                || a.error.is_some()
                || a.draft
                    .as_ref()
                    .is_some_and(|old| parked::bytes(old) >= parked::bytes(&image))
            {
                return;
            }
            if mid && let Some(test) = &mut p.strip_test {
                test.mid += 1;
            }
            a.size = Some(size);
            let old = a.draft.replace(image);
            let show = !p.window_hidden && p.visible().contains(&path);
            if let Some(old) = old {
                release(old, cx);
            }
            if show {
                cx.notify(owner);
            }
        });
    });
    Flight {
        _ticket: ticket,
        _task: task,
    }
}
