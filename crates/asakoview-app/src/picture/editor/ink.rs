//! 大笔刷逐段写增量，而不是把千个点各自变成一次 UI 任务。整笔仅有一个
//! LiveStroke / LiveErase 所有者；上次计算尚未结束时，前台只收集下一条有序折线。
use super::*;
use engine::compose::PixelRect;

pub(super) struct Queue {
    token: Arc<()>,
    pub up: bool,
    points: Vec<XY>,
}
impl Editor {
    pub(super) fn large_ink(&self) -> bool {
        matches!(self.gesture, Some(Gesture::QueuedInk(_)))
            || matches!(
                self.gesture,
                Some(Gesture::Stroke { .. } | Gesture::Erase(..))
            ) && self.brush().diameter_px >= 256.
    }
}
pub(super) fn push(
    g: &mut Gesture,
    draft: &mut Option<EditDocument>,
    p: XY,
    scale: f64,
) -> Result<Vec<PixelRect>> {
    match g {
        Gesture::Stroke {
            live,
            original,
            id,
            color,
        } => {
            let keys = live.push(p);
            let d = draft.as_mut().unwrap();
            live.update_preview(original, d, *id, *color, &keys)?;
            tiles::Cache::span_regions(scale, d, *id, live.spans())
        }
        Gesture::Erase(live, last) if *last != Some(p) => {
            *last = Some(p);
            *draft = None;
            live.push(p)?;
            *draft = Some(live.preview().clone());
            live.dirty_tiles_on(tiles::grid(), scale)
        }
        _ => Ok(vec![]),
    }
}
pub(super) fn dispatch(id: TabId, up: bool, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    e.input_frame.ticket = 0;
    let mut points = Vec::new();
    for (p, shift) in std::mem::take(&mut e.input_frame.line) {
        e.input_frame.applied(p, shift);
        points.push(e.stage.inverse(p));
    }
    if let Some(Gesture::QueuedInk(q)) = &mut e.gesture {
        q.points.extend(points);
        q.up |= up;
        return;
    }
    run(id, points, up, cx);
}
fn run(id: TabId, points: Vec<XY>, up: bool, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let rev = e.revision;
    if points.is_empty() {
        let result = if up {
            e.input_frame = Default::default();
            e.release_drag()
        } else {
            Ok(())
        };
        finish(id, rev, result, cx);
        return;
    }
    let token = Arc::new(());
    let active = Arc::downgrade(&token);
    let guard = active.clone();
    let mut gesture = e
        .gesture
        .replace(Gesture::QueuedInk(Queue {
            token,
            up,
            points: vec![],
        }))
        .unwrap();
    let mut draft = e.draft.clone();
    let scale = e.tiles.scale;
    let work = cx.background_spawn(async move {
        let mut dirty = vec![];
        for p in points {
            if active.strong_count() == 0 {
                return Ok(None);
            }
            dirty.extend(push(&mut gesture, &mut draft, p, scale)?);
        }
        dirty.sort_unstable_by_key(|r| (r.y, r.x));
        dirty.dedup();
        Ok::<_, anyhow::Error>(Some((gesture, draft, dirty)))
    });
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| {
            let Some(e) = pending(cx, id, rev) else {
                return;
            };
            let Some(Gesture::QueuedInk(q)) = &e.gesture else {
                return;
            };
            if !guard.ptr_eq(&Arc::downgrade(&q.token)) {
                return;
            }
            match result {
                Ok(Some((gesture, draft, dirty))) => {
                    let Some(Gesture::QueuedInk(q)) = e.gesture.replace(gesture) else {
                        unreachable!()
                    };
                    if scale == e.tiles.scale {
                        e.tiles.regions(dirty);
                    } else if let Some(doc) = &draft {
                        e.tiles.changed(e.draft.as_ref().or(e.base.as_ref()), doc);
                    }
                    e.draft = draft;
                    run(id, q.points, q.up, cx);
                    cx.notify(tab(cx, id).owner);
                }
                Err(err) => {
                    e.cancel_pointer();
                    finish(id, rev, Err(err), cx);
                }
                _ => {}
            }
        });
    })
    .detach();
}
