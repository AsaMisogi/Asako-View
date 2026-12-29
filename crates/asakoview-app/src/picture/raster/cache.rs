//! 当前屏是显示工作集；其余像素只能有一个所有者。离开工作集移动 Asset，
//! 回到工作集移出 LRU，不复制像素，也不在每个标签另开一份缓存。
//! 键中的 TabId 对应不可复用的会话；换方向、改色、重载、会话销毁统一失效。
use super::*;
use asakoview_core::tile::LruByteBudget;

type Key = (TabId, PathBuf);
type Tiles = HashMap<Tile, Image>;

pub(crate) struct PictureCache {
    read: LruByteBudget<Key, Asset>,
    detail: LruByteBudget<Key, Tiles>,
    passing: LruByteBudget<Key, Asset>,
    // 独立的稀疏层：一次单向扫过不会把刚才折返的画面和沿途采样点全冲掉。
    anchors: LruByteBudget<Key, Asset>,
}

#[derive(Default)]
struct Evicted {
    assets: Vec<Asset>,
    tiles: Vec<Tiles>,
}
impl Evicted {
    fn release(self, cx: &mut App) {
        for mut a in self.assets {
            a.discard(cx, true);
        }
        for tiles in self.tiles {
            for image in tiles.into_values() {
                release(image, cx);
            }
        }
    }
}

fn allowance(b: usize) -> usize {
    (b * 3 / 8).min(96 << 20)
}

// 两层共享动态预算，默认 256 MiB 最多借用 160 MiB；争用时先归还普通路过页，
// 然后是折返点/采样页。所有窗口共用这一份限额，不影响已读层的保底容量。
fn passing_limit(b: usize) -> usize {
    (b * 5 / 8).min(384 << 20)
}

impl PictureCache {
    fn new(b: usize) -> Self {
        Self {
            read: LruByteBudget::new(allowance(b)),
            detail: LruByteBudget::new(b / 4),
            passing: LruByteBudget::new(passing_limit(b) * 3 / 4),
            anchors: LruByteBudget::new(passing_limit(b) / 4),
        }
    }
    fn used(&self) -> usize {
        self.read.used() + self.detail.used() + self.passing.used() + self.anchors.used()
    }

    fn trim(&mut self, b: usize, other: usize) -> Evicted {
        let mut out = Evicted::default();
        out.assets.extend(self.read.set_budget(allowance(b)));
        out.tiles.extend(self.detail.set_budget(b / 4));
        out.assets
            .extend(self.passing.set_budget(passing_limit(b) * 3 / 4));
        out.assets
            .extend(self.anchors.set_budget(passing_limit(b) / 4));
        // 优先让高速扫过的页让路。发生争用时，已读层归还借来的 1/8；
        // 其余标签和邻图只能使用本次结算剩下的额度。
        let spare = b.saturating_sub(other);
        if self.used() > spare {
            out.assets.extend(self.passing.trim_to(
                spare.saturating_sub(self.read.used() + self.detail.used() + self.anchors.used()),
            ));
            out.assets.extend(
                self.anchors
                    .trim_to(spare.saturating_sub(self.read.used() + self.detail.used())),
            );
            out.assets.extend(
                self.read.trim_to(
                    (b / 4)
                        .min(96 << 20)
                        .max(spare.saturating_sub(self.detail.used())),
                ),
            );
        }
        out.tiles
            .extend(self.detail.remove_where(|k| !self.read.contains(k)));
        out
    }

    fn forget(&mut self, matches: impl Fn(&Key) -> bool) -> Evicted {
        let mut assets = self.read.remove_where(&matches);
        assets.extend(self.passing.remove_where(&matches));
        assets.extend(self.anchors.remove_where(&matches));
        Evicted {
            assets,
            tiles: self.detail.remove_where(matches),
        }
    }
    fn insert(&mut self, key: Key, mut a: Asset, double: bool) -> Evicted {
        let mut out = Evicted::default();
        if a.read && !a.tiles.is_empty() {
            // 只留最近两屏的实际可见块。适页纹理独立计费，大图不会挤掉整卷近期阅读。
            let tiles = std::mem::take(&mut a.tiles);
            let bytes = tiles.values().map(parked::bytes).sum();
            out.tiles
                .extend(self.detail.insert(key.clone(), tiles, bytes));
            let limit = if double { 4 } else { 2 };
            let old = self.detail.keys().skip(limit).cloned().collect::<Vec<_>>();
            for k in old {
                out.tiles.extend(self.detail.remove(&k));
            }
        }
        let bytes = a.frame_bytes();
        let layer = if a.read {
            &mut self.read
        } else if a.anchor {
            &mut self.anchors
        } else {
            &mut self.passing
        };
        out.assets.extend(layer.insert(key, a, bytes));
        // 预览是细节的尺寸、色彩和版本依据，绝不单独复活没有预览的孤块。
        out.tiles
            .extend(self.detail.remove_where(|k| !self.read.contains(k)));
        out
    }
}

/// 回收由配置、标签生命周期和预读交付驱动。没有冷图片时不创建表。
pub(super) fn settle(b: usize, other: usize, cx: &mut App) -> usize {
    let Some(cache) = state(cx).picture_cache.as_deref_mut() else {
        return 0;
    };
    let out = cache.trim(b, other);
    let used = cache.used();
    out.release(cx);
    used
}
pub(super) fn forget_tab(id: TabId, cx: &mut App) {
    if let Some(cache) = state(cx).picture_cache.as_deref_mut() {
        cache.forget(|key| key.0 == id).release(cx);
    }
}
pub(in crate::picture) fn forget_path(key: &Path, cx: &mut App) {
    if let Some(cache) = state(cx).picture_cache.as_deref_mut() {
        cache.forget(|k| file_key(&k.1) == key).release(cx);
    }
}
pub(in crate::picture) fn written(path: &Path, cx: &mut App) {
    thumb_service::invalidate(None, path, cx);
    // 写回可能影响另一个窗口的当前页、预读和已读帧。撤销在途任务以免旧戳回填。
    if let Some(cache) = state(cx).picture_cache.as_deref_mut() {
        cache.forget(|key| key.1 == path).release(cx);
    }
    let affected = state(cx)
        .sessions
        .iter_mut()
        .filter_map(|(&id, e)| {
            let owner = e.owner;
            let p = e.picture_mut()?;
            let a = p.assets.remove(path)?;
            p.details = None;
            Some((id, owner, a))
        })
        .collect::<Vec<_>>();
    for (id, owner, mut a) in affected {
        forget_frame(id, cx);
        a.discard(cx, true);
        cx.notify(owner);
    }
}

pub(super) fn hit(id: TabId, path: &Path, cx: &App) -> bool {
    let Some(c) = app(cx).picture_cache.as_deref() else {
        return false;
    };
    let k = (id, path.to_owned());
    c.read.contains(&k) || c.passing.contains(&k) || c.anchors.contains(&k)
}
pub(super) fn has_read(id: TabId, path: &Path, cx: &App) -> bool {
    app(cx)
        .picture_cache
        .as_deref()
        .is_some_and(|c| c.read.peek(&(id, path.to_owned())).is_some())
}
pub(super) fn take(id: TabId, path: &Path, cx: &mut App) -> Option<Asset> {
    let cache = state(cx).picture_cache.as_deref_mut()?;
    let key = (id, path.to_owned());
    let mut a = cache
        .read
        .remove(&key)
        .or_else(|| cache.passing.remove(&key))
        .or_else(|| cache.anchors.remove(&key))?;
    if let Some(tiles) = cache.detail.remove(&key) {
        a.tiles = tiles;
    }
    // 回看先使用已画过的纹理，再在后台核对源戳。只对重新进入视口的页做一次
    // 元数据读取；悬停不会进入此处。旧回执不能使重载后的同名页失效。
    if a.file_stamp.is_some() && !pic(cx, id).is_remote(path) {
        parked::verify(
            id,
            vec![(path.to_owned(), a.file_stamp, Arc::downgrade(&a.visible))],
            cx,
        );
    }
    #[cfg(feature = "smoke")]
    if a.read
        && let Some(test) = &mut pic_mut(cx, id).strip_test
    {
        test.read_hits += 1;
    }
    Some(a)
}
pub(super) fn store(id: TabId, path: PathBuf, mut a: Asset, cx: &mut App) {
    a.drop_layers(cx);
    a.visible.store(false, Ordering::Relaxed);
    a.loading = None;
    a.waiting = false;
    a.cutting = None;
    a.strip = Default::default();
    if a.error.is_some() || a.player.is_some() || (a.preview.is_none() && a.draft.is_none()) {
        a.discard(cx, true);
        return;
    }
    a.prune_warm(cx);
    a.release_source(cx);
    a.playing = None;
    if !a.read {
        for (_, im) in a.tiles.drain() {
            release(im, cx);
        }
    }
    // 预读的 APNG/WebP 等可能尚未做动图探测，不能因首帧清晰就永远停在第一帧。
    if a.unchecked_animation() {
        a.frame_only = false;
    }
    let double = pic(cx, id).double();
    let b = app(cx).config.cache_limit_mb << 20;
    state(cx)
        .picture_cache
        .get_or_insert_with(|| Box::new(PictureCache::new(b)))
        .insert((id, path), a, double)
        .release(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passing_is_bounded_even_with_a_large_cache() {
        assert_eq!(passing_limit(128 << 20), 80 << 20);
        assert_eq!(passing_limit(1024 << 20), 384 << 20);
    }

    #[test]
    fn passing_pages_do_not_evict_read_spreads_and_budget_shrinks() {
        let mut c = PictureCache::new(4096);
        let key = |i: usize| (1, PathBuf::from(i.to_string()));
        let sample = |read| Asset {
            read,
            preview: Some((2, texture(RgbaImage::new(8, 8)))),
            ..Default::default()
        };
        for i in 0..6 {
            c.insert(key(i), sample(true), false);
        }
        for i in 6..50 {
            c.insert(key(i), sample(false), false);
        }
        assert!(c.read.peek(&key(0)).is_some());
        assert!(!c.passing.contains(&key(7)));
        c.trim(2048, 1900);
        assert_eq!(c.read.used(), 512);
        assert_eq!(c.passing.used(), 0);
        assert!(c.read.contains(&key(5)));
        assert!(!c.read.contains(&key(0)));
        assert!(!c.read.contains(&(2, PathBuf::from("5"))));
        c.forget(|k| k.0 == 1);
        assert_eq!(c.used(), 0);
    }

    #[test]
    fn sparse_anchors_outlive_a_sweep_but_share_the_budget() {
        let mut c = PictureCache::new(8192);
        let key = |i: usize| (1, PathBuf::from(i.to_string()));
        for i in 0..225 {
            c.insert(
                key(i),
                Asset {
                    anchor: i == 1,
                    preview: Some((2, texture(RgbaImage::new(8, 8)))),
                    ..Default::default()
                },
                false,
            );
        }
        assert!(c.anchors.contains(&key(1)) && !c.passing.contains(&key(2)));
        c.trim(8192, 8192 - 256);
        assert_eq!(c.used(), 256);
        assert!(c.anchors.contains(&key(1)));
        c.trim(8192, 8192);
        assert_eq!(c.used(), 0);
    }

    #[test]
    fn detail_keeps_two_recent_screens_without_dropping_fit_layers() {
        for double in [false, true] {
            let mut c = PictureCache::new(64 << 10);
            let key = |i: usize| (2, PathBuf::from(i.to_string()));
            for i in 0..6 {
                let mut a = Asset {
                    read: true,
                    preview: Some((2, texture(RgbaImage::new(4, 4)))),
                    ..Default::default()
                };
                a.tiles.insert((1, 0, 0), texture(RgbaImage::new(8, 8)));
                c.insert(key(i), a, double);
            }
            let kept = if double { 4 } else { 2 };
            assert_eq!(c.detail.used(), kept * 256);
            for i in 0..6 {
                assert_eq!(c.detail.contains(&key(i)), i >= 6 - kept);
                assert!(c.read.contains(&key(i)));
            }
            c.trim(512, 0);
            assert_eq!(c.detail.used(), 0);
            assert!(c.used() <= 512);
        }
    }
}
