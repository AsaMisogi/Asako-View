//! 后台图片标签：画面和解码源分开回收。按最近使用顺序分配，所有窗口共用，
//! 只在标签切换、后台解码完成和修改预算时结算，不在缩放或平移的每帧扫描。
use super::*;

pub(in crate::picture) fn park(id: TabId, cx: &mut App) {
    let p = pic_mut(cx, id);
    if p.parked_at.is_some() {
        return;
    }
    p.parked_at = Some(Instant::now());
    p.set_window_hidden(true);
    p.recent_previews.clear();
    if let Some(s) = &mut p.network {
        s.forget_cold();
    }
    let mut removed = Vec::new();
    // 只保留当前页（或双页），不让后台标签各自养着一整个相册的预读任务。
    for (path, mut a) in std::mem::take(&mut p.assets) {
        if p.visible().contains(&path) && a.error.is_none() {
            if p.is_remote(&path) && a.remote.is_none() {
                a.loading = None;
                a.waiting = false;
            }
            p.assets.insert(path, a);
        } else {
            removed.push(a);
        }
    }
    p.last_frame.retain(|(k, _)| p.assets.contains_key(k));
    for mut a in removed {
        a.discard(cx, true);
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
                p.last_frame.clear();
                p.details = None;
                let show = p.parked_at.is_none();
                old.discard(cx, true);
                if show {
                    cx.notify(owner);
                }
            });
        }
    })
    .detach();
}

fn bytes(image: &Image) -> usize {
    image.as_bytes(0).map_or(0, |data| data.len())
}

impl Asset {
    fn frame_bytes(&self) -> usize {
        self.preview.as_ref().map_or(0, |(_, im)| bytes(im))
            + self.reduced.as_ref().map_or(0, |(_, im)| bytes(im))
            + self.tiles.values().map(bytes).sum::<usize>()
    }

    fn source_bytes(&self) -> usize {
        self.levels.iter().map(|(_, im)| im.len()).sum::<usize>()
            + self.pyramid.as_ref().map_or(0, |p| p.resident_bytes())
            + if self.player.is_some() {
                playback::CACHE_BYTES
            } else {
                0
            }
    }

    /// 保留实际画过的块（含未补齐时的父块），不用截屏，也不复制像素。
    fn prune_warm(&mut self, cx: &mut App) {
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
            cx.drop_image(im.clone(), None);
            false
        });
    }

    fn release_source(&mut self, cx: &mut App) {
        self.loading = None;
        self.waiting = false;
        self.cutting = None;
        if let Some(img) = self.clear_reduction() {
            cx.drop_image(img, None);
        }
        self.pyramid = None;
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
    // 纹理与解码源各有上限。源包含整图多级像素或常驻压缩块，给两份预算，
    // 避免两张大图对照时频繁重建；匿名文件的磁盘字节不伪算成常驻内存。
    let mut frames = mb << 20;
    let mut sources = frames * 2;
    let mut total: usize = tabs
        .iter()
        .map(|&(_, id)| {
            pic(cx, id)
                .assets
                .values()
                .map(Asset::frame_bytes)
                .sum::<usize>()
        })
        .sum();
    // 先从最旧标签回收屏外预热块，保证较老标签的最后一屏也有机会留下。
    for &(_, id) in tabs.iter().rev() {
        if total <= frames {
            break;
        }
        let mut assets = std::mem::take(&mut pic_mut(cx, id).assets);
        for a in assets.values_mut() {
            total -= a.frame_bytes();
            a.prune_warm(cx);
            total += a.frame_bytes();
        }
        pic_mut(cx, id).assets = assets;
    }
    for (i, (_, id)) in tabs.into_iter().enumerate() {
        let p = pic(cx, id);
        let cost = p.assets.values().map(Asset::frame_bytes).sum::<usize>();
        if cost > frames {
            clear(id, cx);
            continue;
        }
        frames -= cost;
        let mut assets = std::mem::take(&mut pic_mut(cx, id).assets);
        for a in assets.values_mut() {
            let cost = a.source_bytes();
            // 仅允许刚切走的一组完成在途解码，快速掠过多个标签时让路给前台。
            if cost > sources || (i != 0 && a.loading.is_some()) {
                a.release_source(cx);
            } else {
                sources -= cost;
            }
        }
        pic_mut(cx, id).assets = assets;
    }
}
