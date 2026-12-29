//! 看图工具菜单与文件夹播放。动图帧时钟由 playback 单独管理，不与文件序号耦合。
use super::controls::{chip, set_pref, sorts};
use super::*;
use asakoview_core::config::PictureGround;
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
    Sampling,
    Filmstrip,
    Layers,
    FreeRotate,
    Sort,
    Reverse,
    Ground,
    Confine,
    Details,
    Slides,
    Left,
    FlipX,
    FlipY,
    Pin,
}

pub(crate) struct Slides {
    pub playing: bool,
    fps: bool,
    seconds: u32,
    frames: u32,
    timer: Option<gpui::Task<()>>,
    scheduled: Option<gpui::EntityId>,
    deadline: Option<Instant>,
}
impl Default for Slides {
    fn default() -> Self {
        Self {
            playing: false,
            fps: false,
            seconds: 3,
            frames: 24,
            timer: None,
            scheduled: None,
            deadline: None,
        }
    }
}
impl Slides {
    #[cfg(feature = "smoke")]
    pub(crate) fn scheduled(&self) -> bool {
        self.scheduled.is_some() && self.deadline.is_some()
    }
    pub(super) fn stop(&mut self) {
        self.playing = false;
        self.cancel();
    }
    pub(super) fn cancel(&mut self) {
        self.timer = None;
        self.scheduled = None;
        self.deadline = None;
    }
    pub(super) fn fast(&self) -> bool {
        self.playing && self.fps && self.frames >= 20
    }
    fn rate(&self) -> u32 {
        if self.fps { self.frames } else { self.seconds }
    }
    fn valid_rate(&self, text: &str) -> Option<u32> {
        text.trim()
            .parse()
            .ok()
            .filter(|n| (1..=if self.fps { 60 } else { 3600 }).contains(n))
    }
    fn interval(&self) -> Duration {
        if self.fps {
            Duration::from_secs_f64(1. / self.frames as f64)
        } else {
            Duration::from_secs(self.seconds as u64)
        }
    }
}

#[test]
fn slideshow_units_keep_independent_rates_and_limits() {
    let mut s = Slides::default();
    assert_eq!(s.interval(), Duration::from_secs(3));
    assert_eq!(s.valid_rate(" 3600 "), Some(3600));
    assert_eq!(s.valid_rate("3601"), None);
    s.fps = true;
    assert_eq!(s.rate(), 24);
    for text in ["0", "61", "-1", "3.5", ""] {
        assert_eq!(s.valid_rate(text), None);
    }
    for rate in [12, 24, 30, 45, 60] {
        s.frames = s.valid_rate(&rate.to_string()).unwrap();
        assert_eq!(s.interval(), Duration::from_secs_f64(1. / rate as f64));
    }
    s.fps = false;
    assert_eq!(s.rate(), 3);
}

#[cfg(windows)]
fn local_offset() -> Option<time::UtcOffset> {
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let (mut sys, mut loc) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        GetSystemTime(&mut sys);
        GetLocalTime(&mut loc);
    }
    let to_dt = |t: windows_sys::Win32::Foundation::SYSTEMTIME| -> Option<time::PrimitiveDateTime> {
        let month = time::Month::try_from(t.wMonth as u8).ok()?;
        let date = time::Date::from_calendar_date(t.wYear as i32, month, t.wDay as u8).ok()?;
        let tm = time::Time::from_hms(t.wHour as u8, t.wMinute as u8, t.wSecond as u8).ok()?;
        Some(time::PrimitiveDateTime::new(date, tm))
    };
    let diff = (to_dt(loc)? - to_dt(sys)?).whole_seconds();
    let mins = ((diff + if diff >= 0 { 30 } else { -30 }) / 60) as i32;
    time::UtcOffset::from_whole_seconds(mins * 60).ok()
}

fn format_time(t: std::time::SystemTime) -> String {
    let utc = time::OffsetDateTime::from(t);
    #[cfg(windows)]
    if let Some(offset) = local_offset() {
        let dt = utc.to_offset(offset);
        return format!(
            "{} {:02}:{:02}:{:02}",
            dt.date(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
    }
    format!(
        "{} {:02}:{:02}:{:02} UTC",
        utc.date(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

use asakoview_image::edit::SourceStamp;

#[derive(Default)]
struct Metadata {
    rows: Vec<(String, String)>,
    raw: Vec<(String, String)>,
    location: Option<gps::Location>,
}

pub(super) struct Details {
    tab: TabId,
    path: PathBuf,
    stamp: Option<SourceStamp>,
    data: Option<Metadata>,
    expanded: bool,
    changed: bool,
}
impl Details {
    pub(super) fn renamed(&mut self, key: &Path, new: &Path, stamp: SourceStamp) -> bool {
        if file_key(&self.path) != key {
            return false;
        }
        // 跨窗改名时旧路径的异步结果会被拒收。对尚未完成或版本不符的详情按新路径重读；
        // 已有同版 EXIF 则原位更新扩展名，保留展开状态、地图缩放和位置。
        if self.data.is_none() || self.changed || self.stamp != Some(stamp) {
            return true;
        }
        self.path = new.into();
        self.stamp = Some(stamp);
        if let Some(data) = &mut self.data {
            data.rows.retain(|(k, _)| k != tr("文件扩展名"));
            if let Some(ext) = new.extension() {
                data.rows.insert(
                    0,
                    (tr("文件扩展名").into(), ext.to_string_lossy().into_owned()),
                );
            }
        }
        false
    }
}
impl Picture {
    pub(crate) fn detail_target(&self, tab: TabId) -> Option<(PathBuf, Option<SourceStamp>)> {
        let d = self
            .details
            .as_ref()
            .filter(|d| d.tab == tab && !d.changed)?;
        Some((d.path.clone(), d.stamp))
    }
    pub(super) fn location(&self) -> Option<&gps::Location> {
        self.details.as_ref()?.data.as_ref()?.location.as_ref()
    }
}
/// 路径中间省略，保留盘符与文件名末尾；复制始终取原路径，不回读显示文本。
fn compact_path(path: &Path, max: usize) -> String {
    let text = path.to_string_lossy();
    let len = text.chars().count();
    if len <= max {
        return text.into_owned();
    }
    let head = max / 3;
    let tail = max - head - 1;
    format!(
        "{}…{}",
        text.chars().take(head).collect::<String>(),
        text.chars().skip(len - tail).collect::<String>()
    )
}
/// 仅在用户点开详情时读文件头。截断元数据输入和超长字段，避免 MakerNote 挤占 UI。
fn metadata(path: &Path, decoded_size: Option<(u32, u32)>) -> Metadata {
    let mut result = Metadata::default();
    let rows = &mut result.rows;
    if let Some(ext) = path.extension() {
        rows.push((tr("文件扩展名").into(), ext.to_string_lossy().into_owned()));
    }
    let probe = asakoview_image::probe_file(path).ok();
    rows.push((
        tr("检测格式").into(),
        probe
            .as_ref()
            .map(diagnostics::container)
            .unwrap_or_else(|| tr("未识别").into()),
    ));
    let Ok(mut file) = std::fs::File::open(path) else {
        return result;
    };
    if let Ok(m) = file.metadata() {
        rows.push((
            tr("大小").into(),
            format!("{} B  ·  {:.2} MiB", m.len(), m.len() as f64 / 1048576.),
        ));
        for (name, time) in [
            (tr("创建时间"), m.created()),
            (tr("修改时间"), m.modified()),
        ] {
            if let Ok(time) = time {
                rows.push((name.into(), format_time(time)));
            }
        }
    }
    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take(512 << 10)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return result;
    }
    let mut has_size = false;
    if bytes.len() >= 26 && bytes.starts_with(b"8BPS") {
        let height = u32::from_be_bytes(bytes[14..18].try_into().unwrap());
        let width = u32::from_be_bytes(bytes[18..22].try_into().unwrap());
        let depth = u16::from_be_bytes([bytes[22], bytes[23]]);
        let mode = match u16::from_be_bytes([bytes[24], bytes[25]]) {
            0 => "Bitmap",
            1 => "Gray",
            2 => "Indexed",
            3 => "RGB",
            4 => "CMYK",
            7 => "Multichannel",
            8 => "Duotone",
            9 => "Lab",
            _ => "Unknown",
        };
        rows.push((tr("原始尺寸").into(), format!("{width} × {height} px")));
        rows.push((tr("像素格式").into(), format!("{mode} · {depth} bit")));
        has_size = true;
    } else if let Ok(kind) = image::guess_format(&bytes) {
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), kind);
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(16 << 20);
        reader.limits(limits);
        if let Ok(decoder) = reader.into_decoder() {
            use image::ImageDecoder;
            rows.push((
                tr("原始尺寸").into(),
                format!("{} × {} px", decoder.dimensions().0, decoder.dimensions().1),
            ));
            rows.push((
                tr("像素格式").into(),
                format!("{:?}", decoder.original_color_type()),
            ));
            has_size = true;
        }
    }
    if !has_size && let Some((w, h)) = probe.and_then(|p| p.dimensions).or(decoded_size) {
        rows.push((tr("原始尺寸").into(), format!("{w} × {h} px")));
    }
    // 大 WebP/PNG 的 EXIF 可能在像素块之后，HEIF 也可能引用远端偏移。
    // 由容器读取器流式跳过像素；TIFF 分支会 read_to_end，不能把整份大 RAW 读入内存。
    let reader = exif::Reader::new();
    let exif = if bytes.starts_with(b"II") || bytes.starts_with(b"MM") {
        reader.read_from_container(&mut std::io::Cursor::new(bytes))
    } else if file.rewind().is_ok() {
        reader.read_from_container(&mut std::io::BufReader::new(file))
    } else {
        return result;
    };
    if let Ok(exif) = exif {
        // 定向查询发生在原始行截断之前；不从本地化展示串反推数值。
        result.location = gps::Location::read(&exif);
        use exif::{In, Tag};
        let get = |tag| {
            exif.get_field(tag, In::PRIMARY)
                .map(|f| {
                    f.display_value()
                        .with_unit(&exif)
                        .to_string()
                        .trim_matches('"')
                        .chars()
                        .take(100)
                        .collect::<String>()
                })
                .filter(|s| !s.is_empty())
        };
        let mut camera = get(Tag::Model).unwrap_or_default();
        if let Some(make) = get(Tag::Make)
            && !camera.to_lowercase().starts_with(&make.to_lowercase())
        {
            camera = format!("{make} {camera}").trim().into();
        }
        let exposure = [
            get(Tag::FNumber),
            get(Tag::ExposureTime),
            get(Tag::PhotographicSensitivity).map(|v| format!("ISO {v}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("  ·  ");
        for (label, value) in [
            (tr("相机"), Some(camera)),
            (tr("镜头"), get(Tag::LensModel)),
            (tr("曝光"), Some(exposure)),
            (tr("焦距"), get(Tag::FocalLength)),
        ] {
            if let Some(v) = value.filter(|v| !v.is_empty()) {
                rows.push((label.into(), v));
            }
        }
        for f in exif
            .fields()
            .filter(|f| f.ifd_num == exif::In::PRIMARY)
            .take(160)
        {
            let val = match &f.value {
                exif::Value::Undefined(v, _) if v.len() > 256 => format!("{} B", v.len()),
                v if v.iter_uint().is_some_and(|a| a.len() > 256) => "…".into(),
                _ => f
                    .display_value()
                    .with_unit(&exif)
                    .to_string()
                    .chars()
                    .take(300)
                    .collect(),
            };
            result.raw.push((f.tag.to_string(), val));
        }
    }
    result
}

/// 标签内单独保存捕获对象。渲染、复制、F2 及后台回填都不再查询当前页或鼠标。
pub(super) fn load_details(id: TabId, path: PathBuf, stamp: Option<SourceStamp>, cx: &mut App) {
    let p = pic_mut(cx, id);
    let decoded_size = p.assets.get(&path).and_then(|a| a.size);
    p.details = Some(Details {
        tab: id,
        path: path.clone(),
        stamp,
        data: None,
        expanded: false,
        changed: false,
    });
    let job = cx.background_spawn(async move {
        let before = SourceStamp::read(&path).ok();
        let data = metadata(&path, decoded_size);
        let changed = stamp.is_some() && stamp != before || SourceStamp::read(&path).ok() != before;
        (path, before, data, changed)
    });
    cx.spawn(async move |cx| {
        let (path, before, data, changed) = job.await;
        cx.update(|cx| {
            let Some(entry) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = entry.owner;
            if let Some(d) = entry.picture_mut().and_then(|p| p.details.as_mut())
                && d.path == path
                && d.stamp == stamp
            {
                d.changed = changed;
                d.stamp = before;
                if !changed {
                    d.data = Some(data);
                }
                cx.notify(owner);
            }
        });
    })
    .detach();
}

impl WorkspaceWindow {
    pub(super) fn use_picture_tool(
        &mut self,
        id: TabId,
        tool: Tool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tool {
            Tool::Filmstrip => {
                let f = &mut pic_mut(cx, id).filmstrip;
                f.open = !f.open;
                cx.notify();
            }
            Tool::Layers => {
                let l = &mut pic_mut(cx, id).layers;
                l.open = !l.open;
                cx.notify();
            }
            Tool::Reverse => set_pref(cx, |p| p.descending = !p.descending),
            Tool::Confine => set_pref(cx, |p| p.confined = !p.confined),
            Tool::Pin => {
                set_pref(cx, |p| p.pinned_bar = !p.pinned_bar);
                self.pulse_hud(cx);
            }
            Tool::Left | Tool::FlipX | Tool::FlipY => unreachable!(),
            _ => {
                self.modal = Modal::PictureMenu(tool, w.mouse_position().x);
                if tool == Tool::Slides {
                    self.field.set(&pic(cx, id).slides.rate().to_string());
                    w.focus(&self.focus, cx);
                }
                if tool == Tool::Details {
                    let p = pic(cx, id);
                    let path = p.menu_original().to_path_buf();
                    let stamp = p.stamp_for(&path);
                    load_details(id, path, stamp, cx);
                }
            }
        }
    }
    /// 按回车和点播放共用校验。两个单位各自记住上次的有效值，切换不互相覆盖。
    pub(crate) fn apply_slides(&mut self, toggle: bool, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else {
            return;
        };
        let p = pic_mut(cx, id);
        if toggle && p.slides.playing {
            p.slides.stop();
        } else {
            let Some(rate) = p.slides.valid_rate(&self.field.value) else {
                let hint = if p.slides.fps {
                    tr("请输入 1 至 60 的整数")
                } else {
                    tr("请输入 1 至 3600 的整数")
                };
                self.notify(hint, cx);
                return;
            };
            if p.slides.fps {
                p.slides.frames = rate;
            } else {
                p.slides.seconds = rate;
            }
            if p.files.len() < 2 {
                let hint = if p.gallery {
                    tr("图集里只有这一张")
                } else {
                    tr("文件夹里只有这一张")
                };
                self.notify(hint, cx);
                return;
            }
            p.slides.cancel();
            p.slides.playing = true;
        }
        self.modal = Modal::None;
        cx.notify();
    }
    /// 每次只安排一个下一帧。当前帧没画出来就等它，慢盘不积压任务、不跳图追时间。
    pub(in crate::picture) fn slide_tick(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic_mut(cx, id);
        if !p.slides.playing {
            return;
        }
        if p.turns.pending()
            || p.window_hidden
            || self.modal != Modal::None
            || self.drag.is_some()
            || self.nav.reading() != Some(id)
        {
            p.slides.cancel();
            return;
        }
        if let Some(owner) = p.slides.scheduled {
            if owner == self.entity_id {
                return;
            }
            // 标签拆到另一扇窗后，原来的帧回调无权再推进索引。
            p.slides.cancel();
        }
        if p.files.len() < 2
            || !p.visible().iter().all(|k| {
                p.assets
                    .get(k)
                    .is_some_and(|a| a.preview.is_some() || a.error.is_some())
            })
        {
            return;
        }
        let now = Instant::now();
        let interval = p.slides.interval();
        let fast = p.slides.fast();
        // 读图落后一整拍时重新对齐，不补跳、不追帧。低速看图则保证每张完整停留。
        let next = p
            .slides
            .deadline
            .map(|t| t + interval)
            .filter(|t| *t > now)
            .unwrap_or_else(|| {
                if fast && p.slides.deadline.is_some() {
                    now
                } else {
                    now + interval
                }
            });
        p.slides.deadline = Some(next);
        p.slides.scheduled = Some(self.entity_id);
        if fast {
            cx.on_next_frame(w, move |this, w, cx| this.advance_slide(id, next, w, cx));
        } else {
            let timer = cx.spawn_in(w, async move |this, cx| {
                cx.background_executor()
                    .timer(next.saturating_duration_since(Instant::now()))
                    .await;
                let _ = this.update_in(cx, |this, w, cx| this.advance_slide(id, next, w, cx));
            });
            pic_mut(cx, id).slides.timer = Some(timer);
        }
    }
    fn advance_slide(
        &mut self,
        id: TabId,
        deadline: Instant,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.nav.tabs.contains(&id) {
            return;
        }
        let p = pic_mut(cx, id);
        if p.slides.scheduled != Some(self.entity_id) || p.slides.deadline != Some(deadline) {
            return;
        }
        if self.nav.reading() != Some(id)
            || p.window_hidden
            || self.drag.is_some()
            || self.modal != Modal::None
            || p.editor.active()
            || p.files.len() < 2
        {
            p.slides.cancel();
            return;
        }
        // 利用系统垂直同步，未到时间只续订回调，不刷新整窗。留 1 ms 余量吸收帧间抖动。
        if p.slides.fast() && Instant::now() + Duration::from_millis(1) < deadline {
            cx.on_next_frame(w, move |this, w, cx| {
                this.advance_slide(id, deadline, w, cx)
            });
            return;
        }
        p.slides.scheduled = None;
        p.slides.timer = None;
        let next = p.neighbour(true, 1);
        // 自动推进沿用原节拍；手动跳转走 seek_picture，撤销旧回调并从新组重新计时。
        p.forward = true; // 幻灯片从末页循环到首页也仍然向前预热。
        self.move_picture(id, next, w, cx);
    }
    pub(crate) fn picture_menu(
        &self,
        id: TabId,
        tool: Tool,
        x: Pixels,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        if tool == Tool::FreeRotate {
            return self.rotation_menu(id, x, w, cx);
        }
        let t = theme(cx);
        let width = px(match tool {
            Tool::Details => 458.,
            Tool::Sampling => 254.,
            Tool::Slides => 270.,
            _ => 168.,
        } * prefs(cx).ui_font_scale.max(1.))
        .min(w.viewport_size().width - px(20.));
        let left = (x - width * 0.5).clamp(
            px(8.),
            (w.viewport_size().width - width - px(8.)).max(px(8.)),
        );
        let top = px(self.header(cx) + 5.);
        let mut list = col()
            .id("picture-tools")
            .text_size(ui_size(13.))
            .p_2()
            .gap_1()
            .max_h((w.viewport_size().height - top - px(16.)).max(px(60.)))
            .overflow_y_scroll();
        if tool == Tool::Sampling {
            let current = prefs(cx).pictures.sampling;
            for (mode, label) in sampling::choices() {
                list = list.child(
                    chip(label, label, current == mode, t)
                        .justify_between()
                        .when(current == mode, |d| d.child(icon("check", 15.)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.modal = Modal::None;
                            set_pref(cx, |p| p.sampling = mode);
                            cx.notify();
                        })),
                );
            }
            return panel(t)
                .absolute()
                .top(top)
                .left(left)
                .w(width)
                .occlude()
                .child(list);
        }
        let p = pic(cx, id);
        match tool {
            Tool::Sort => {
                for (sort, label) in sorts() {
                    list = list.child(
                        chip(label, label, p.prefs.sort == sort, t)
                            .justify_start()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.modal = Modal::None;
                                // 只允许仍在显示原文件夹的菜单更新全局排序。显式图集的顺序由提供方决定。
                                if this.nav.reading() == Some(id) && pic(cx, id).sortable() {
                                    set_pref(cx, |p| p.sort = sort);
                                }
                            })),
                    );
                }
            }
            Tool::Ground => {
                use PictureGround::*;
                for (ground, label) in [
                    (White, tr("纯白")),
                    (Black, tr("纯黑")),
                    (Theme, tr("主题色")),
                    (Transparent, tr("透明底")),
                    (DarkTransparent, tr("暗色透明底")),
                ] {
                    list = list.child(
                        chip(label, label, p.prefs.ground == ground, t)
                            .justify_start()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.modal = Modal::None;
                                set_pref(cx, |p| p.ground = ground);
                            })),
                    );
                }
            }
            Tool::Details => {
                let Some(d) = p.details.as_ref().filter(|d| d.tab == id) else {
                    return div();
                };
                let path = d.path.clone();
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let display = compact_path(&path, (f32::from(width) / 9.) as usize);
                let reveal = path.clone();
                let mut head = col().gap_1().px_2().py_1();
                if self.modal == Modal::Rename {
                    head = head.child(self.rename_field(cx));
                } else {
                    head = head.child(
                        row()
                            .gap_2()
                            .child(
                                div()
                                    .id("info-name")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ui_size(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name)
                                    .on_click(cx.listener(|v, e: &gpui::ClickEvent, w, cx| {
                                        if e.click_count() == 2 {
                                            v.quick_rename(w, cx)
                                        }
                                    })),
                            )
                            .child(
                                chip("edit-name", tr("重命名"), false, t)
                                    .gap_1()
                                    .child(icon("ink", 15.))
                                    .on_click(cx.listener(|v, _, w, cx| v.quick_rename(w, cx))),
                            ),
                    );
                }
                head = head
                    .child(
                        div()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(display),
                    )
                    .child(
                        row()
                            .gap_1()
                            .flex_wrap()
                            .child(
                                chip("path-copy", tr("复制完整路径"), true, t)
                                    .gap_1()
                                    .child(icon("copy", 14.))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        state(cx).next_copy();
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            path.display().to_string(),
                                        ));
                                    })),
                            )
                            .child(
                                chip("path-open", tr("打开所在目录"), false, t).on_click(
                                    cx.listener(move |_, _, _, cx| cx.reveal_path(&reveal)),
                                ),
                            ),
                    );
                list = list.gap_2().child(head);
                if d.changed {
                    list = list.child(tr("文件已更改，请重新打开后再试"));
                } else if let Some(data) = &d.data {
                    let mut summary = col().bg(t.chrome).rounded_md().gap_1().p_2();
                    for (key, value) in &data.rows {
                        summary = summary.child(
                            row()
                                .gap_2()
                                .items_start()
                                .child(
                                    div()
                                        .w(px(108.))
                                        .flex_none()
                                        .text_color(t.muted)
                                        .child(key.clone()),
                                )
                                .child(div().flex_1().min_w_0().child(value.clone())),
                        );
                    }
                    list = list.child(summary);
                    if let Some(gps) = &data.location {
                        list = list.child(self.location_card(gps, cx));
                    }
                    list = list.child(
                        row()
                            .justify_between()
                            .when(!data.raw.is_empty(), |r| {
                                r.child(
                                    chip(
                                        "raw",
                                        format!("{}  ·  {}", tr("原始 EXIF"), data.raw.len()),
                                        d.expanded,
                                        t,
                                    )
                                    .gap_1()
                                    .child(icon(if d.expanded { "down" } else { "next" }, 14.))
                                    .on_click(cx.listener(
                                        move |_, _, _, cx| {
                                            if let Some(d) = &mut pic_mut(cx, id).details {
                                                d.expanded = !d.expanded;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .child(chip("copy-info", tr("复制详细信息"), false, t).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let Some(d) = pic(cx, id).details.as_ref() else {
                                        return;
                                    };
                                    let Some(data) = d.data.as_ref() else { return };
                                    let text = std::iter::once(format!(
                                        "{}: {}",
                                        tr("路径"),
                                        d.path.display()
                                    ))
                                    .chain(
                                        data.rows
                                            .iter()
                                            .chain(&data.raw)
                                            .map(|(k, v)| format!("{k}: {v}")),
                                    )
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                    state(cx).next_copy();
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                }),
                            )),
                    );
                    if d.expanded {
                        for (key, value) in &data.raw {
                            list = list.child(
                                col()
                                    .px_2()
                                    .child(div().text_color(t.muted).child(key.clone()))
                                    .child(value.clone()),
                            );
                        }
                    }
                } else {
                    list = list.child("…");
                }
            }
            Tool::Slides => {
                let s = &p.slides;
                let mut units = row().gap_1();
                for (fps, label) in [(false, tr("秒 / 张")), (true, "FPS")] {
                    units = units.child(chip(label, label, s.fps == fps, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let s = &mut pic_mut(cx, id).slides;
                            if let Some(value) = s.valid_rate(&this.field.value) {
                                if s.fps {
                                    s.frames = value;
                                } else {
                                    s.seconds = value;
                                }
                            }
                            s.fps = fps;
                            this.field.set(&s.rate().to_string());
                            cx.notify();
                        },
                    )));
                }
                let mut presets = row().gap_1();
                for rate in if s.fps {
                    [24, 30, 45, 60]
                } else {
                    [1, 3, 5, 10]
                } {
                    let label = rate.to_string();
                    presets = presets.child(
                        chip(
                            format!("rate-{rate}"),
                            label.clone(),
                            label == self.field.value,
                            t,
                        )
                        .flex_1()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.field.set(&label);
                            cx.notify();
                        })),
                    );
                }
                let mut speed = row().gap_2();
                for delta in [-1, 0, 1] {
                    speed = if delta == 0 {
                        speed.child(
                            row()
                                .flex_1()
                                .rounded_md()
                                .px_2()
                                .border_1()
                                .border_color(t.accent)
                                .child(self.editor(if s.fps { "1–60" } else { "1–3600" }, cx))
                                .child(div().text_color(t.muted).child(if s.fps {
                                    "FPS"
                                } else {
                                    tr("秒 / 张")
                                })),
                        )
                    } else {
                        let label = if delta < 0 { "−" } else { "+" };
                        speed.child(chip(label, label, false, t).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let s = &pic(cx, id).slides;
                                let n = s
                                    .valid_rate(&this.field.value)
                                    .unwrap_or(s.rate())
                                    .saturating_add_signed(delta)
                                    .clamp(1, if s.fps { 60 } else { 3600 });
                                this.field.set(&n.to_string());
                                cx.notify();
                            },
                        )))
                    };
                }
                let mut order = row().gap_1();
                for (desc, label) in [(false, tr("升序 ↑")), (true, tr("降序 ↓"))] {
                    order =
                        order.child(chip(label, label, p.prefs.descending == desc, t).on_click(
                            cx.listener(move |_, _, _, cx| set_pref(cx, |p| p.descending = desc)),
                        ));
                }
                list = list
                    .child(row().justify_between().child(tr("循环播放")).child(units))
                    .child(speed)
                    .child(presets)
                    .child(row().justify_between().child(tr("排序")).child(order))
                    .child(
                        chip(
                            "start-slides",
                            if s.playing {
                                tr("停止播放")
                            } else {
                                tr("开始播放")
                            },
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.apply_slides(true, cx))),
                    );
            }
            _ => {}
        }
        panel(t)
            .absolute()
            .top(top)
            .left(left)
            .w(width)
            .occlude()
            .child(list)
    }
}
