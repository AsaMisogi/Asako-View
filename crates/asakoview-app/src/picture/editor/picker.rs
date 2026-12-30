//! 一个按下对应一个采样会话。原图 ROI 同时供放大镜和读数使用，
//! 读数与前景色完全独立；抬起后只能把最终像素应用到原来的目标一次。
use super::*;
use engine::SampleRegion;
type Pixel = (i64, i64);
pub(super) struct Session {
    serial: u64,
    tool: Tool,
    layer: Option<LayerId>,
    epoch: u64,
    down: Point<Pixels>,
    previous: [u8; 4],
    merged: bool,
    expanded: bool,
    released: bool,
    running: bool,
    point: Option<Pixel>,
    roi: Option<SampleRegion>,
}
fn pixel(e: &Editor, pos: Point<Pixels>) -> Option<Pixel> {
    let (x, y) = e.stage.inverse(pos);
    let (w, h) = e.doc()?.dimensions();
    (e.stage.view.contains(&pos)
        && e.stage.frame.contains(&pos)
        && x >= 0.
        && x < w as f64
        && y >= 0.
        && y < h as f64)
        .then_some((x.floor() as i64, y.floor() as i64))
}
impl Session {
    fn value(&self) -> Option<[u8; 4]> {
        let (x, y) = self.point?;
        let r = self.roi.as_ref()?;
        // ROI 宽 49，四周留 8px 余量，任意旋转时 11×11 角点仍在缓存内。
        let (u, v) = (x - r.origin.0, y - r.origin.1);
        if !(8..41).contains(&u) || !(8..41).contains(&v) {
            return None;
        }
        r.get(u as u32, v as u32)
    }
    fn valid(&self, e: &Editor) -> bool {
        self.tool == e.tool
            && self.layer == e.doc().and_then(EditDocument::selected)
            && self.epoch == e.tiles.epoch
            && self.merged == e.options.merged
            && e.editable()
    }
}
pub(super) fn begin(id: TabId, pos: Point<Pixels>, cx: &mut Cx) -> Result<()> {
    let e = &mut pic_mut(cx, id).editor;
    let Some(pt) = pixel(e, pos) else {
        return Ok(());
    };
    let serial = next_revision();
    let rev = e.revision;
    e.picker = Some(Session {
        serial,
        tool: e.tool,
        layer: e.doc().unwrap().selected(),
        epoch: e.tiles.epoch,
        down: pos,
        previous: e.options.color,
        merged: e.options.merged,
        expanded: false,
        released: false,
        running: false,
        point: Some(pt),
        roi: None,
    });
    e.stage.cursor = Some(pos);
    e.gesture = Some(Gesture::Pick);
    e.input_frame.applied(pos, false);
    pump(id, cx);
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        cx.update(|cx| {
            if let Some(e) = pending(cx, id, rev)
                && let Some(s) = &mut e.picker
                && s.serial == serial
                && !s.released
                && !s.expanded
            {
                s.expanded = true;
                cx.notify(tab(cx, id).owner);
            }
        });
    })
    .detach();
    Ok(())
}
impl Editor {
    pub(super) fn pick_point(&mut self, pos: Point<Pixels>) {
        let pt = pixel(self, pos);
        if let Some(s) = &mut self.picker {
            let d = pos - s.down;
            s.expanded |= f32::from(d.x).hypot(f32::from(d.y)) > 2.;
            s.point = pt;
            self.stage.cursor = Some(pos);
        }
    }
    pub(super) fn end_pick(&mut self) {
        if let Some(s) = &mut self.picker {
            s.released = true;
            if s.point.is_none() {
                self.picker = None;
            }
        }
    }
    // 临时吸管只借用属性栏，不写 panel，不冲掉原来的工具、滚动位置和图层焦点。
    pub(super) fn show_sample(&self) -> bool {
        self.picker
            .as_ref()
            .is_some_and(|s| s.expanded && !s.released)
    }
    pub(super) fn lens(&self) -> Option<Div> {
        let s = self.picker.as_ref()?;
        if !s.expanded || s.released {
            return None;
        }
        let (x, y) = s.point?;
        let view = self.stage.view;
        let pos = self.stage.cursor? - view.origin;
        let position = |at: Pixels, edge: Pixels, length: f32| {
            let far = at + px(20.);
            let left = if far + px(length) <= edge {
                far
            } else {
                at - px(length + 20.)
            };
            left.max(px(0.)).min((edge - px(length)).max(px(0.)))
        };
        let mut lens = col()
            .absolute()
            .left(position(pos.x, view.size.width, 158.))
            .top(position(pos.y, view.size.height, 204.))
            .w(px(158.))
            .p(px(8.))
            .gap_1()
            .rounded(px(12.))
            .shadow_lg()
            .bg(rgba(0x171a22fa))
            .text_color(rgb(0xffffff))
            .text_size(ui_size(12.));
        let Some(color) = s.value() else {
            return Some(lens.child(tr("取色中…")));
        };
        let r = s.roi.as_ref()?;
        let inv = self.stage.transform?.inverse;
        let a = inv.map((0., 0.));
        let cells: [Option<[u8; 4]>; 121] = std::array::from_fn(|i| {
            let (u, v) = inv.map(((i % 11) as f64 - 5., (i / 11) as f64 - 5.));
            r.get(
                (x - r.origin.0 + (u - a.0).round() as i64) as u32,
                (y - r.origin.1 + (v - a.1).round() as i64) as u32,
            )
        });
        let glass = gpui::canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                let width = b.size.width / 11.;
                for (i, c) in cells.iter().enumerate() {
                    let p = b.origin + point(width * (i % 11) as f32, width * (i / 11) as f32);
                    let rect = Bounds::new(p, size(width, width));
                    let ground = if i % 2 == 0 { 0x8f9299 } else { 0xc9cbd0 };
                    w.paint_quad(gpui::fill(rect, rgb(ground)));
                    if let Some(c) = c {
                        w.paint_quad(
                            gpui::fill(rect, rgba(u32::from_be_bytes(*c)))
                                .border_color(rgba(0x11111122))
                                .border_widths(px(0.5)),
                        );
                    }
                }
                for (pad, c) in [(2., 0x090a0c), (0., 0xffffff)] {
                    let v = width + px(pad * 2.);
                    w.paint_quad(
                        gpui::outline(
                            Bounds::centered_at(b.center(), size(v, v)),
                            rgb(c),
                            Default::default(),
                        )
                        .corner_radii(v * 0.5)
                        .border_widths(px(2.)),
                    );
                }
            },
        )
        .size(px(142.));
        let swatch = |c| {
            div()
                .size(px(16.))
                .rounded(px(3.))
                .border_1()
                .border_color(rgba(0xffffff77))
                .bg(rgba(u32::from_be_bytes(c)))
        };
        lens = lens
            .child(glass)
            .child(
                row()
                    .gap_1()
                    .child(swatch(s.previous))
                    .child(swatch(color))
                    .child(engine::color::color_info(color).hex),
            )
            .child(format!("X {x}   Y {y}"));
        Some(lens)
    }
}
pub(super) fn pump(id: TabId, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(s) = &e.picker else { return };
    if !s.valid(e) {
        e.picker = None;
        return;
    }
    let Some((x, y)) = s.point else { return };
    let rev = e.revision;
    if let Some(color) = s.value() {
        if s.released {
            e.picker = None;
            e.set_color(color);
            e.sampled = Some(color);
            finish(id, rev, Ok(()), cx);
        }
        return;
    }
    if s.running {
        return;
    }
    let (serial, merged) = (s.serial, s.merged);
    let doc = e.doc().unwrap().clone();
    let src = e.preview.as_ref().unwrap().full.clone();
    e.picker.as_mut().unwrap().running = true;
    let job =
        cx.background_spawn(async move { engine::sample_region(&doc, &src, x, y, 49, merged) });
    cx.spawn(async move |cx| {
        let result = job.await;
        cx.update(|cx| {
            let Some(e) = pending(cx, id, rev) else {
                return;
            };
            let Some(s) = &mut e.picker else { return };
            if s.serial != serial {
                return;
            }
            s.running = false;
            match result {
                Ok(Some(roi)) => s.roi = Some(roi),
                _ if s.point != Some((x, y)) => {}
                _ => {
                    e.notice = tr("取色失败，请重试").into();
                    e.picker = None;
                }
            }
            pump(id, cx);
            cx.notify(tab(cx, id).owner);
        })
    })
    .detach();
}
impl ui::Controls<'_, '_> {
    pub(super) fn picker_panel(&self) -> Div {
        let Self { cx, e, t, .. } = *self;
        let color = e
            .picker
            .as_ref()
            .and_then(Session::value)
            .or(e.sampled)
            .unwrap_or(e.options.color);
        let info = engine::color::color_info(color);
        let name = if info.alpha == 0 {
            tr("透明").to_string()
        } else {
            trf!("约 · {}", tr(info.name))
        };
        let mut body = col()
            .gap(px(7.))
            .child(self.pair([
                (tr("合并可见层"), Action::Merged(true)),
                (tr("原图"), Action::Merged(false)),
            ]))
            .child(
                div()
                    .w_full()
                    .h(px(66.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.line)
                    .bg(rgba(u32::from_be_bytes(color))),
            )
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ui_size(15.))
                            .child(name),
                    )
                    .child(div().text_color(t.muted).child(
                        if e.picker.as_ref().is_some_and(|s| s.value().is_none()) {
                            tr("取色中…")
                        } else {
                            tr("点击复制")
                        },
                    )),
            );
        let [rgb, alpha, hsl, hsv, cmyk] = info.formatted();
        let mut values = vec![("HEX", info.hex)];
        if info.alpha < 255 {
            values.push(("HEXA", info.hex_alpha));
        }
        values.extend([
            ("RGB", rgb),
            ("Alpha", alpha),
            ("HSL", hsl),
            ("HSV", hsv),
            (tr("参考 CMYK"), cmyk),
        ]);
        for (index, (label, value)) in values.into_iter().enumerate() {
            let line = row()
                .id(("sample", index))
                .w_full()
                .flex_none()
                .min_h(px(30.))
                .rounded_md()
                .px_1()
                .justify_between()
                .cursor_pointer()
                .hover(move |d| d.bg(t.soft).text_color(t.accent))
                .child(div().text_color(t.muted).child(label))
                .child(mono(cx).child(value.clone()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    state(cx).next_copy();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()));
                    v.notify(tr("已复制色值"), cx);
                }));
            body = body.child(line);
        }
        body.child(self.heading(tr("颜色"))).child(self.color(true))
    }
}

#[test]
fn names_and_values_include_alpha_and_all_locales() {
    let table = include_str!("../../../locales.tsv");
    let keys: std::collections::HashSet<_> = table
        .lines()
        .skip(1)
        .map(|l| {
            let cols = l.split('\t').collect::<Vec<_>>();
            assert!(cols.len() == 4 && cols.iter().all(|s| !s.trim().is_empty()));
            cols[0]
        })
        .collect();
    assert_eq!(keys.len(), table.lines().count() - 1);
    for key in engine::color::ANCHORS.iter().map(|(k, _)| *k).chain([
        "纯黑", "炭黑", "深灰", "中灰", "浅灰", "银白", "纯白", "透明",
    ]) {
        assert!(keys.contains(key), "{key}");
    }
    let color = engine::color::color_info([220, 20, 60, 128]);
    assert_eq!(
        (color.name, color.hex_alpha.as_str()),
        ("绯红", "#DC143C80")
    );
    assert_eq!(color.formatted()[1], "128 (50%)");
}
