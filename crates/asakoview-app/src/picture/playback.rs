//! 播放器由一条可中断的解码游标和一个有界帧通道组成。拖动不中断 UI；
//! 旧请求即使恰好完成也不能覆盖新位置。暂停释放文件句柄，但保留播放位置。
use super::*;
use anyhow::{Context as _, Result};
use asakoview_image::Timeline;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
};

#[derive(Clone, Copy, Debug)]
struct Request {
    rev: u64,
    // None 只冻结目前的画面，无需把刚显示的帧重解一次。
    target: Option<usize>,
    pause: bool,
    due: Instant,
}

pub(super) struct Frame {
    rev: u64,
    index: usize,
    pub pixels: Image,
    /// 当前帧驻留在播放缓存中时，主线程不随切帧立即驱逐其 GPU 图集纹理，避免每轮循环重传。
    pub cached: bool,
    /// 已处置、合成、转向、转色之后派生的显示层，永不替代全尺寸帧。
    pub reduced: Option<Image>,
}

/// 淘汰不从属于任何一次播放请求；排在同一条 FIFO 里，不能被暂停/跳转吞掉。
pub(super) enum Event {
    Evicted(Vec<Image>),
    Present(Frame),
}

#[derive(Default)]
struct Demand {
    revision: AtomicU64,
    // 单次读写同时取得宽和高，0 表示按原图绘制。
    size: AtomicU64,
}

impl Demand {
    fn prepare(&self, frame: &Image, request: Request) -> Option<Image> {
        let packed = self.size.load(Ordering::Relaxed);
        if packed == 0 {
            return None;
        }
        // 只借用下一帧到期前的空闲时间。迟到、拖动或变倍立即让路给播放。
        let size = ((packed >> 32) as u32, packed as u32);
        raster::reduce(frame, size, || {
            self.revision.load(Ordering::Relaxed) == request.rev
                && self.size.load(Ordering::Relaxed) == packed
                && Instant::now() < request.due
        })
    }
}

pub(super) struct Player {
    pub timeline: Arc<Timeline>,
    pub current: usize,
    pub paused: bool,
    // 窗口遮蔽是独立的时钟闸门，绝不改写用户的暂停/拖动意图。
    hidden: bool,
    started: bool,
    position: Duration,
    since: Instant,
    requested: Option<usize>,
    pub(super) revision: u64,
    demand: Arc<Demand>,
    commands: mpsc::Sender<Request>,
}

impl Player {
    fn new(timeline: Arc<Timeline>, commands: mpsc::Sender<Request>) -> Self {
        Self {
            timeline,
            commands,
            current: 0,
            paused: false,
            hidden: false,
            started: false,
            position: Duration::ZERO,
            since: Instant::now(),
            requested: None,
            revision: 0,
            demand: Arc::default(),
        }
    }
    /// 切到显式 GPU 采样时传 None：立即终止缩图，不动时间轴、当前帧或解码队列。
    pub(super) fn set_target_size(&self, size: Option<(u32, u32)>) {
        let packed = size.map_or(0, |(w, h)| (u64::from(w) << 32) | u64::from(h));
        if self.demand.size.load(Ordering::Relaxed) != packed {
            self.demand.size.store(packed, Ordering::Relaxed);
        }
    }
    pub(super) fn receive(&mut self, frame: &Frame) -> bool {
        if self.hidden || frame.rev != self.revision {
            return false;
        }
        self.started = true;
        self.current = frame.index;
        self.requested = None;
        if !self.paused {
            self.position = self.timeline.start(frame.index);
            self.since = Instant::now();
        }
        true
    }
    pub fn position(&self) -> Duration {
        if self.hidden || self.paused || self.requested.is_some() {
            self.position
        } else {
            (self.position + self.since.elapsed()).min(self.timeline.start(self.current + 1))
        }
    }
    fn send(&mut self, target: Option<usize>, pause: bool, wait: Duration) {
        self.revision += 1;
        self.demand.revision.store(self.revision, Ordering::Relaxed);
        // 只有拖动才存在“目标尚未显示”。正常续播时等待当前帧结束仍要计时。
        if pause {
            self.requested = target;
        }
        self.paused = pause;
        let _ = self.commands.send(Request {
            rev: self.revision,
            target: if self.hidden { None } else { target },
            pause,
            due: Instant::now() + wait,
        });
    }
    pub(super) fn set_hidden(&mut self, hidden: bool) {
        if self.hidden == hidden {
            return;
        }
        self.position = self.position();
        self.hidden = hidden;
        self.since = Instant::now();
        if hidden || self.paused || self.requested.is_some() || !self.started {
            let target = self
                .requested
                .or_else(|| (!self.paused && !self.started).then_some(0));
            // 新修订号拒收已在通道中的帧；空目标让工作线程阻塞在 recv。
            self.send(target, self.paused, Duration::ZERO);
        } else {
            self.resume();
        }
    }
    fn resume(&mut self) {
        // 极快地「拖动→播放」时，目标帧可能尚未就绪，应先显示它再正常向后播放。
        let (next, wait) = if let Some(target) = self.requested {
            (target, Duration::ZERO)
        } else {
            // 长停帧中途暂停时，继续只等剩余时长，不重新计时也不立即跳走。
            let rest = self
                .timeline
                .start(self.current + 1)
                .saturating_sub(self.position);
            ((self.current + 1) % self.timeline.count(), rest)
        };
        self.since = Instant::now();
        self.send(Some(next), false, wait);
    }
    pub fn toggle(&mut self) {
        if self.paused {
            self.resume();
        } else {
            self.position = self.position();
            self.send(None, true, Duration::ZERO);
        }
    }
    pub fn seek(&mut self, fraction: f64) {
        self.position = self.timeline.total().mul_f64(fraction.clamp(0., 1.));
        let index = self.timeline.frame_at(self.position);
        // 在同一帧内拖动时只移动游标。即使停在原帧，也必须撤销之前排队的跳转。
        let target = (index != self.current).then_some(index);
        if !self.paused || self.requested != target {
            self.send(target, true, Duration::ZERO);
        }
    }
}

pub(super) const CACHE_BYTES: usize = 24 << 20;

/// 缓存近期已合成帧，限制像素字节和条目数，避免几十分钟的录屏挤掉文档缓存。
/// 小动画可直接从缓存循环，长动画向前跳转时复用解码器；仅倒退未命中才重新合成。
fn run(
    file: &Path,
    color: color::DisplayColor,
    orientation: Orientation,
    timeline: Arc<Timeline>,
    commands: mpsc::Receiver<Request>,
    demand: &Demand,
    tx: &async_channel::Sender<Result<Event>>,
) -> Result<()> {
    // 初次启动就隐藏时先等唤醒，不打开解码游标。
    let mut stream = None;
    let mut next = 0;
    let mut cache: VecDeque<(usize, Image, usize)> = VecDeque::new();
    let mut budget = CACHE_BYTES;
    let mut request = Request {
        rev: 0,
        target: Some(0),
        pause: false,
        due: Instant::now(),
    };
    while !tx.is_closed() {
        // 跳过连续拖动产生的中间位置；解码一帧就重新检查，长距离跳转仍能改向。
        if let Some(new) = commands.try_iter().last() {
            request = new;
        }
        let Some(target) = request.target else {
            // 暂停或后台休眠阻塞前立即释放解码游标，避免 Windows 长期锁住文件句柄妨碍删除/重命名。
            stream = None;
            let Ok(new) = commands.recv() else { break };
            request = new;
            continue;
        };
        let mut cached = false;
        let mut evicted = Vec::new();
        let pixels =
            if let Some((_, frame, _)) = cache.iter().find(|(index, _, _)| *index == target) {
                cached = true;
                frame.clone()
            } else {
                if stream.is_none() || target < next {
                    // GIF 和 APNG 的透明合成可能依赖此前每一帧，不能直接跳到压缩块。
                    stream = asakoview_image::animation_frames(file)?;
                    next = 0;
                }
                let (mut pixels, _) = stream
                    .as_mut()
                    .context(tr("文件已不是可播放动图"))?
                    .next()
                    .context(tr("动图帧数与索引不符"))??;
                next += 1;
                if next <= target {
                    continue;
                }
                let bytes = pixels.len();
                color.convert(&mut pixels, &|| !tx.is_closed())?;
                let image = raster::texture(orientation.apply(pixels));
                if bytes <= CACHE_BYTES {
                    while budget < bytes || cache.len() >= 128 {
                        if let Some((_, old_img, old_bytes)) = cache.pop_front() {
                            budget += old_bytes;
                            evicted.push(old_img);
                        } else {
                            break;
                        }
                    }
                    cache.push_back((target, image.clone(), bytes));
                    budget -= bytes;
                    cached = true;
                    // 整段动图全部命中缓存后立即释放文件句柄，后续循环零磁盘占用。
                    if cache.len() == timeline.count() {
                        stream = None;
                    }
                }
                image
            };
        // 即使随后进入长时间休眠，也必须先移交淘汰；通道关闭则由 Asset 统一清算。
        if !evicted.is_empty() && tx.send_blocking(Ok(Event::Evicted(evicted))).is_err() {
            break;
        }
        let reduced = demand.prepare(&pixels, request);
        // 上一帧展示期间先解码下一帧。等待时可被暂停或拖动唤醒，
        // 避免存在数秒长停帧的 GIF 要等到下一帧才响应点击。
        match commands.recv_timeout(request.due.saturating_duration_since(Instant::now())) {
            Ok(new) => {
                request = new;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let frame = Frame {
            rev: request.rev,
            index: target,
            pixels,
            cached,
            reduced,
        };
        if tx.send_blocking(Ok(Event::Present(frame))).is_err() {
            break;
        }
        request.due = Instant::now() + timeline.delay(target);
        request.target = (!request.pause).then_some((target + 1) % timeline.count());
    }
    Ok(())
}

pub(super) fn start(id: TabId, path: PathBuf, cx: &mut Context<WorkspaceWindow>) -> gpui::Task<()> {
    let color = pic(cx, id).assets[&path].color.clone();
    // 只有真正的播放线程才需要跨帧钉住输入。静图探测结束便删除临时文件。
    let backing = pic_mut(cx, id).assets.get_mut(&path).unwrap().remote.take();
    let orientation = pic(cx, id).orientation;
    cx.spawn(async move |_, cx| {
        let (tx, rx) = async_channel::bounded(1);
        let file = backing
            .as_ref()
            .map_or_else(|| path.clone(), |page| page.file.to_path_buf());
        let source = file.clone();
        let live = tx.clone();
        let index = cx
            .background_spawn(
                async move { asakoview_image::timeline(&source, || !live.is_closed()) },
            )
            .await;
        if matches!(index, Ok(None)) {
            cx.update(|cx| {
                if let Some(a) = state(cx)
                    .sessions
                    .get_mut(&id)
                    .and_then(TabEntry::picture_mut)
                    .and_then(|p| p.assets.get_mut(&path))
                {
                    a.known_still = true;
                }
            });
            return;
        }
        let Ok(Some(index)) = index else { return };
        let timeline = Arc::new(index);
        let (send, commands) = mpsc::channel();
        let player = Player::new(timeline.clone(), send);
        let demand = player.demand.clone();
        if !cx.update(|cx| raster::attach_player(cx, id, &path, player)) {
            return;
        }
        // 阻塞等待播放指令不能占用 GPUI 的共享工作线程。切走时休眠，关闭或回收时断开两端。
        std::thread::spawn(move || {
            // 临时文件的寿命必须覆盖播放器线程，而不只是前台任务。
            let _pin = backing;
            if let Err(err) = run(&file, color, orientation, timeline, commands, &demand, &tx) {
                let _ = tx.send_blocking(Err(err));
            }
        });
        while let Ok(message) = rx.recv().await {
            cx.update(|cx| raster::receive(cx, id, &path, message));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba, RgbaImage, codecs::gif::GifEncoder};

    #[test]
    fn pause_seek_cancel_and_resume_follow_actual_frame_durations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("不等时长.gif");
        let mut gif = GifEncoder::new(std::fs::File::create(&path)?);
        for (red, delay) in [(0u8, 20), (128, 90), (255, 30)] {
            gif.encode_frame(image::Frame::from_parts(
                RgbaImage::from_pixel(4, 2, Rgba([red, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(delay, 1),
            ))?;
        }
        drop(gif);
        let timeline = Arc::new(asakoview_image::timeline(&path, || true)?.unwrap());
        let (send, commands) = mpsc::channel();
        let mut player = Player::new(timeline.clone(), send);
        let (tx, rx) = async_channel::bounded(1);
        let demand = player.demand.clone();
        player.seek(0.2); // 28 ms：按帧数均分会错误地落到第 1 帧。
        let worker = std::thread::spawn(move || {
            run(
                &path,
                Default::default(),
                Orientation {
                    turns: 1,
                    ..Default::default()
                },
                timeline,
                commands,
                &demand,
                &tx,
            )
        });
        let next_frame = || -> Result<Frame> {
            let Event::Present(frame) = rx.recv_blocking()?? else {
                panic!("三帧小图不应淘汰")
            };
            Ok(frame)
        };
        let a = next_frame()?;
        assert_eq!(a.index, 1);
        player.seek(1.);
        assert!(!player.receive(&a), "较早的请求不应覆盖拖动位置");
        let b = next_frame()?;
        assert!(player.receive(&b) && player.paused);
        assert_eq!(player.current, 2);
        assert_eq!(player.position, Duration::from_millis(140));
        player.seek(0.5);
        assert!(player.receive(&next_frame()?));
        assert!(player.paused && player.current == 1);
        player.set_hidden(true);
        let frozen = player.position();
        player.set_hidden(false);
        assert!(player.paused && player.position() == frozen);
        player.toggle();
        player.set_hidden(true);
        let frozen = player.position();
        std::thread::sleep(Duration::from_millis(110));
        assert_eq!(player.position(), frozen);
        assert!(rx.is_empty() && !player.paused);
        player.set_hidden(false);
        // 继续从选中的帧向后播放，只有抵达末帧才回到片头。
        for next in [2, 0] {
            assert!(player.receive(&next_frame()?));
            assert_eq!(player.current, next);
        }
        player.toggle();
        assert!(player.paused);
        drop(player);
        drop(rx);
        worker.join().unwrap()
    }

    #[test]
    fn eviction_precedes_wait_even_if_hidden_paused_or_redirected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("缓存轮转.gif");
        let mut gif = GifEncoder::new(std::fs::File::create(&path)?);
        for red in 0..132 {
            gif.encode_frame(image::Frame::from_parts(
                RgbaImage::from_pixel(8, 1, Rgba([red, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(1000, 1),
            ))?;
        }
        drop(gif);
        let timeline = Arc::new(asakoview_image::timeline(&path, || true)?.unwrap());
        let (send, commands) = mpsc::channel();
        let (tx, rx) = async_channel::bounded(1);
        let request = |target, wait| {
            send.send(Request {
                rev: 0,
                target,
                pause: true,
                due: Instant::now() + Duration::from_secs(wait),
            })
            .unwrap()
        };
        request(Some(0), 0);
        let worker = std::thread::spawn(move || {
            run(
                &path,
                Default::default(),
                Default::default(),
                timeline,
                commands,
                &Demand::default(),
                &tx,
            )
        });
        let mut ids = vec![];
        for i in 0..128 {
            if i > 0 {
                request(Some(i), 0);
            }
            let Event::Present(frame) = rx.recv_blocking()?? else {
                panic!("未满不淘汰")
            };
            ids.push(frame.pixels.id);
        }
        for (i, id) in ids.iter().take(4).enumerate() {
            // 先命中最老帧，下一次预解码会逐出当前画面；在截止前打断。
            request(Some(i), 0);
            let Event::Present(frame) = rx.recv_blocking()?? else {
                panic!()
            };
            assert_eq!(frame.pixels.id, *id);
            request(Some(128 + i), 60);
            let Event::Evicted(images) = rx.recv_blocking()?? else {
                panic!("应在等候前交接")
            };
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].id, *id);
            request(None, 0);
        }
        drop(send);
        drop(rx);
        worker.join().unwrap()
    }

    #[test]
    fn prefilter_observes_seek_revision_and_deadline() {
        let demand = Demand::default();
        demand.size.store((2 << 32) | 1, Ordering::Relaxed);
        let mut pixels = RgbaImage::new(8, 1);
        pixels[(3, 0)] = Rgba([255, 0, 0, 255]);
        let original = raster::texture(pixels);
        let mut request = Request {
            rev: 0,
            target: Some(0),
            pause: false,
            due: Instant::now() + Duration::from_secs(2),
        };
        let filtered = demand.prepare(&original, request).unwrap();
        assert_eq!(filtered.as_bytes(0).unwrap(), [0, 0, 255, 64, 0, 0, 0, 0]);
        assert_eq!(original.as_bytes(0).unwrap().len(), 32);
        demand.revision.store(1, Ordering::Relaxed);
        assert!(demand.prepare(&original, request).is_none());
        request.rev = 1;
        request.due = Instant::now();
        assert!(demand.prepare(&original, request).is_none());
    }
}
