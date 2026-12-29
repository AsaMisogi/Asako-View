//! 后台图片标签：画面和解码源分开回收。按最近使用顺序分配，所有窗口共用，
//! 只在标签切换、后台解码完成和修改预算时结算，不在缩放或平移的每帧扫描。
use super::*;

pub(in crate::picture) fn park(id: TabId, cx: &mut App) {
    thumb_service::sync(id, Vec::new(), cx);
    let p = pic_mut(cx, id);
    if p.parked_at.is_some() {
        return;
    }
    p.parked_at = Some(Instant::now());
    p.set_window_hidden(true);
    p.remember_read();
    p.turns = Default::default();
    p.strip = None;
    p.wake = None;
    p.menu_hit = None;
    if let Some(s) = &mut p.network {
        s.forget_cold();
    }
    let mut removed = Vec::new();
    let mut composites = Vec::new();
    // 只保留当前页（或双页），不让后台标签各自养着一整个相册的预读任务。
    for (path, mut a) in std::mem::take(&mut p.assets) {
        if p.visible().contains(&path) && a.error.is_none() {
            if let Some(preview) = a.psd.as_mut().and_then(|doc| doc.suspend()) {
                composites.push(preview);
            }
            a.cutting = None;
            a.strip = Default::default();
            if p.is_remote(&path) {
                a.remote = None;
                a.loading = None;
                a.waiting = false;
            }
            p.assets.insert(path, a);
        } else {
            removed.push((path, a));
        }
    }
    forget_frame(id, cx);
    for mut preview in composites {
        preview.discard(cx, true);
    }
    for (path, a) in removed {
        cache::store(id, path, a, cx);
    }
    trim_parked(app(cx).config.cache_limit_mb, cx);
}

pub(crate) fn resume(id: TabId, cx: &mut App) {
    let Some(p) = state(cx)
        .sessions
        .get_mut(&id)
        .and_then(TabEntry::picture_mut)
    else {
        return;
    };
    if p.parked_at.take().is_none() {
        return;
    }
    // 先用原有纹理绘制，绝不在 UI 线程等待网络盘或大文件。仅重查长度和修改时间。
    // 同一路径可能在等待期间被 F5、旋转或色彩设置替换，弱引用只认原来的那份资产。
    let checks = p
        .assets
        .iter()
        .filter(|(path, a)| !p.is_remote(path) && a.preview.is_some() && a.loading.is_none())
        .map(|(path, a)| (path.clone(), a.file_stamp, Arc::downgrade(&a.visible)))
        .collect::<Vec<_>>();
    verify(id, checks, cx);
    trim_parked(app(cx).config.cache_limit_mb, cx);
}

pub(super) type Check = (PathBuf, Option<SourceStamp>, std::sync::Weak<AtomicBool>);
pub(super) fn verify(id: TabId, checks: Vec<Check>, cx: &mut App) {
    if checks.is_empty() {
        return;
    }
    let job = cx.background_spawn(async move {
        checks
            .into_iter()
            .filter(|(path, stamp, _)| stamp.is_none() || SourceStamp::read(path).ok() != *stamp)
            .collect::<Vec<_>>()
    });
    cx.spawn(async move |cx| {
        for (path, stamp, token) in job.await {
            cx.update(|cx| {
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                let Some(p) = e.picture_mut() else { return };
                let Some(a) = p.assets.get(&path) else { return };
                if a.file_stamp != stamp || !token.ptr_eq(&Arc::downgrade(&a.visible)) {
                    return;
                }
                let mut old = p.assets.remove(&path).unwrap();
                p.details = None;
                let show = p.parked_at.is_none();
                forget_frame(id, cx);
                old.discard(cx, true);
                if show {
                    cx.notify(owner);
                }
            });
        }
    })
    .detach();
}

pub(super) fn bytes(image: &Image) -> usize {
    image.as_bytes(0).map_or(0, |data| data.len())
}

impl Asset {
    pub(super) fn frame_bytes(&self) -> usize {
        self.preview.as_ref().map_or(0, |(_, im)| bytes(im))
            + self.draft.as_ref().map_or(0, |draft| bytes(&draft.image))
            + self.reduced.as_ref().map_or(0, |(_, im)| bytes(im))
            + self.tiles.values().map(bytes).sum::<usize>()
    }

    pub(super) fn source_bytes(&self) -> usize {
        self.levels.iter().map(|(_, im)| im.len()).sum::<usize>()
            + self.pyramid.as_ref().map_or(0, |p| p.resident_bytes())
            + if self.player.is_some() {
                playback::CACHE_BYTES
            } else {
                0
            }
    }

    /// 保留实际画过的块（含未补齐时的父块），不用截屏，也不复制像素。
    pub(super) fn prune_warm(&mut self, cx: &mut App) {
        let Some((grid, area)) = self.viewport else {
            return;
        };
        let mut visible = HashSet::new();
        if let Some((preview, _)) = &self.preview {
            for mut key in grid.keys(area, 0) {
                while key.0 < *preview {
                    if self.tiles.contains_key(&key) {
                        visible.insert(key);
                        break;
                    }
                    key = (key.0 * 2, key.1 / 2 / SIDE * SIDE, key.2 / 2 / SIDE * SIDE);
                }
            }
        }
        self.tiles.retain(|key, im| {
            if visible.contains(key) {
                return true;
            }
            release(im.clone(), cx);
            false
        });
    }

    pub(super) fn release_source(&mut self, cx: &mut App) {
        self.loading = None;
        self.waiting = false;
        self.cutting = None;
        // 精确缩小层就是上一屏，和快览一起结算；不能丢了再重新缩放。
        self.cancel_reduction();
        self.pyramid = None;
        self.remote = None;
        self.levels.clear();
        if self.player.take().is_some() {
            self.playing = None;
            self.stamp = None;
            self.drop_anim_cache(cx);
        }
        self.ready = self.preview.as_ref().is_some_and(|(s, _)| *s == 1);
        self.frame_only = !self.ready && self.preview.is_some();
    }
}

pub(crate) fn trim_parked(mb: usize, cx: &mut App) {
    let mut tabs = app(cx)
        .sessions
        .iter()
        .filter_map(|(&id, e)| {
            let p = e.picture()?;
            Some((p.parked_at?, id))
        })
        .collect::<Vec<_>>();
    tabs.sort_unstable_by_key(|&entry| std::cmp::Reverse(entry));
    // 只排后台和预读，前台显示必须的源、原图可见瓦片属于工作集，不以缓存
    // 淘汰方式破坏当前画面。停放源、帧、预读和已读页不再各享一份预算。
    let b = mb << 20;
    let mut edges = Vec::new();
    let mut active = Vec::new();
    let mut online = Vec::new();
    let mut other = 0;
    for (&id, e) in &app(cx).sessions {
        let Some(p) = e.picture() else { continue };
        if p.network.is_some() {
            online.push(id);
        }
        for (path, a) in &p.assets {
            if p.parked_at.is_some() || !p.visible().contains(path) {
                other += a.frame_bytes() + a.source_bytes();
                if p.parked_at.is_none() {
                    edges.push((id, path.clone()));
                }
            } else {
                active.push((id, path.clone()));
            }
        }
    }
    // 屏外预热按完整带保护边的块预留，结算时一并考虑多窗口和双页。
    // 缩小额度时撤回旧批次，保留屏幕正在采样的块，不让过期回调再把缓存填满。
    let tile_bytes = ((SIDE + 6) as usize).pow(2) * 4;
    let slots = (b / 4 / tile_bytes / active.len().max(1)).min(84);
    let reserve = slots * active.len() * tile_bytes;
    for (id, path) in active {
        let a = pic_mut(cx, id).assets.get_mut(&path).unwrap();
        if a.warm_slots > slots {
            let mut a = pic_mut(cx, id).assets.remove(&path).unwrap();
            a.cutting = None;
            a.prune_warm(cx);
            pic_mut(cx, id).assets.insert(path.clone(), a);
        }
        pic_mut(cx, id).assets.get_mut(&path).unwrap().warm_slots = slots;
    }
    let mut spare = b - reserve - cache::settle(b, other + reserve, cx);
    // 先保留最近停放标签的可见贴图，余量给紧邻预读，最后才给整图解码源。
    for &(_, id) in &tabs {
        let mut assets = std::mem::take(&mut pic_mut(cx, id).assets);
        let mut cost = assets.values().map(Asset::frame_bytes).sum::<usize>();
        if cost > spare {
            for a in assets.values_mut() {
                a.prune_warm(cx);
            }
            cost = assets.values().map(Asset::frame_bytes).sum();
        }
        if cost > spare {
            for mut a in assets.into_values() {
                a.discard(cx, true);
            }
        } else {
            spare -= cost;
            pic_mut(cx, id).assets = assets;
        }
    }
    for (id, path) in edges {
        let Some(mut a) = pic_mut(cx, id).assets.remove(&path) else {
            continue;
        };
        if a.source_bytes() + a.frame_bytes() > spare {
            a.release_source(cx);
            // 预读让路后标记已推迟，直到成为当前页再升级，避免每帧重新派工。
            a.deferred = true;
            if a.frame_bytes() > spare {
                a.discard(cx, true);
                a.size = None;
            }
        }
        spare -= a.frame_bytes() + a.source_bytes();
        pic_mut(cx, id).assets.insert(path, a);
    }
    // 远端冷源只有会话内存副本，和本地停放源共享余额，不在磁盘维持明文 LRU。
    for id in online {
        if let Some(session) = &mut pic_mut(cx, id).network {
            spare -= session.trim(spare);
        }
    }
    for (i, (_, id)) in tabs.into_iter().enumerate() {
        let mut assets = std::mem::take(&mut pic_mut(cx, id).assets);
        for a in assets.values_mut() {
            let cost = a.source_bytes();
            if cost > spare || (i != 0 && a.loading.is_some()) {
                a.release_source(cx);
            } else {
                spare -= cost;
            }
        }
        pic_mut(cx, id).assets = assets;
    }
}
