//! 当前目标走独立的轻量槽；只有滚轮明确请求的第二组才使用普通槽抢跑。
//! 每次离开工作集立即撤销票据，旧 WIC 调用返回后也不能提交到新一代同名页。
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
    // 票据存在表示仍想要该页，布尔值只表示是否还在排队等普通槽。
    ticket: Arc<AtomicBool>,
    _task: gpui::Task<()>,
}

pub(super) fn jpeg(path: &Path, a: &Asset) -> bool {
    a.preview.is_none()
        && a.error.is_none()
        && image::ImageFormat::from_path(path).ok() == Some(image::ImageFormat::Jpeg)
}

fn needs_probe(path: &Path, a: &Asset) -> bool {
    !a.strip.started() && a.main_draft().is_none() && jpeg(path, a)
}

pub(super) fn probe(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    orientation: Orientation,
    current: bool,
    cx: &mut Context<WorkspaceWindow>,
) {
    // 已开始的滚轮第二组直接复用；还在普通队列里时转到当前页专用槽。
    if current
        && a.strip
            .0
            .as_ref()
            .is_some_and(|f| f.ticket.load(Ordering::Relaxed))
    {
        a.strip = Probe::default();
    }
    if needs_probe(path, a) {
        a.strip.0 = Some(start(id, path, orientation, current, cx));
    }
}
fn start(
    id: TabId,
    path: &Path,
    view: Orientation,
    current: bool,
    cx: &mut Context<WorkspaceWindow>,
) -> Flight {
    if let Some(test) = &mut pic_mut(cx, id).strip_test {
        test.probes += 1;
    }
    let path = path.to_owned();
    let ticket = Arc::new(AtomicBool::new(!current));
    let weak = Arc::downgrade(&ticket);
    let cancel = weak.clone();
    // 票据就是这一页的 generation，只有工作集持强引用。等待名额的任务归
    // Flight 所有，撤销即退出队列，不在后台线程池排一长串过期 MouseMove。
    let task = cx.spawn(async move |_, cx| {
        let pool = if current { &MID_SLOTS } else { &SLOTS };
        let slot = acquire(pool).await;
        let Some(ticket) = weak.upgrade() else { return };
        ticket.store(false, Ordering::Relaxed);
        drop(ticket);
        let job = cx.background_spawn(async move {
            let _slot = slot;
            // WIC 在开文件、CopyPixels 前后及逐块转换时都会检查 want。
            let want = || cancel.strong_count() != 0;
            let l = asakoview_image::decode_mid_preview(&path, 640, 500_000, view.as_exif(), want)?;
            if !want() || l.quality != PreviewQuality::Mid {
                return None;
            }
            // 直接在解码返回的缓冲上做 RGBA → BGRA，纹理接管像素，无二次整图分配。
            let draft = Draft {
                quality: l.quality,
                image: texture(l.pixels),
            };
            Some((path, (l.width, l.height), draft))
        });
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
        ticket,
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

#[test]
fn drag_revokes_only_obsolete_generations_before_dispatch() {
    let mut work = HashMap::new();
    let mut generations = Vec::new();
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        let ticket = Arc::new(AtomicBool::new(false));
        generations.push(Arc::downgrade(&ticket));
        let a = Asset {
            strip: Probe(Some(Flight {
                ticket,
                _task: gpui::Task::ready(()),
            })),
            ..Default::default()
        };
        work.insert(PathBuf::from(name), a);
    }
    cancel_obsolete(&mut work, &["b.jpg".into(), "c.jpg".into()]);
    assert_eq!(
        generations
            .iter()
            .map(|w| w.strong_count())
            .collect::<Vec<_>>(),
        [0, 1, 1]
    );
    cancel_obsolete(&mut work, &["a.jpg".into(), "b.jpg".into()]);
    assert!(needs_probe(Path::new("a.jpg"), &work[Path::new("a.jpg")]));
    assert!(!needs_probe(Path::new("b.jpg"), &work[Path::new("b.jpg")]));
    assert_eq!(generations[2].strong_count(), 0);
}

#[test]
fn formal_and_mid_hits_never_schedule_another_preview() {
    let path = Path::new("frame.jpg");
    let mut a = Asset::default();
    assert!(needs_probe(path, &a));
    let image = texture(RgbaImage::new(8, 8));
    a.preview = Some((1, image.clone()));
    assert!(!needs_probe(path, &a));
    a.preview = None;
    a.draft = Some(Draft {
        quality: PreviewQuality::Mid,
        image,
    });
    assert!(!needs_probe(path, &a));
}
