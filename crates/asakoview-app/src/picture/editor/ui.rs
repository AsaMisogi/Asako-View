//! 界面按钮、工作区自定义菜单和快捷键共享命令与可用性判定。
use super::*;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    Properties,
    Layers,
    Export,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Action {
    Back,
    Undo,
    Redo,
    Fit,
    Actual,
    Nearest,
    Compare,
    Export,
    SaveAs,
    Queue(queue::Command),
    ChooseBatch,
    Cancel,
    Rotate(bool),
    Flip(bool),
    Dial,
    Apply,
    Abort,
    Tool(Tool),
    Color(usize),
    Format(Format),
    Lossless,
    Page(Panel),
    Collapse,
    Layer(LayerId),
    Visible(LayerId),
    Lock(LayerId),
    New(bool),
    Duplicate,
    Delete,
    Order(bool),
    Reset,
    Eraser(Option<EraseTarget>),
    Region(Option<bool>),
    Weight(u16),
    Kind(ShapeKind),
    Fill(bool),
    Border,
    Gaussian(bool),
    Marquee(Marquee),
    Mask(MaskOp),
    ShapeControls,
    Wrap,
    UnlockMove,
    Cut(bool),
    UnlockErase,
    Merged(bool),
    Align(Alignment),
    Ratio(CropAspect),
    Swap,
    Inscribe,
    Clear,
    Copy(Sample),
    Float,
    Erase,
    Paint,
    CropSelection,
    Ground(CanvasFill),
}
impl WorkspaceWindow {
    /// 命令只复用原编辑器的事务入口；批量行先按路径找回下标，避免队列更新误删邻项。
    pub(crate) fn editor_command(
        &mut self,
        id: TabId,
        key: &str,
        path: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Action::*;
        use queue::Command;
        let e = &pic(cx, id).editor;
        if !e.active() || key == "run" && e.batch_export_label().is_none() {
            return;
        }
        let action = match key {
            "sel_copy" => Copy(Sample::Current),
            "sel_merged" => Copy(Sample::Merged),
            "sel_move" => UnlockMove,
            "sel_cut" => Cut(false),
            "sel_unlock_cut" => Cut(true),
            "sel_delete" => Erase,
            "sel_unlock_delete" => UnlockErase,
            "sel_clear" => Clear,
            "undo" => Undo,
            "redo" => Redo,
            "save_as" => SaveAs,
            "export" | "run" => Export,
            "crop" => Tool(super::Tool::Crop),
            "draw" => Tool(super::Tool::Pen),
            "fit_window" => Fit,
            "rotate_left" => Rotate(false),
            "rotate_right" => Rotate(true),
            "flip_x" => Flip(true),
            "flip_y" => Flip(false),
            "output" => Page(Panel::Export),
            "remove" => {
                let index = if let Some(path) = path {
                    let Some(i) = e
                        .batch
                        .as_ref()
                        .and_then(|b| b.items.iter().position(|i| i.path == path))
                    else {
                        return;
                    };
                    Some(i)
                } else {
                    None
                };
                Queue(Command::Remove(index))
            }
            "clear" => {
                self.queue_action(id, Command::Select(Some(true)), w, cx);
                Queue(Command::Remove(None))
            }
            "add" => {
                let dialog = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some(tr("添加图片").into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = dialog.await {
                        let _ = this.update(cx, |v, cx| {
                            v.append_batch(
                                id,
                                paths
                                    .into_iter()
                                    .filter(|p| output::is_editable_picture(p))
                                    .collect(),
                                cx,
                            )
                        });
                    }
                })
                .detach();
                return;
            }
            _ => return,
        };
        self.edit_action(id, action, w, cx);
    }
}
pub(super) struct Controls<'a, 'cx> {
    pub(super) id: TabId,
    pub(super) t: Theme,
    pub(super) e: &'a Editor,
    pub(super) cx: &'a Context<'cx, WorkspaceWindow>,
    pub(super) typing: bool,
    pub(super) view: &'a WorkspaceWindow,
}

impl Controls<'_, '_> {
    pub(super) fn pair<const N: usize>(&self, items: [(&'static str, Action); N]) -> Div {
        row().gap(px(5.)).w_full().children(
            items
                .into_iter()
                .map(|(label, action)| self.button(label, action).px(px(3.)).min_w_0().flex_1()),
        )
    }
    pub(super) fn heading(&self, s: &'static str) -> Div {
        div()
            .mt_1()
            .text_size(ui_size(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(s)
    }
    pub(super) fn output(&self) -> Div {
        let Self { e, t, .. } = *self;
        let mut output = col()
            .w_full()
            .gap(px(6.))
            .mt_1()
            .border_t_1()
            .border_color(t.line)
            .pt_1()
            .child(self.heading(tr("导出格式")))
            .child(self.pair([
                ("PNG", Action::Format(Format::Png)),
                ("JPEG", Action::Format(Format::Jpeg)),
                ("WebP", Action::Format(Format::WebP)),
            ]))
            .child(self.pair([
                ("TIFF", Action::Format(Format::Tiff)),
                ("BMP", Action::Format(Format::Bmp)),
            ]));
        output = output.child(self.quality(false));
        let hint = if e.format == Format::Jpeg {
            tr("JPEG 透明处填白 · 仅导出静态画面")
        } else {
            tr("仅导出静态画面 · 不包含原始元数据")
        };
        output.child(div().text_color(t.muted).child(hint))
    }
    pub(super) fn quality(&self, overwrite: bool) -> Div {
        let e = self.e;
        let mut output = col().gap_1();
        let (jpeg, webp) = if overwrite {
            let b = e.batch.as_ref().unwrap();
            (b.has_jpeg, b.has_webp)
        } else {
            (e.format == Format::Jpeg, e.format == Format::WebP)
        };
        if webp {
            if overwrite {
                output = output.child(self.heading("WebP"));
            }
            output = output.child(self.button(
                if e.lossless {
                    tr("无损压缩  ✓")
                } else {
                    tr("无损压缩")
                },
                Action::Lossless,
            ));
        }
        if jpeg || webp && !e.lossless {
            output = output.child(self.number(Param::Quality));
        }
        output
    }
}

impl Editor {
    pub(super) fn enabled(&self, a: Action) -> bool {
        use Action::*;
        match a {
            Cancel => return self.progress.is_some(),
            Fit | Actual | Nearest | Collapse | Page(_) => return true,
            Queue(cmd) => return cmd.enabled(self, false),
            _ => {}
        }
        if self.busy() {
            return false;
        }
        if a == Back {
            return true;
        }
        if a == Compare {
            return self.preview.is_some() && !self.pending_edit() && !self.locked();
        }
        if self.original() || self.locked() {
            return false;
        }
        if self.comparison.is_some() && !matches!(a, Export | Lossless | SaveAs) {
            return false;
        }
        if let Some(b) = &self.batch {
            match a {
                Export | SaveAs => {
                    return b.plan.is_none() && b.ready > 0 && !b.finished && !self.pending_edit();
                }
                Format(_) | Lossless | ChooseBatch => return !self.pending_edit(),
                _ => {}
            }
        }
        if self.base.is_none() {
            return false;
        }
        if self.pending_edit() {
            return match a {
                Apply => {
                    self.slider.is_none()
                        && self.gesture.is_none()
                        && self.polygon.points.is_empty()
                }
                Abort => true,
                Clear => self.floating.is_some() && self.gesture.is_none(),
                Rotate(_) | Flip(_) | Ratio(_) | Inscribe | Swap | Dial => self.crop.is_some(),
                Tool(_) => self.gesture.is_none() && self.slider.is_none(),
                Align(_) | Weight(_) | Wrap => self.text.is_some() && self.gesture.is_none(),
                Color(_) => self.slider.is_none() && self.gesture.is_none(),
                Gaussian(_) | Region(_) => self.effect.is_some(),
                _ => false,
            };
        }
        match a {
            Undo => self
                .history
                .stack
                .as_ref()
                .is_some_and(EditHistory::can_undo),
            Redo => self
                .history
                .stack
                .as_ref()
                .is_some_and(EditHistory::can_redo),
            Apply | Abort => false,
            Clear => self.selection.is_some(),
            UnlockMove | UnlockErase | Cut(true) => {
                self.selection_active() && self.locked_background()
            }
            Copy(_) | Float | Cut(false) | Erase | Paint | CropSelection => self.selection_active(),
            Reset => self.doc().and_then(Self::adjustment).is_some(),
            Delete | Order(_) => self
                .doc()
                .is_some_and(|d| d.current().is_ok_and(|l| !l.locked())),
            Duplicate => self.doc().is_some_and(|d| d.selected().is_some()),
            _ => true,
        }
    }
    fn command(&mut self, a: Action) -> Result<()> {
        use Action::*;
        match a {
            Abort => self.abort(),
            Apply => self.accept()?,
            Fit => self.stage.reset(),
            Actual => self.stage.actual(),
            Nearest => self.nearest ^= true,
            Compare => {
                if self.comparison.take().is_none() {
                    self.comparison = Some(Comparison {
                        source: self.preview.as_ref().unwrap().full.clone(),
                        bytes: None,
                    });
                }
                self.tiles.invalidate();
            }
            Undo | Redo => self.undo(a == Redo)?,
            Tool(tool) => self.switch(tool)?,
            Rotate(cw) => {
                let c = self.crop.unwrap_or(self.base.as_ref().unwrap().composition);
                self.rotate(Some(c.rotation_deg + if cw { 90. } else { -90. }), None)?;
            }
            Flip(h) => self.rotate(None, Some(h))?,
            Dial => {
                if self.crop.is_none() {
                    self.switch(super::Tool::Crop)?
                }
                self.dial.cancel_drag();
                self.dial_open ^= true;
            }
            Ratio(_) | Swap | Inscribe => {
                let Some(mut c) = self.crop else {
                    return Ok(());
                };
                match a {
                    Ratio(aspect) => c.aspect = aspect,
                    Swap => {
                        let r = c.transform(self.base.as_ref().unwrap().dimensions())?.crop;
                        c.aspect = CropAspect::Custom(r.h, r.w);
                    }
                    _ => {
                        c.auto_inscribe ^= true;
                        self.trim_preference = Some(c.auto_inscribe)
                    }
                }
                self.preview_crop(c)?;
            }
            Eraser(v) => self.options.erase = v,
            Region(mode) => {
                self.options.region = mode;
                if let Some(elliptical) = mode {
                    if let Some(mut s) = self.effect.or_else(|| self.primitive()) {
                        s.elliptical = elliptical;
                        self.preview_effect(s)?;
                    }
                } else if self.effect.is_some() {
                    self.accept()?;
                }
            }
            Weight(n) => self.set_param(Param::Weight, n as f32, true)?,
            Merged(v) => self.options.merged = v,
            Marquee(mode) => {
                self.options.marquee = mode;
                if let Some(mut sel) = self.primitive()
                    && matches!(mode, super::Marquee::Rectangle | super::Marquee::Ellipse)
                {
                    sel.elliptical = mode == super::Marquee::Ellipse;
                    self.set_selection(Some(sel.into()));
                }
            }
            Mask(op) => self.options.mask_op = op,
            ShapeControls => self.options.show_shape_controls ^= true,
            Wrap => {
                self.options.font.wrap_width = if self.options.font.wrap_width.is_some() {
                    None
                } else {
                    Some(
                        self.current_layer()
                            .and_then(|l| l.text_layout().ok())
                            .map_or(320., |l| l.local_frame().w.max(120.)),
                    )
                };
                self.update_object(true)?;
            }
            UnlockMove => {
                self.check_pixels(true)?;
                self.switch(super::Tool::Move)?;
                self.unlock_move = true;
                self.notice = tr("拖动选区后解锁并移动").into();
            }
            Gaussian(v) => {
                if self.options.gaussian == v {
                    return Ok(());
                }
                if self.tool == super::Tool::Move {
                    // 修改已有蒙版的滤镜时，不能把另一个工具记忆的透明度带到该层。
                    let alpha = self.options.effect_opacity();
                    self.options.blur_alpha = alpha;
                    self.options.mosaic_alpha = alpha;
                }
                self.options.gaussian = v;
                self.update_object(true)?;
            }
            Kind(k) => self.options.kind = k,
            Fill(v) => {
                if self.options.shape().fill == v {
                    return Ok(());
                }
                self.options.shape_mut().fill = v;
                self.update_object(true)?;
            }
            Border => {
                let r = Area::canvas(self.base.as_ref().unwrap().dimensions());
                let layer = self.shape((0., 0.), (r.w, r.h));
                self.change(|d| {
                    d.insert(layer);
                    Ok(())
                })?;
            }
            Align(align) => {
                if self.options.font.align == align {
                    return Ok(());
                }
                self.options.font.align = align;
                self.update_object(true)?;
            }
            Page(page) => {
                self.panel = page;
                self.inspector_scroll.set_offset(Default::default());
                self.collapsed = false;
            }
            Collapse => self.collapsed ^= true,
            Layer(id) => self.select_layer(id)?,
            Visible(id) => self.change(|d| d.set_visible(id, !d.layer(id)?.visible()))?,
            Lock(id) => self.change(|d| d.set_locked(id, !d.layer(id)?.locked()))?,
            New(adjust) => {
                self.change(|d| {
                    if adjust {
                        d.add(tr("调色层"), LayerKind::Adjustment(Adjustment::default()));
                    } else {
                        d.add(tr("绘制层"), LayerKind::Paint);
                    }
                    Ok(())
                })?;
                if adjust {
                    self.switch(super::Tool::Adjust)?;
                } else {
                    self.panel = Panel::Layers;
                }
            }
            Reset => self.change(|d| {
                let id = Self::adjustment(d).context(tr("请先选择调色层"))?.id();
                d.select(id)?;
                d.replace_object(id, LayerKind::Adjustment(Adjustment::default()))
            })?,
            Duplicate => self.change(|d| {
                let name = format!("{} · {}", d.current()?.name(), tr("副本"));
                let id = d.duplicate(d.current()?.id())?;
                d.rename(id, name)
            })?,
            Delete => self.change(|d| d.delete(d.current()?.id()))?,
            Order(up) => self.change(|d| {
                let id = d.current()?.id();
                let i = d.layers().iter().position(|l| l.id() == id).unwrap();
                let to = if up {
                    (i + 1).min(d.layers().len() - 1)
                } else {
                    i.saturating_sub(1)
                };
                d.reorder(id, to)
            })?,
            Clear => {
                if self.floating.is_some() {
                    self.abort();
                }
                self.set_selection(None);
            }
            Erase | UnlockErase | Paint | CropSelection => {
                if matches!(a, Erase | UnlockErase) {
                    self.check_pixels(a == UnlockErase)?;
                }
                let sel = self.selection.clone().unwrap();
                let color = self.options.color;
                self.change(|d| match a {
                    Erase | UnlockErase => {
                        if a == UnlockErase {
                            d.set_locked(d.current()?.id(), false)?;
                        }
                        sel.delete(d)
                    }
                    Paint => {
                        if d.current().is_err()
                            || d.current()?.locked()
                            || !d.current()?.visible()
                            || !matches!(
                                d.current()?.kind(),
                                LayerKind::Background | LayerKind::Paint | LayerKind::Bitmap(_)
                            )
                        {
                            d.add(tr("绘制层"), LayerKind::Paint);
                        }
                        sel.fill(d, color, 1.)
                    }
                    _ => sel.crop(d),
                })?;
                if a == CropSelection {
                    self.set_selection(None);
                    self.stage.reset();
                }
            }
            Ground(fill) => self.change(|d| {
                d.composition.fill = fill;
                Ok(())
            })?,
            Format(f) => self.format = f,
            Lossless => self.lossless ^= true,
            Cancel => {
                if let Some(p) = &mut self.progress {
                    p.cancel = true
                }
            }
            _ => {}
        }
        if matches!(a, Duplicate | Delete | Lock(_) | Visible(_)) {
            self.sync_object();
        }
        Ok(())
    }
}
impl WorkspaceWindow {
    pub(crate) fn select_picture_color(
        &mut self,
        id: TabId,
        i: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.edit_action(id, Action::Color(i), w, cx);
    }
    pub(super) fn edit_action(&mut self, id: TabId, a: Action, w: &mut Window, cx: &mut Cx) {
        if app(cx).blocked() || matches!(self.modal, Modal::BatchName(_)) {
            return;
        }
        if self.modal == Modal::PictureParam {
            self.close_param(id, cx);
        }
        let colors = app(cx).config.brushes.picture_colors;
        let e = &mut pic_mut(cx, id).editor;
        if !e.enabled(a) {
            return;
        }
        if a == Action::Abort {
            w.release_pointer();
        }
        e.picker = None;
        let rev = e.revision;
        let result = match a {
            Action::Back => return self.leave_editor(id, w, cx),
            Action::Queue(c) => return self.queue_action(id, c, w, cx),
            Action::Export => return self.choose_output(id, w, cx),
            Action::SaveAs => return self.choose_named_output(id, false, w, cx),
            Action::ChooseBatch => return self.choose_batch(id, pic(cx, id).path.clone(), w, cx),
            Action::Color(i) => {
                let [_, r, g, b] = colors[i].to_be_bytes();
                e.set_color([r, g, b, 255]);
                Ok(())
            }
            Action::Copy(_) | Action::Float | Action::Cut(_) => {
                if matches!(a, Action::Float | Action::Cut(_))
                    && let Err(err) = e.check_pixels(a == Action::Cut(true))
                {
                    return finish(id, rev, Err(err), cx);
                }
                let doc = e.base.clone().unwrap();
                let source = e.preview.as_ref().unwrap().full.clone();
                let sel = e.selection.clone().unwrap();
                e.rendering = true;
                let name = tr("选区副本");
                let job = cx.background_spawn(async move {
                    if let Action::Cut(unlock) = a {
                        let mut d = doc;
                        if unlock {
                            d.set_locked(d.current()?.id(), false)?;
                        }
                        sel.cut_to_layer(&mut d, &source, name)?;
                        Ok((Some(d), None))
                    } else if let Action::Copy(mode) = a {
                        let mut d = doc;
                        sel.copy_to_layer(&mut d, &source, mode, name)?;
                        Ok::<_, anyhow::Error>((Some(d), None))
                    } else {
                        Ok((None, Some(sel.float(&doc, &source)?)))
                    }
                });
                cx.spawn(async move |_, cx| {
                    let result = job.await;
                    cx.update(|cx| {
                        let Some(e) = pending(cx, id, rev) else {
                            return;
                        };
                        e.rendering = false;
                        let result = result.and_then(|(doc, f)| {
                            if let Some(d) = doc {
                                e.tiles.changed(e.base.as_ref(), &d);
                                e.commit(d)?;
                            }
                            e.floating = f;
                            Ok(())
                        });
                        finish(id, rev, result, cx);
                    });
                })
                .detach();
                Ok(())
            }
            _ => e.command(a),
        };
        // 手动点侧栏开关或选择具体面板才修改默认值；手势修改 collapsed 只为当前操作让路。
        if result.is_ok() && matches!(a, Action::Collapse | Action::Page(_)) {
            let e = &pic(cx, id).editor;
            let key = if e.is_batch() {
                "pictures.batch_sidebar_folded"
            } else {
                "pictures.editor_sidebar_folded"
            };
            self.remember_panel(key, e.collapsed, cx);
        }
        if matches!(a, Action::Tool(Tool::Text)) {
            cx.background_spawn(async {
                engine::typography::font_database();
            })
            .detach();
            font_index::load(cx);
        }
        if matches!(a, Action::Format(_)) {
            batch::replan(id, cx);
        }
        if a == Action::Lossless && pic(cx, id).editor.comparison.is_some() {
            self.compare_preview(id, true, cx);
        }
        finish(id, rev, result, cx);
    }
    pub(crate) fn editor_space_up(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        if let Some((row, shift)) = tab_mut(cx, id)
            .picture_mut()
            .and_then(|p| p.editor.batch_space.take())
        {
            self.queue_action(id, queue::Command::Check(row, shift), w, cx);
        }
    }
    pub(crate) fn picture_editor_key(
        &mut self,
        id: TabId,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        let ctrl = m.control && !m.alt;
        if let Modal::BatchName(field) = self.modal {
            if self.field.is_composing() {
                return false;
            }
            match key {
                "escape" => self.modal = Modal::None,
                "enter" => self.apply_name(id, field, cx),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        if self.modal == Modal::PictureParam {
            return self.param_key(id, key, m.shift, cx);
        }
        let e = &pic(cx, id).editor;
        if e.text.as_ref().is_some_and(|t| t.field.is_composing()) {
            return false;
        }
        if key == "escape"
            && (e.gesture.is_some()
                || e.slider.is_some()
                || e.picker.is_some()
                || e.motion.is_some())
        {
            w.release_pointer();
            pic_mut(cx, id).editor.cancel_pointer();
            cx.notify();
            return true;
        }
        if e.typing() {
            return self.inline_key(id, event, w, cx);
        }
        if m.alt || m.platform {
            return false;
        }
        if ctrl && key == "d" && e.selection_active() && (e.gesture.is_some() || e.motion.is_some())
        {
            w.release_pointer();
            let e = &mut pic_mut(cx, id).editor;
            e.cancel_pointer();
            if e.floating.is_some() {
                e.abort();
            }
            e.set_selection(None);
            cx.notify();
            return true;
        }
        if !e.polygon.points.is_empty() {
            let rev = e.revision;
            let e = &mut pic_mut(cx, id).editor;
            let result = match (ctrl, key) {
                (false, "escape") => {
                    e.polygon = Default::default();
                    Ok(())
                }
                (true, "d") => {
                    e.polygon = Default::default();
                    e.set_selection(None);
                    Ok(())
                }
                (false, "backspace") => {
                    e.polygon.points.pop();
                    Ok(())
                }
                (false, "enter") => e.close_polygon(),
                _ => return true,
            };
            finish(id, rev, result, cx);
            return true;
        }
        if e.selection_active()
            && !ctrl
            && matches!(
                key,
                "delete" | "backspace" | "left" | "right" | "up" | "down"
            )
        {
            // 即使当前层锁定或正在提取，也必须消费按键，不能落到删层或移除批量行。
            if e.pending_edit() || !e.editable() {
                return true;
            }
            if matches!(key, "delete" | "backspace") {
                if !event.is_held {
                    self.edit_action(id, Action::Erase, w, cx);
                }
                return true;
            }
            let step = if m.shift { 10 } else { 1 };
            let (x, y) = match key {
                "left" => (-step, 0),
                "right" => (step, 0),
                "up" => (0, -step),
                _ => (0, step),
            };
            let rev = e.revision;
            let e = &mut pic_mut(cx, id).editor;
            let result = if e.tool == Tool::Marquee {
                e.selection
                    .as_ref()
                    .unwrap()
                    .translated(x, y)
                    .map(|s| e.set_selection(Some(s)))
            } else {
                e.pixel_pose((x, y)).and_then(|_| e.end_motion())
            };
            transform::pump(id, cx);
            finish(id, rev, result, cx);
            return true;
        }
        let action = match (ctrl, key) {
            (false, "escape") if e.pending_edit() => Action::Abort,
            (false, "escape") if e.comparison.is_some() => Action::Compare,
            (false, "escape") if e.selection.is_some() => Action::Clear,
            (false, "escape") if self.app_fullscreen() => return false,
            (false, "escape") => Action::Back,
            (false, "enter") if e.pending_edit() => Action::Apply,
            (true, "s") if e.pending_edit() => {
                self.notify(tr("请先应用或取消当前编辑"), cx);
                return true;
            }
            (true, "s") if m.shift => Action::SaveAs,
            (true, "s") => Action::Export,
            (true, "z") if !m.shift => Action::Undo,
            (true, "z" | "y") => Action::Redo,
            (true, "0") => Action::Fit,
            (true, "1") => Action::Actual,
            (true, "d") => Action::Clear,
            (false, "v") => Action::Tool(Tool::Move),
            (false, "m") => Action::Tool(Tool::Marquee),
            (false, "c") => Action::Tool(Tool::Crop),
            (false, "b") => Action::Tool(Tool::Pen),
            (false, "u") => Action::Tool(Tool::Shape),
            (false, "t") => Action::Tool(Tool::Text),
            (false, "e") => Action::Tool(Tool::Eraser),
            (false, "i") => Action::Tool(Tool::Picker),
            (false, "g") => Action::Tool(Tool::Effect),
            (false, "a") => Action::Tool(Tool::Adjust),
            (false, "delete" | "backspace")
                if e.tool == Tool::Move
                    && e.doc()
                        .and_then(|d| d.current().ok())
                        .is_some_and(|l| !matches!(l.kind(), LayerKind::Background)) =>
            {
                Action::Delete
            }
            (false, "left" | "right" | "up" | "down")
                if e.tool == Tool::Move
                    && e.editable()
                    && !e.pending_edit()
                    && (e.object_rect().is_some() || e.text_object().is_some()) =>
            {
                let step = if m.shift { 10. } else { 1. };
                let (dx, dy) = match key {
                    "left" => (-step, 0.),
                    "right" => (step, 0.),
                    "up" => (0., -step),
                    _ => (0., step),
                };
                let rev = e.revision;
                let result = pic_mut(cx, id).editor.nudge(dx, dy);
                finish(id, rev, result, cx);
                return true;
            }

            (true, "a") if e.is_batch() => Action::Queue(queue::Command::Select(Some(true))),
            (false, "delete") if e.selection.is_some() => return true,
            (false, "delete") if e.is_batch() => Action::Queue(queue::Command::Remove(None)),
            (false, "left" | "right" | "up" | "down") if e.dial_open => {
                let sign = if matches!(key, "left" | "down") {
                    -1.
                } else {
                    1.
                };
                let angle = Param::Angle.value(e) + sign * if m.shift { 15. } else { 0.1 };
                self.param_change(id, Param::Angle, angle % 360., true, cx);
                return true;
            }
            (false, "up" | "down") if e.is_batch() => {
                let b = e.batch.as_ref().unwrap();
                let next = b.focus.map_or(0, |i| {
                    if key == "up" {
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(b.items.len().saturating_sub(1))
                    }
                });
                self.focus_item(id, next, cx);
                return true;
            }
            (false, "space") => {
                if !self.space
                    && let Some(i) = e.batch.as_ref().and_then(|b| b.focus)
                {
                    pic_mut(cx, id).editor.batch_space = Some((i, m.shift));
                }
                self.space = true;
                cx.notify();
                return true;
            }
            _ => return false,
        };
        if !event.is_held || matches!(action, Action::Undo | Action::Redo) {
            self.edit_action(id, action, w, cx);
        }
        true
    }
}
