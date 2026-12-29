//! 原生 GPUI 拍摄位置卡片。相机采用 [0,1] 的世界坐标，只有最后绘制时才转 f32。
//! 不嵌入网页；授权之前不创建任务、代理连接或访问地图缓存。
use super::*;
use gps::Location;
use service::{Data, Key};
mod service;
const HEIGHT: f64 = 212.;
const START: u8 = 15;
const MAX_LAT: f64 = 85.0511287798066;

fn project(lat: f64, lon: f64) -> (f64, f64) {
    let rad = lat.clamp(-MAX_LAT, MAX_LAT).to_radians();
    (
        (lon + 180.) / 360.,
        (1. - rad.tan().asinh() / std::f64::consts::PI) * 0.5,
    )
}
#[cfg(test)]
fn inverse(x: f64, y: f64) -> (f64, f64) {
    (
        ((1. - 2. * y) * std::f64::consts::PI)
            .sinh()
            .atan()
            .to_degrees(),
        x * 360. - 180.,
    )
}

#[derive(Clone, Copy)]
struct Camera {
    center: (f64, f64),
    z: u8,
    width: f64,
}
impl Camera {
    fn world(self) -> f64 {
        256. * (1u32 << self.z) as f64
    }
    fn pan(&mut self, x: f64, y: f64) {
        self.center.0 = (self.center.0 - x / self.world()).rem_euclid(1.);
        self.center.1 = (self.center.1 - y / self.world()).clamp(0., 1.);
    }
    fn zoom(&mut self, step: i8, dx: f64, dy: f64) {
        let z = self.z.saturating_add_signed(step).clamp(1, 19);
        let scale = 1. / self.world();
        self.z = z;
        // 指针下的经纬度保持不动。跨过日期变更线时环绕，经纬极限只夹紧纵轴。
        let delta = scale - 1. / self.world();
        self.center.0 = (self.center.0 + dx * delta).rem_euclid(1.);
        self.center.1 = (self.center.1 + dy * delta).clamp(0., 1.);
    }
    fn tiles(self) -> Vec<(Key, f64, f64)> {
        if self.width <= 0. {
            return vec![];
        }
        let (left, top) = (
            self.center.0 * self.world() - self.width / 2.,
            self.center.1 * self.world() - HEIGHT / 2.,
        );
        let n = 1 << self.z;
        let mut out = vec![];
        for y in
            ((top / 256.).floor() as i32).max(0)..(((top + HEIGHT) / 256.).ceil() as i32).min(n)
        {
            for x in (left / 256.).floor() as i32..((left + self.width) / 256.).ceil() as i32 {
                out.push((
                    Key::Tile(self.z, x.rem_euclid(n), y),
                    x as f64 * 256. - left,
                    y as f64 * 256. - top,
                ));
            }
        }
        out
    }
}
pub(crate) struct View {
    photo: Location,
    camera: Camera,
    epoch: u64,
    drag: Option<Point<Pixels>>,
    screen: std::rc::Rc<std::cell::Cell<Point<Pixels>>>,
    wheel: f32,
    data: HashMap<Key, Data>,
    pending: HashMap<Key, service::Ticket>,
    failed: HashSet<Key>,
}
impl View {
    #[cfg(all(test, windows))]
    pub(super) fn test_camera(&self) -> (Point<Pixels>, u8, (f64, f64)) {
        (self.screen.get(), self.camera.z, self.camera.center)
    }
    fn new(photo: Location) -> Self {
        Self {
            camera: Camera {
                center: project(photo.lat, photo.lon),
                z: START,
                width: 0.,
            },
            photo,
            epoch: service::generation(),
            drag: None,
            screen: Default::default(),
            wheel: 0.,
            data: Default::default(),
            pending: Default::default(),
            failed: Default::default(),
        }
    }
    fn release(&mut self, cx: &mut App) {
        self.pending.clear();
        for (_, v) in self.data.drain() {
            if let Data::Tile(im) = v {
                cx.drop_image(im, None);
            }
        }
    }
    fn sync(&mut self, cx: &mut Cx) {
        // 清盘只取消旧代在途请求。保留屏上的纹理和地名，否则清完缓存会立刻整屏重下载。
        let epoch = service::generation();
        if self.epoch != epoch {
            self.epoch = epoch;
            self.pending.clear();
        }
        let place = Key::place(&self.photo);
        let visible: Vec<_> = self
            .camera
            .tiles()
            .into_iter()
            .map(|t| t.0)
            .chain([place])
            .collect();
        self.pending.retain(|k, _| visible.contains(k));
        self.failed.retain(|k| visible.contains(k));
        self.data.retain(|k, v| {
            if visible.contains(k) {
                return true;
            }
            if let Data::Tile(im) = v {
                cx.drop_image(im.clone(), None);
            }
            false
        });
        for k in visible {
            if self.pending.contains_key(&k)
                || self.data.contains_key(&k)
                || self.failed.contains(&k)
            {
                continue;
            }
            let Some((ticket, rx)) = service::submit(k, self.epoch) else {
                self.failed.insert(k);
                continue;
            };
            let identity = ticket.identity();
            self.pending.insert(k, ticket);
            cx.spawn(async move |this, cx| {
                let response = rx.recv().await.ok().flatten();
                let _ = this.update(cx, |v, cx| {
                    let Some(map) = v.photo_map.as_mut() else {
                        return;
                    };
                    if map.epoch != service::generation()
                        || !map.pending.get(&k).is_some_and(|j| j.matches(&identity))
                    {
                        return;
                    }
                    map.pending.remove(&k);
                    if let Some(data) = response {
                        map.data.insert(k, data);
                    } else {
                        map.failed.insert(k);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

fn pin(w: &mut Window, tip: Point<Pixels>, direction: Option<(f64, bool)>, t: Theme) {
    if let Some((bearing, _)) = direction {
        let mut fan = gpui::PathBuilder::fill();
        fan.move_to(tip);
        for i in -10..=10 {
            let a = (bearing as f32 + i as f32 * 2.6).to_radians();
            fan.line_to(tip + point(px(a.sin() * 56.), px(-a.cos() * 56.)));
        }
        fan.close();
        if let Ok(p) = fan.build() {
            w.paint_path(p, rgba(0x246ff970));
        }
    }
    let center = tip - point(px(0.), px(16.));
    let mut needle = gpui::PathBuilder::fill();
    needle.move_to(tip);
    needle.line_to(center + point(px(-9.), px(3.)));
    needle.line_to(center + point(px(9.), px(3.)));
    needle.close();
    let red = rgb(0xc93040);
    if let Ok(p) = needle.build() {
        w.paint_path(p, red);
    }
    for (r, color) in [(11., rgb(0xffffff)), (9., red), (3., t.elevated)] {
        w.paint_quad(
            gpui::fill(
                Bounds::new(center - point(px(r), px(r)), size(px(2. * r), px(2. * r))),
                color,
            )
            .corner_radii(px(r)),
        );
    }
}

impl WorkspaceWindow {
    pub(crate) fn clear_map_cache(&self, cx: &mut Cx) {
        let job = cx.background_spawn(async { service::clear() });
        cx.spawn(async move |this, cx| {
            let ok = job.await;
            let _ = this.update(cx, |v, cx| {
                v.notify(
                    if ok {
                        tr("地图缓存已清除")
                    } else {
                        tr("无法清除地图缓存")
                    },
                    cx,
                );
                cx.refresh_windows();
            });
        })
        .detach();
    }
    pub(crate) fn sync_photo_map(&mut self, cx: &mut Cx) {
        // 设置窗即时撤销授权后，丢弃所有可取消票据，不让排队任务继续发送。
        let target = if matches!(self.modal, Modal::PictureMenu(Tool::Details, _))
            || self.renaming_details()
        {
            self.nav
                .reading()
                .and_then(|id| tab(cx, id).picture())
                .and_then(Picture::location)
                .filter(|_| prefs(cx).pictures.map_online_enabled)
                .cloned()
        } else {
            None
        };
        if self
            .photo_map
            .as_ref()
            .is_some_and(|v| Some(&v.photo) != target.as_ref())
        {
            self.photo_map.take().unwrap().release(cx);
        }
        if let Some(gps) = target {
            self.photo_map
                .get_or_insert_with(|| View::new(gps))
                .sync(cx);
        }
    }
    pub(super) fn location_card(&self, g: &Location, cx: &Cx) -> Div {
        let t = theme(cx);
        let coords = format!("{:.6}, {:.6}", g.lat, g.lon);
        let mut facts = vec![];
        if let Some(h) = g.altitude {
            facts.push(format!("{} {h:.1} m", tr("海拔")));
        }
        if let Some((angle, magnetic)) = g.direction {
            let reference = if magnetic { tr("磁北") } else { tr("真北") };
            facts.push(format!("{} {angle:.1}° · {reference}", tr("拍摄方向")));
        }
        if let Some(d) = &g.datum {
            facts.push(d.clone());
        }
        let mut card = col()
            .p_2()
            .gap_1()
            .rounded_md()
            .bg(t.soft)
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("拍摄位置")),
                    )
                    .child(
                        chip("copy-coords", tr("复制坐标"), false, t)
                            .gap_1()
                            .child(icon("copy", 14.))
                            .on_click(cx.listener({
                                let coords = coords.clone();
                                move |_, _, _, cx| {
                                    state(cx).next_copy();
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        coords.clone(),
                                    ));
                                }
                            })),
                    ),
            )
            .child(div().text_size(ui_size(15.)).child(coords))
            .when(!facts.is_empty(), |d| {
                d.child(div().text_color(t.muted).child(facts.join("   ")))
            });
        if !prefs(cx).pictures.map_online_enabled {
            return card.child(col().p_2().mt_1().gap_2().bg(t.surface).rounded_md()
                .child(div().text_color(t.muted).child(tr("开启后将向 OpenStreetMap 请求地图瓦片，并向 Nominatim 发送拍摄坐标查询地名。")))
                .child(row().child(chip("enable-map",tr("启用在线地图与地名"),true,t).on_click(cx.listener(|_,_,_,cx|{
                    controls::set_pref(cx,|p|p.map_online_enabled=true);
                })))));
        }
        let Some(map) = &self.photo_map else {
            return card;
        };
        let key = Key::place(g);
        if let Some(Data::Place(label)) = map.data.get(&key) {
            card = card.child(div().text_color(t.accent).child(label.clone()));
        } else if map.failed.contains(&key) {
            card = card.child(tr("地名暂不可用"));
        }
        if map.failed.iter().any(|k| matches!(k, Key::Tile(..))) {
            card = card.child(tr("地图暂不可用"));
        }
        card.child(self.map_canvas(map, cx))
    }
    fn map_canvas(&self, map: &View, cx: &Cx) -> Div {
        let t = theme(cx);
        let camera = map.camera;
        let target = project(map.photo.lat, map.photo.lon);
        let dir = map.photo.direction;
        let tiles: Vec<_> = camera
            .tiles()
            .into_iter()
            .filter_map(|(k, x, y)| {
                let Data::Tile(im) = map.data.get(&k)? else {
                    return None;
                };
                Some((im.clone(), x, y))
            })
            .collect();
        let entity = cx.weak_entity();
        let screen = map.screen.clone();
        let canvas = gpui::canvas(
            |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |b, hit, w, cx| {
                screen.set(b.center());
                let width = f32::from(b.size.width) as f64;
                if camera.width != width {
                    let owner = entity.clone();
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if let Some(map) = &mut v.photo_map {
                                map.camera.width = width;
                                cx.notify();
                            }
                        });
                    });
                }
                w.with_content_mask(Some(gpui::ContentMask { bounds: b }), |w| {
                    for (im, x, y) in tiles {
                        let rect = Bounds::new(
                            b.origin + point(px(x.round() as f32), px(y.round() as f32)),
                            size(px(256.), px(256.)),
                        );
                        let _ = w.paint_image(rect, rect, px(0.).into(), im, 0, false);
                    }
                    let dx =
                        ((target.0 - camera.center.0 + 0.5).rem_euclid(1.) - 0.5) * camera.world();
                    let dy = (target.1 - camera.center.1) * camera.world();
                    if dx.abs() <= width / 2. + 60. && dy.abs() <= HEIGHT / 2. + 60. {
                        pin(w, b.center() + point(px(dx as f32), px(dy as f32)), dir, t);
                    }
                });
                let drag = entity.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase.bubble() && hit.id.is_hovered(w) && e.button == MouseButton::Left {
                        w.capture_pointer(hit.id);
                        let _ = drag.update(cx, |v, _| {
                            if let Some(m) = &mut v.photo_map {
                                m.drag = Some(e.position);
                            }
                        });
                        cx.stop_propagation();
                    }
                });
                let drag = entity.clone();
                w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() || e.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    let _ = drag.update(cx, |v, cx| {
                        if let Some(m) = &mut v.photo_map
                            && let Some(last) = m.drag
                        {
                            let d = e.position - last;
                            m.drag = Some(e.position);
                            m.camera.pan(f32::from(d.x) as f64, f32::from(d.y) as f64);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });
                w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = entity.update(cx, |v, cx| {
                            if v.photo_map.as_mut().and_then(|m| m.drag.take()).is_some() {
                                cx.stop_propagation();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        let zoom = |step: i8, label: &'static str| {
            chip(label, label, false, t)
                .bg(t.surface)
                .shadow_sm()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(m) = &mut v.photo_map {
                        if step == 0 {
                            m.camera.center = target;
                            m.failed.clear();
                        } else {
                            m.camera.zoom(step, 0., 0.);
                        }
                        cx.notify();
                    }
                }))
        };
        // 缩放以指针为锚。视口消费滚轮，即使缩放到边界也不滚动详情或翻页。
        let mut view = col()
            .relative()
            .h(px(HEIGHT as f32))
            .flex_none()
            .overflow_hidden()
            .bg(t.line)
            .on_scroll(cx.listener(move |v, e: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let Some(m) = &mut v.photo_map else { return };
                m.wheel += match e.delta {
                    ScrollDelta::Lines(d) => d.y,
                    ScrollDelta::Pixels(d) => f32::from(d.y) / 80.,
                };
                if m.wheel.abs() >= 1. {
                    let step = if m.wheel > 0. { 1 } else { -1 };
                    m.wheel = 0.;
                    let delta = e.position - m.screen.get();
                    m.camera
                        .zoom(step, f32::from(delta.x) as f64, f32::from(delta.y) as f64);
                    cx.notify();
                }
            }))
            .child(canvas);
        view = view.child(
            row()
                .absolute()
                .top_2()
                .left_2()
                .gap_1()
                .child(zoom(1, "＋"))
                .child(zoom(-1, "−"))
                .child(zoom(0, tr("回到拍摄点"))),
        );
        view.child(
            div()
                .id("map-credit")
                .absolute()
                .right_0()
                .bottom_0()
                .bg(t.surface)
                .px_1()
                .text_size(ui_size(12.))
                .text_color(t.ink)
                .cursor_pointer()
                .child(tr("© OpenStreetMap contributors"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.open_url("https://www.openstreetmap.org/copyright")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mercator_roundtrip_and_pointer_anchor() {
        for (lat, lon) in [
            (0., 0.),
            (-33.8688, 151.2093),
            (22.3, 114.17),
            (85., 179.999),
            (-85., -180.),
        ] {
            let (x, y) = project(lat, lon);
            let (a, b) = inverse(x, y);
            assert!((a - lat).abs() < 1e-9 && (b - lon).abs() < 1e-9);
            let mut c = Camera {
                center: (x, y),
                width: 412.,
                z: 12,
            };
            let anchor = |c: Camera| (c.center.0 + 80. / c.world(), c.center.1 - 50. / c.world());
            let before = anchor(c);
            c.zoom(1, 80., -50.);
            let after = anchor(c);
            assert!(((before.0 - after.0).abs() % 1.) < 1e-9 && (before.1 - after.1).abs() < 1e-9);
            assert!(c.tiles().iter().all(|(k,_,_)|matches!(k,Key::Tile(13,x,y) if (0..8192).contains(x) && (0..8192).contains(y))));
        }
    }
}
