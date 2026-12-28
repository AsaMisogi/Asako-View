//! 看图工具菜单与文件夹播放。动图帧时钟由 playback 单独管理，不与文件序号耦合。
use super::controls::{chip, set_pref, sorts};
use super::*;
use asakoview_core::config::PictureGround;
use std::io::Read;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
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

/// 仅在用户点开详情时读文件头。截断元数据输入和超长字段，避免 MakerNote 挤占 UI。
fn metadata(path: &Path, decoded_size: Option<(u32, u32)>) -> Vec<(String, String)> {
    let mut rows = vec![(tr("路径").into(), path.display().to_string())];
    let Ok(file) = std::fs::File::open(path) else {
        return rows;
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
    if file.take(512 << 10).read_to_end(&mut bytes).is_err() {
        return rows;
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
        rows.push((
            tr("实际格式").into(),
            if bytes[5] == 2 { "PSB" } else { "PSD" }.into(),
        ));
        rows.push((tr("原始尺寸").into(), format!("{width} × {height} px")));
        rows.push((tr("像素格式").into(), format!("{mode} · {depth} bit")));
        has_size = true;
    } else if let Ok(kind) = image::guess_format(&bytes) {
        rows.push((tr("实际格式").into(), format!("{kind:?}")));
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
    } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        rows.push((tr("实际格式").into(), ext.to_ascii_uppercase()));
    }
    if !has_size && let Some((w, h)) = decoded_size {
        rows.push((tr("原始尺寸").into(), format!("{w} × {h} px")));
    }
    if let Ok(exif) = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes)) {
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
            rows.push((f.tag.to_string(), val));
        }
    }
    rows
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
                    if p.details
                        .as_ref()
                        .is_some_and(|(cached, _)| *cached == path)
                    {
                        cx.notify();
                        return;
                    }
                    let decoded_size = p.assets.get(&path).and_then(|a| a.size);
                    let job = cx.background_spawn(async move {
                        let rows = metadata(&path, decoded_size);
                        (path, rows)
                    });
                    cx.spawn(async move |_, cx| {
                        let (path, rows) = job.await;
                        cx.update(|cx| {
                            let Some(entry) = state(cx).sessions.get_mut(&id) else {
                                return;
                            };
                            let owner = entry.owner;
                            if let Some(p) = entry.picture_mut()
                                && p.menu_original() == path
                            {
                                p.details = Some((path, rows));
                                cx.notify(owner);
                            }
                        });
                    })
                    .detach();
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
        let p = pic(cx, id);
        let t = theme(cx);
        let width = px(match tool {
            Tool::Details => 410.,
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
                list = list
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("图片信息")),
                    )
                    .child(
                        div().px_2().text_color(t.accent).child(
                            p.menu_original()
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    );
                if let Some((path, rows)) = &p.details
                    && path == p.menu_original()
                {
                    for (k, v) in rows {
                        list = list.child(
                            col()
                                .px_2()
                                .py_1()
                                .child(
                                    div()
                                        .text_color(t.muted)
                                        .text_size(ui_size(12.))
                                        .child(k.clone()),
                                )
                                .child(v.clone()),
                        );
                    }
                    list = list.child(chip("copy-info", tr("复制详细信息"), true, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some((_, rows)) = &pic(cx, id).details {
                                let text = rows
                                    .iter()
                                    .map(|(k, v)| format!("{k}: {v}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                this.modal = Modal::None;
                                cx.notify();
                            }
                        }),
                    ));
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
