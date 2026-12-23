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
    Pin,
}

pub(crate) struct Slides {
    pub playing: bool,
    fps: bool,
    rate: u32,
    timer: Option<gpui::Task<()>>,
    deadline: Option<Instant>,
}
impl Default for Slides {
    fn default() -> Self {
        Self {
            playing: false,
            fps: false,
            rate: 3,
            timer: None,
            deadline: None,
        }
    }
}
impl Slides {
    pub(super) fn stop(&mut self) {
        self.playing = false;
        self.cancel();
    }
    fn cancel(&mut self) {
        self.timer = None;
        self.deadline = None;
    }
    fn interval(&self) -> Duration {
        if self.fps {
            Duration::from_secs_f64(1. / self.rate as f64)
        } else {
            Duration::from_secs(self.rate as u64)
        }
    }
}

/// 仅在用户点开详情时读文件头。截断元数据输入和超长字段，避免 MakerNote 挤占 UI。
fn metadata(path: &Path) -> Vec<(String, String)> {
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
                let date = time::OffsetDateTime::from(time);
                rows.push((
                    name.into(),
                    format!(
                        "{} {:02}:{:02}:{:02} UTC",
                        date.date(),
                        date.hour(),
                        date.minute(),
                        date.second()
                    ),
                ));
            }
        }
    }
    let mut bytes = Vec::new();
    if file.take(4 << 20).read_to_end(&mut bytes).is_err() {
        return rows;
    }
    if let Ok(kind) = image::guess_format(&bytes) {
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
        }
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
            Tool::Left => unreachable!(),
            _ => {
                self.modal = Modal::PictureMenu(tool, w.mouse_position().x);
                if tool == Tool::Details && pic(cx, id).details.is_none() {
                    let path = pic(cx, id).path.clone();
                    let job = cx.background_spawn(async move {
                        let rows = metadata(&path);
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
                                && p.path == path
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
        if p.window_hidden
            || self.modal != Modal::None
            || self.drag.is_some()
            || self.nav.reading() != Some(id)
        {
            p.slides.cancel();
            return;
        }
        if p.slides.timer.is_some()
            || p.files.len() < 2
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
        let next = p
            .slides
            .deadline
            .map(|t| t + interval)
            .filter(|&t| t > now)
            .unwrap_or(now + interval);
        p.slides.deadline = Some(next);
        let timer = cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(next.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update_in(cx, |this, w, cx| {
                // 播放中的标签也可能变为非活动分栏。先解绑计时器，重新激活后才能继续。
                if !this.nav.tabs.contains(&id) {
                    return;
                }
                let p = pic_mut(cx, id);
                p.slides.timer = None;
                if this.nav.reading() != Some(id) {
                    p.slides.deadline = None;
                    return;
                }
                if !p.slides.playing
                    || p.window_hidden
                    || this.drag.is_some()
                    || this.modal != Modal::None
                    || p.editor.active()
                {
                    return;
                }
                let next = if p.index + p.visible().len() >= p.files.len() {
                    0
                } else {
                    p.index + p.visible().len()
                };
                this.seek_picture(id, next, w, cx);
            });
        });
        pic_mut(cx, id).slides.timer = Some(timer);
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
                                set_pref(cx, |p| p.sort = sort);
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
                            p.path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    );
                if let Some((_, rows)) = &p.details {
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
                        move |_, _, _, cx| {
                            let s = &mut pic_mut(cx, id).slides;
                            s.fps = fps;
                            s.rate = s.rate.min(60);
                            cx.notify();
                        },
                    )));
                }
                let mut speed = row().justify_between();
                for delta in [-5, -1, 0, 1, 5] {
                    speed = if delta == 0 {
                        speed.child(mono(cx).child(s.rate.to_string()))
                    } else {
                        let label = format!("{delta:+}");
                        speed.child(chip(label.clone(), label, false, t).on_click(cx.listener(
                            move |_, _, _, cx| {
                                let s = &mut pic_mut(cx, id).slides;
                                s.rate = s
                                    .rate
                                    .saturating_add_signed(delta)
                                    .clamp(1, if s.fps { 60 } else { 3600 });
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let p = pic_mut(cx, id);
                            if p.files.len() < 2 {
                                this.notify(tr("文件夹里只有这一张"), cx);
                            } else {
                                p.slides.playing = !p.slides.playing;
                            }
                            this.modal = Modal::None;
                            cx.notify();
                        })),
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
