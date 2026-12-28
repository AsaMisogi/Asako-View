//! 当前目标走独立的轻量槽；只有滚轮或拖条明确请求的第二组才使用普通槽抢跑。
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
pub(super) enum Probe {
    #[default]
    Idle,
    // ticket 为 true 正在排队，取到名额后为 false；结束后不再用 Task 假扮在途。
    Active(Flight),
    Unavailable,
}
impl Probe {
    pub(super) fn started(&self) -> bool {
        matches!(self, Self::Active(_))
    }
    pub(super) fn running(&self) -> bool {
        matches!(self, Self::Active(f) if !f.ticket.load(Ordering::Relaxed))
    }
}
pub(super) struct Flight {
    // 票据存在表示仍想要该页，布尔值只表示是否还在排队。
    ticket: Arc<AtomicBool>,
    priority: bool,
    _task: gpui::Task<()>,
}

pub(super) fn jpeg(path: &Path, a: &Asset) -> bool {
    a.preview.is_none()
        && a.error.is_none()
        && image::ImageFormat::from_path(path).ok() == Some(image::ImageFormat::Jpeg)
}

fn needs_probe(path: &Path, a: &Asset) -> bool {
    matches!(a.strip, Probe::Idle) && a.main_draft().is_none() && jpeg(path, a)
}

pub(super) fn probe(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    orientation: Orientation,
    current: bool,
    cx: &mut Context<WorkspaceWindow>,
) {
    // 排队中的第二目标升级到当前页专槽；已经开工的不重解。
    if current && matches!(&a.strip, Probe::Active(f) if !f.priority && !a.strip.running()) {
        a.strip = Probe::Idle;
    }
    if needs_probe(path, a) {
        // 当前页先占空槽，避免后台预测在异步任务第一次被轮询前抢走它的名额。
        let reserved = (current && MID_SLOTS.1.try_recv().is_ok()).then(|| Permit(&MID_SLOTS.0));
        a.strip = Probe::Active(start(id, path, orientation, current, reserved, cx));
    }
}

/// 预测页不排队、不占普通解码槽。调度当前组后才允许借一个空闲槽。
pub(super) fn speculate(
    id: TabId,
    path: &Path,
    a: &mut Asset,
    view: Orientation,
    cx: &mut Context<WorkspaceWindow>,
) {
    if needs_probe(path, a) && MID_SLOTS.1.try_recv().is_ok() {
        a.strip = Probe::Active(start(id, path, view, true, Some(Permit(&MID_SLOTS.0)), cx));
    }
}
fn start(
    id: TabId,
    path: &Path,
    view: Orientation,
    current: bool,
    reserved: Option<Permit>,
    cx: &mut Context<WorkspaceWindow>,
) -> Flight {
    #[cfg(feature = "smoke")]
    if let Some(test) = &mut pic_mut(cx, id).strip_test {
        test.probes += 1;
    }
    let path = path.to_owned();
    let ticket = Arc::new(AtomicBool::new(true));
    let weak = Arc::downgrade(&ticket);
    let cancel = weak.clone();
    // 票据就是这一页的 generation，只有工作集持强引用。等待名额的任务归
    // Flight 所有，撤销即退出队列，不在后台线程池排一长串过期 MouseMove。
    let task = cx.spawn(async move |_, cx| {
        let pool = if current { &MID_SLOTS } else { &SLOTS };
        let slot = match reserved {
            Some(slot) => slot,
            None => acquire(pool).await,
        };
        let Some(ticket) = weak.upgrade() else { return };
        ticket.store(false, Ordering::Relaxed);
        drop(ticket);
        let file = path.clone();
        let job = cx.background_spawn(async move {
            let _slot = slot;
            // WIC 在开文件、CopyPixels 前后及逐块转换时都会检查 want。
            let want = || cancel.strong_count() != 0;
            // A2：同一个 Mid 入口对 8K JPEG 先做原生 1/8，再面积缩小到长边
            // 640；不调用允许返回 EXIF Micro 的入口，方能安全交接到主画布。
            let l = asakoview_image::decode_mid_preview(&file, 640, 500_000, view.as_exif(), want)?;
            if !want() || l.quality != PreviewQuality::Mid {
                return None;
            }
            // 直接在解码返回的缓冲上做 RGBA → BGRA，纹理接管像素，无二次整图分配。
            let draft = Draft {
                quality: l.quality,
                image: texture(l.pixels),
            };
            Some(((l.width, l.height), draft))
        });
        let result = job.await;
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
            let Some((size, draft)) = result else {
                // 有效代次失败只唤醒一次。下轮 sync 必须放行正式加载，不能重试快路。
                a.strip = Probe::Unavailable;
                if !p.window_hidden {
                    cx.notify(owner);
                }
                return;
            };
            a.strip = Probe::Idle;
            #[cfg(feature = "smoke")]
            if let Some(test) = &mut p.strip_test {
                test.mid += 1;
            }
            a.size = Some(size);
            let old = a.draft.replace(draft);
            let show = !p.window_hidden
                && (p.visible().contains(&path)
                    || p.strip
                        .as_ref()
                        .and_then(|s| s.ahead())
                        .is_some_and(|i| p.group(i).contains(&path)));
            if let Some(old) = old {
                release(old.image, cx);
            }
            if show {
                cx.notify(owner);
            }
            if !pic(cx, id).visible().contains(&path) {
                // 抢跑页仍是缓存开销；预热完成即与其它窗口一起结算。
                trim_parked(app(cx).config.cache_limit_mb, cx);
            }
        });
    });
    Flight {
        priority: current,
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
            strip: Probe::Active(Flight {
                priority: true,
                ticket,
                _task: gpui::Task::ready(()),
            }),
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

#[test]
fn unsupported_probe_is_terminal_but_not_in_flight() {
    let a = Asset {
        strip: Probe::Unavailable,
        ..Default::default()
    };
    assert!(!a.strip.started() && !a.strip.running());
    assert!(!needs_probe(Path::new("8k.jpg"), &a));
}
