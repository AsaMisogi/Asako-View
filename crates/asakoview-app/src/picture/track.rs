//! 文件条和影片共用逻辑像素坐标。布局阶段实测的是内轨，不反推边框、DPI、
//! 树宽、扩展边距或字号。浮标单独在窗口层最后绘制，不参与命中或焦点。
use super::*;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub(crate) struct StripGeometry {
    pub track: Bounds<Pixels>,
}
impl StripGeometry {
    pub(super) fn fraction(self, x: Pixels) -> f32 {
        ((x - self.track.left()) / self.track.size.width.max(px(1.))).clamp(0., 1.)
    }
    pub(super) fn index(self, x: Pixels, n: usize, rtl: bool) -> usize {
        (controls::strip_fraction(self.fraction(x), rtl) * n.saturating_sub(1) as f32).round()
            as usize
    }
    /// 在轨道坐标里取相对当前滑块的拖向，RTL 的向左才是前进。
    /// 必须在切换目标之前采样，不能由缓存页或最后一次上屏的下标猜方向。
    pub(super) fn forward(self, x: Pixels, progress: f32, rtl: bool) -> bool {
        (x > self.thumb(progress, rtl)) != rtl
    }
    fn thumb(self, f: f32, rtl: bool) -> Pixels {
        self.track.left() + self.track.size.width * controls::strip_fraction(f, rtl)
    }
    fn place(
        self,
        x: Pixels,
        screen: gpui::Size<Pixels>,
        safe: (Pixels, Pixels),
        size: gpui::Size<Pixels>,
    ) -> Bounds<Pixels> {
        let left = (x - size.width / 2.).clamp(safe.0, (safe.1 - size.width).max(safe.0));
        let above = self.track.top() - px(9.) - size.height;
        let y = if above >= px(3.) {
            above
        } else {
            self.track.bottom() + px(9.)
        };
        Bounds::new(
            point(
                left,
                y.clamp(px(0.), (screen.height - size.height).max(px(0.))),
            ),
            size,
        )
    }
}
pub(super) fn label(index: usize, n: usize, double: bool) -> String {
    if double && index + 1 < n {
        format!("{}–{} / {n}", index + 1, index + 2)
    } else {
        format!("{} / {n}", index + 1)
    }
}
pub(crate) fn floating_span(width: f32) -> f32 {
    (width - 18.).clamp(200., 628.).min(width.max(1.))
}

// 0 是文件条，1/2 是按逻辑页排序的动图时间轴。切换轨道只移动浮标，数字不插值。
#[derive(Default)]
pub(crate) struct Tracks {
    measured: [Rc<Cell<Option<StripGeometry>>>; 3],
    target: Option<(TabId, usize)>,
    x: Pixels,
    inside: bool,
    moving_right: bool,
    page: Option<(TabId, usize, bool)>,
    heat: anim::Tween,
    press: anim::Tween,
    pub(crate) hint: Rc<Cell<Option<Bounds<Pixels>>>>,
}
impl Tracks {
    pub(crate) fn geometry(&self, slot: usize) -> Option<StripGeometry> {
        self.measured[slot].get()
    }
    pub(super) fn point(&mut self, id: TabId, slot: usize, x: Pixels) {
        if self.x != x {
            self.moving_right = x > self.x;
        }
        self.target = Some((id, slot));
        self.x = x;
        self.inside = true;
    }
    pub(super) fn hover_page(&self, id: TabId) -> Option<(usize, bool)> {
        self.page
            .filter(|(owner, _, _)| *owner == id)
            .map(|(_, i, forward)| (i, forward))
    }
    pub(crate) fn leave(&mut self) {
        self.inside = false;
    }
    pub(crate) fn reset(&mut self) {
        self.page = None;
        self.target = None;
        self.inside = false;
        self.heat = Default::default();
        self.press = Default::default();
        self.hint.set(None);
    }
}

impl WorkspaceWindow {
    pub(crate) fn prepare_tracks(&mut self, frame: &mut anim::Frame, w: &Window, cx: &App) {
        // 悬停指示跟随鼠标，不要求先激活分栏；按下时则由捕获阶段选定唯一拖动目标。
        let hovered = self.tracks.target.map(|(id, _)| id).filter(|&id| {
            self.drag.is_none()
                && self
                    .split
                    .as_ref()
                    .is_some_and(|s| s.viewport(id).is_some())
        });
        let id = hovered.or(self.nav.reading());
        let picture = id.and_then(|id| tab(cx, id).picture());
        let blocked = self.modal != Modal::None
            || self.frame.bare
            || self.closing.is_some()
            || app(cx).blocked()
            || (!app(cx).isolated() && !w.is_window_active())
            || picture.is_none_or(|p| p.editor.active());
        let hide_strip = if self.app_fullscreen() {
            !id.is_some_and(|i| self.hud_interactive(i, cx))
        } else {
            !self.hud_visible(cx)
                || picture.is_none_or(|p| {
                    if p.prefs.classic_bar {
                        p.bar_folded
                    } else {
                        id.is_some_and(|id| self.hud_for(id).dismissed)
                    }
                })
        };
        let pressed = match self.drag {
            Some(Drag::Picture(Grab::Strip(tab, revision))) => {
                if blocked
                    || hide_strip
                    || id != Some(tab)
                    || picture.is_none_or(|p| p.list_revision != revision)
                {
                    self.drag = None;
                }
                self.drag.is_some()
            }
            Some(Drag::Picture(Grab::Timeline(tab, slot, index))) => {
                if blocked
                    || !self.bars_live(cx)
                    || id != Some(tab)
                    || picture.is_none_or(|p| {
                        p.index != index
                            || p.visible()
                                .get(slot)
                                .and_then(|k| p.assets.get(k)?.player.as_ref())
                                .is_none()
                    })
                {
                    self.drag = None;
                }
                self.drag.is_some()
            }
            _ => false,
        };
        let tracks = &mut self.tracks;
        if let Some((tab, slot)) = tracks.target {
            if blocked
                || id != Some(tab)
                || slot == 0 && hide_strip
                || tracks.geometry(slot).is_none()
            {
                tracks.reset();
            } else {
                tracks
                    .heat
                    .to(f32::from(pressed || tracks.inside), 95, frame);
                tracks.press.to(f32::from(pressed), 85, frame);
                if !pressed && !tracks.inside && !tracks.heat.running() {
                    tracks.reset();
                }
            }
        }
        // 复用上次实测的轨道，在下一帧布局之前派工。不改变 index、strip 或 Turns。
        tracks.page = None;
        if let Some((id, 0)) = tracks.target
            && (tracks.inside || pressed)
            && let Some(p) = picture
            && p.prefs.hover_thumbnail
            && let Some(g) = tracks.geometry(0)
        {
            tracks.page = Some((
                id,
                g.index(tracks.x, p.files.len(), p.right_to_left()),
                tracks.moving_right != p.right_to_left(),
            ));
        }
        for cell in &tracks.measured {
            cell.set(None);
        }
        tracks.hint.set(None);
    }

    pub(super) fn picture_track(
        &self,
        id: TabId,
        slot: usize,
        progress: f32,
        rtl: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let p = pic(cx, id);
        let file = slot == 0;
        let draggable = !file || p.files.len() > 1;
        let grab = if file {
            Grab::Strip(id, p.list_revision)
        } else {
            Grab::Timeline(id, slot - 1, p.index)
        };
        let active = self.tracks.target == Some((id, slot));
        let heat = if active { self.tracks.heat.value() } else { 0. };
        let press = if active {
            self.tracks.press.value()
        } else {
            0.
        };
        let x = self.tracks.x;
        // 相邻图片栏的 prepaint 会依次运行。只有鼠标当前所在栏能更新浮标坐标，
        // 其它栏保留局部测量，首次移入或按下后立即接管，不必再等一帧。
        let tracked = self
            .tracks
            .target
            .map(|(tab, _)| tab)
            .or(self.nav.reading());
        let local = if tracked == Some(id) {
            self.tracks.measured[slot].clone()
        } else {
            Rc::new(Cell::new(None))
        };
        let measure = local.clone();
        let hover = local.clone();
        let moved = local.clone();
        let pad = if file { 18. } else { 2. };
        div()
            .relative()
            .h(px(if file { 20. } else { 26. }))
            .min_w_0()
            .when(file, |b| b.w_full().flex_none())
            .when(!file, |b| b.flex_1())
            .child(
                div()
                    .id(("picture-track", slot))
                    .relative()
                    .size_full()
                    .cursor(CursorStyle::OpenHand)
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                let g = StripGeometry { track: b };
                                measure.set(Some(g));
                                g
                            },
                            move |b, g, w, _| {
                                let y = b.center().y;
                                let thumb = g.thumb(progress, rtl);
                                let line = px(3. + 1.5 * heat);
                                let rail = |left: Pixels, width: Pixels| {
                                    Bounds::new(point(left, y - line / 2.), size(width, line))
                                };
                                w.paint_quad(
                                    gpui::fill(rail(b.left(), b.size.width), t.line)
                                        .corner_radii(line / 2.),
                                );
                                let fill = rail(
                                    if rtl { thumb } else { b.left() },
                                    b.size.width * progress,
                                );
                                w.paint_quad(gpui::fill(fill, t.accent).corner_radii(line / 2.));
                                let circle = |d: Pixels| {
                                    Bounds::new(point(thumb - d / 2., y - d / 2.), size(d, d))
                                };
                                if heat > 0. {
                                    let tick = Bounds::new(
                                        point(x.clamp(b.left(), b.right()) - px(1.), y - px(5.)),
                                        size(px(2.), px(10.)),
                                    );
                                    w.paint_quad(
                                        gpui::fill(
                                            tick,
                                            gpui::Rgba {
                                                a: heat * 0.75,
                                                ..t.ink
                                            },
                                        )
                                        .corner_radii(px(1.)),
                                    );
                                }
                                if press > 0. {
                                    w.paint_quad(
                                        gpui::fill(
                                            circle(px(20.)),
                                            gpui::Rgba {
                                                a: press * 0.2,
                                                ..t.accent
                                            },
                                        )
                                        .corner_radii(px(10.)),
                                    );
                                }
                                let d = px(12. + 2. * heat + 2. * press);
                                w.paint_quad(
                                    gpui::fill(circle(d), t.accent)
                                        .border_widths(px(1.))
                                        .border_color(t.elevated)
                                        .corner_radii(d / 2.),
                                );
                            },
                        )
                        .absolute()
                        .left(px(pad))
                        .right(px(pad))
                        .top_0()
                        .bottom_0(),
                    )
                    .on_hover(cx.listener(move |this, inside: &bool, w, cx| {
                        if *inside && this.drag.is_none() {
                            this.tracks.measured[slot].set(hover.get());
                            this.tracks.point(id, slot, w.mouse_position().x);
                        } else if this.tracks.target == Some((id, slot)) {
                            this.tracks.leave();
                        }
                        cx.notify();
                    }))
                    .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
                        if this.drag.is_none() && e.pressed_button.is_none() {
                            this.tracks.measured[slot].set(moved.get());
                            this.tracks.point(id, slot, e.position.x);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                            if draggable
                                && this.modal == Modal::None
                                && this.nav.reading() == Some(id)
                            {
                                this.tracks.measured[slot].set(local.get());
                                this.drag = Some(Drag::Picture(grab));
                                this.picture_drag(grab, e.position, w, cx);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    ),
            )
    }

    pub(crate) fn track_hint(
        &self,
        id: TabId,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (tab, slot) = self.tracks.target?;
        // 页码从移入首帧就可读，退出时沿用原有淡出曲线。
        let alpha = if self.tracks.inside {
            1.
        } else {
            self.tracks.heat.value()
        };
        if tab != id || alpha <= 0. {
            return None;
        }
        let measured = self.tracks.measured[slot].clone();
        let hint = self.tracks.hint.clone();
        let x = self.tracks.x;
        let t = theme(cx);
        let family = mono_family(cx);
        let font_px = 12.5 * prefs(cx).ui_font_scale;
        let pane = self.split.as_ref().and_then(|s| s.viewport(id));
        let left = px(self.chrome.content.x + 8.);
        let layer_inset = pane.map_or(px(0.), |b| {
            px(pic(cx, id).layer_width(b.size.width.into(), false))
        });
        let right = px(self.chrome.right() + self.chrome.reader.layers + 8.);
        // canvas 直接画，不创建遮挡层、tooltip 延时或鼠标命中框。
        Some(
            gpui::canvas(
                |_, _, _| (),
                move |_, _, w, cx| {
                    let Some(g) = measured.get() else { return };
                    let p = pic(cx, id);
                    let (text, current) = if slot == 0 {
                        let i = g.index(x, p.files.len(), p.right_to_left());
                        (label(i, p.files.len(), p.paired(i)), i == p.indicator())
                    } else {
                        let Some(player) = p
                            .visible()
                            .get(slot - 1)
                            .and_then(|path| p.assets.get(path)?.player.as_ref())
                        else {
                            return;
                        };
                        let pos = player.timeline.total().mul_f32(g.fraction(x));
                        (
                            format!(
                                "{} · {} / {}",
                                timeline::time(pos),
                                player.timeline.frame_at(pos) + 1,
                                player.timeline.count()
                            ),
                            false,
                        )
                    };
                    let screen = w.viewport_size();
                    let mut safe = pane.map_or((left, screen.width - right), |b| {
                        (b.left() + px(8.), b.right() - layer_inset - px(8.))
                    });
                    if safe.1 - safe.0 < px(44.) {
                        safe = (px(2.), screen.width - px(2.));
                    }
                    let available = (safe.1 - safe.0).max(px(1.));
                    let font = gpui::font(family);
                    let shape = |s: &str, em: f32| {
                        let split = s.find(" / ").unwrap_or(s.len());
                        let run = |len, color: gpui::Rgba| gpui::TextRun {
                            len,
                            font: font.clone(),
                            color: color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let runs = [
                            run(split, if current { t.accent } else { t.ink }),
                            run(s.len() - split, t.muted),
                        ];
                        w.text_system().shape_line(
                            s.to_owned().into(),
                            px(em),
                            &runs[..if s.len() == split { 1 } else { 2 }],
                            None,
                        )
                    };
                    let mut line = shape(&text, font_px);
                    // 先收紧左右内边距，再按真实塑形宽度等比缩小。窄窗也不能吞掉分母或尾页。
                    if line.width + px(10.) > available {
                        let factor = (available - px(10.)).max(px(1.)) / line.width;
                        line = shape(&text, font_px * factor);
                    }
                    let text_h = px(font_px + 13.).min(screen.height);
                    let rtl = p.right_to_left();
                    let at = g.index(x, p.files.len(), rtl);
                    let count = if show_thumbnail(slot, p.prefs.hover_thumbnail) {
                        p.group(at).len()
                    } else {
                        0
                    };
                    let preview_h = if count > 0 {
                        px(96.).min((g.track.top() - text_h - px(14.)).max(px(0.)))
                    } else {
                        px(0.)
                    };
                    let extent = size(
                        (line.width + px(18.))
                            .max(px(count as f32 * 112. + 8.))
                            .min(available),
                        text_h + preview_h,
                    );
                    let b = g.place(x, screen, safe, extent);
                    hint.set(Some(b));
                    let radius = if count > 0 { px(11.) } else { text_h / 2. };
                    w.paint_drop_shadows(
                        b,
                        radius.into(),
                        &[gpui::BoxShadow {
                            color: rgba(0x00000022).into(),
                            offset: point(px(0.), px(2.)),
                            blur_radius: px(5.),
                            spread_radius: px(0.),
                            inset: false,
                        }],
                    );
                    w.paint_quad(
                        gpui::fill(b, t.elevated)
                            .border_widths(px(1.))
                            .border_color(t.line)
                            .corner_radii(radius),
                    );
                    if count > 0 && preview_h > px(12.) && extent.width > px(32.) {
                        let slot = (extent.width - px(8.)) / count as f32;
                        for k in 0..count {
                            let i = at + if rtl { count - 1 - k } else { k };
                            let tile = Bounds::new(
                                b.origin + point(px(6.) + slot * k as f32, px(6.)),
                                size(slot - px(4.), preview_h - px(6.)),
                            );
                            thumb_service::paint(id, i, tile, w, cx, t);
                        }
                    }
                    let origin = point(b.center().x - line.width / 2., b.top() + preview_h);
                    let _ = line.paint(origin, text_h, gpui::TextAlign::Left, None, w, cx);
                },
            )
            .absolute()
            .inset_0()
            .opacity(alpha),
        )
    }
}

fn show_thumbnail(slot: usize, enabled: bool) -> bool {
    slot == 0 && enabled
}
#[test]
fn thumbnail_is_opt_out_and_never_for_animation_tracks() {
    assert!(show_thumbnail(0, PicturePrefs::default().hover_thumbnail));
    assert!(!show_thumbnail(0, false));
    assert!(!show_thumbnail(1, true));
    assert!(!show_thumbnail(2, true));
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_positions_are_invertible_at_fractional_dpi() {
        let g = StripGeometry {
            track: Bounds::new(point(px(186.25), px(650.)), size(px(482.5), px(20.))),
        };
        for rtl in [false, true] {
            assert_eq!(g.forward(px(640.), 0.5, rtl), !rtl);
            assert_eq!(g.forward(px(191.), 0.5, rtl), rtl);
            for i in 0..225 {
                assert_eq!(g.index(g.thumb(i as f32 / 224., rtl), 225, rtl), i);
            }
            assert_eq!(g.index(px(-50.), 225, rtl), if rtl { 224 } else { 0 });
            assert_eq!(g.index(px(920.), 225, rtl), if rtl { 0 } else { 224 });
            assert_eq!(g.index(px(333.), 1, rtl), 0);
        }
        assert_eq!(label(11, 225, false), "12 / 225");
        assert_eq!(label(11, 225, true), "12–13 / 225");
        assert_eq!(label(224, 225, true), "225 / 225");
        assert_eq!(label(0, 1, true), "1 / 1");
    }
    #[test]
    fn capsule_clamps_to_content_and_flips_near_top() {
        for top in [px(10.), px(610.)] {
            let g = StripGeometry {
                track: Bounds::new(point(px(40.), top), size(px(118.), px(20.))),
            };
            for x in [0., 85., 800.] {
                let b = g.place(
                    px(x),
                    size(px(200.), px(640.)),
                    (px(40.), px(166.)),
                    size(px(106.), px(27.)),
                );
                assert!(b.left() >= px(40.) && b.right() <= px(166.));
                assert!(b.bottom() <= top || b.top() >= g.track.bottom());
            }
        }
        assert!(floating_span(137.) <= 137.);
    }
}
