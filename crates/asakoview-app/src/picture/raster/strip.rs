//! 拖条和滚轮共用一条中清快路。只与正式解码共用两个重槽，不再投递 EXIF 微图。
//! 每次跨页由工作集回收过期令牌；即使 WIC 已进入不可中断阶段也无法回填旧目标。
use super::*;
use asakoview_image::PreviewQuality;

pub(in crate::picture) struct Draft {
    pub(super) quality: PreviewQuality,
    pub(super) image: Image,
}

impl Asset {
    // 等待判定与绘制走同一门槛，避免一个不可展示的占位图清掉上一张清晰画面。
    pub(in crate::picture) fn main_draft(&self) -> Option<&Draft> {
        self.draft
            .as_ref()
            .filter(|d| d.quality == PreviewQuality::Mid)
    }
}

#[derive(Default)]
pub(super) struct Probe(Option<Flight>);
impl Probe {
    pub(super) fn started(&self) -> bool {
        self.0.is_some()
    }
}
struct Flight {
    _ticket: Arc<()>,
    _task: gpui::Task<()>,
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
    if a.strip.0.is_none() && a.main_draft().is_none() && jpeg(path, a) {
        a.strip.0 = Some(start(id, path, orientation, cx));
    }
}
fn start(id: TabId, path: &Path, view: Orientation, cx: &mut Context<WorkspaceWindow>) -> Flight {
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
        let _slot = permit().await;
        let l = asakoview_image::decode_mid_preview(&path, 640, 500_000, view.as_exif(), active)?;
        // 保留实际解码质量，不以像素长边猜档。无法满足 Mid 就继续回放上一屏。
        (active() && l.quality == PreviewQuality::Mid).then(|| {
            (
                path,
                (l.width, l.height),
                Draft {
                    quality: l.quality,
                    image: texture(l.pixels),
                },
            )
        })
    });
    let task = cx.spawn(async move |_, cx| {
        let Some((path, size, draft)) = job.await else {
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
            // 同一路径的正式图、回看命中的中清图都比迟到的快览优先。
            if a.preview.is_some() || a.error.is_some() || a.main_draft().is_some() {
                return;
            }
            if let Some(test) = &mut p.strip_test {
                test.mid += 1;
            }
            a.size = Some(size);
            let old = a.draft.replace(draft);
            let show = !p.window_hidden && p.visible().contains(&path);
            if let Some(old) = old {
                release(old.image, cx);
            }
            if show {
                cx.notify(owner);
            } else {
                // 抢跑页仍是缓存开销；预热完成即与其它窗口一起结算。
                trim_parked(app(cx).config.cache_limit_mb, cx);
            }
        });
    });
    Flight {
        _ticket: ticket,
        _task: task,
    }
}

#[test]
fn micro_is_never_a_main_frame_even_with_valid_dimensions() {
    let mut a = Asset {
        size: Some((1812, 2560)),
        draft: Some(Draft {
            quality: PreviewQuality::Micro,
            image: texture(RgbaImage::new(113, 160)),
        }),
        ..Default::default()
    };
    assert!(a.main_draft().is_none());
    a.draft = Some(Draft {
        quality: PreviewQuality::Mid,
        image: texture(RgbaImage::new(453, 640)),
    });
    assert!(a.main_draft().is_some());
}
