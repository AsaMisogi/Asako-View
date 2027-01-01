//! --smoke-parked：多开两本 PDF，验证切走的标签上一屏纹理在另一标签持续渲染后仍然存活。
//!
//! 只读取与缓存保留实现无关的公开状态（缓存内容、绘制计划、已绘制键与在途工单），
//! 因此同一份场景可以在未修复的版本上运行，并按预期在切回时失败。
use super::*;
use anyhow::ensure;
use std::collections::HashSet;

struct Parked {
    root: Entity<WorkspaceWindow>,
    ok: Rc<Cell<bool>>,
    start: Instant,
    stage: usize,
    stable: usize,
    a: TabId,
    b: TabId,
    keep: Vec<Key>,
    parked_bytes: usize,
    budget: usize,
    seen: HashSet<Key>,
    inserted: usize,
    drops: usize,
    flips: usize,
}

fn visible_keys(s: &DocumentSession) -> Vec<Key> {
    let mut seen = HashSet::new();
    s.plan
        .iter()
        .filter(|(_, p)| matches!(p, Priority::VisibleBase | Priority::VisibleTile))
        .map(|(key, _)| *key)
        .filter(|key| seen.insert(*key))
        .collect()
}

fn estimate(s: &DocumentSession, key: Key) -> usize {
    key.0
        .layer
        .region(s.layout.size(key.0.page))
        .map_or(0, |r| r.width as usize * r.height as usize * 4)
}

/// 本帧所有可见底图与高清块都已从缓存画出，且没有在途工单；倍率落定后键才稳定。
fn settled(s: &DocumentSession) -> bool {
    let keys = visible_keys(s);
    if keys.is_empty() || s.motion.is_some() {
        return false;
    }
    let z = s.view.zoom();
    if (0.5..=4.).contains(&z)
        && s.raster_target.levels().last() != Some(Level::device(z * s.dimensions.2))
    {
        return false;
    }
    keys.iter()
        .all(|key| s.painted.contains(key) && s.pending(key).is_none())
}

fn cached_bytes(cx: &mut App, key: &Key) -> usize {
    state(cx)
        .cache
        .lru
        .get(key)
        .and_then(|image| image.as_bytes(0).map(|bytes| bytes.len()))
        .unwrap_or(0)
}

impl Parked {
    fn step(&mut self, w: &mut Window, cx: &mut App) -> anyhow::Result<bool> {
        ensure!(
            self.start.elapsed().as_secs() < 240,
            "parked 冒烟超时，阶段 {}，翻页 {} 次",
            self.stage,
            self.flips
        );
        #[cfg(windows)]
        ensure!(app(cx).tray.is_none() && app(cx).test, "测试隔离失效");
        let (loading, tabs, side, split) = {
            let root = self.root.read(cx);
            (
                root.loading,
                root.nav.tabs.clone(),
                root.side,
                root.split.is_some(),
            )
        };
        ensure!(!side && !split, "侧栏或分栏会额外占用预算");
        if loading > 0 {
            return Ok(false);
        }
        ensure!(
            self.root.read(cx).message.is_none(),
            "打开失败：{:?}",
            self.root.read(cx).message
        );
        ensure!(tabs.len() == 2, "请提供两本 PDF");
        match self.stage {
            0 => {
                for id in &tabs {
                    if app(cx).sessions.get(id).and_then(TabEntry::pdf).is_none() {
                        return Ok(false);
                    }
                }
                self.a = tabs[0];
                self.b = tabs[1];
                let a = self.a;
                self.root.update(cx, |v, cx| v.activate(a, w, cx));
                self.stage = 1;
                self.stable = 0;
            }
            1 => {
                let keys = {
                    let s = doc(cx, self.a);
                    ensure!(s.error.is_none(), "标签 A：{:?}", s.error);
                    if !settled(s) {
                        self.stable = 0;
                        return Ok(false);
                    }
                    self.stable += 1;
                    if self.stable < 3 {
                        return Ok(false);
                    }
                    visible_keys(s)
                };
                let mut keep = Vec::new();
                let mut bytes = 0usize;
                for key in keys {
                    if state(cx).cache.lru.contains(&key) {
                        bytes += cached_bytes(cx, &key);
                        keep.push(key);
                    }
                }
                ensure!(!keep.is_empty() && bytes > 0, "标签 A 没有可保留的可见纹理");
                println!("标签 A 上一屏 {} 个可见纹理，共 {} B", keep.len(), bytes);
                self.keep = keep;
                self.parked_bytes = bytes;
                let b = self.b;
                self.root.update(cx, |v, cx| v.activate(b, w, cx));
                self.stage = 2;
                self.stable = 0;
            }
            2 => {
                let keys = {
                    let s = doc(cx, self.b);
                    ensure!(s.error.is_none(), "标签 B：{:?}", s.error);
                    if !settled(s) {
                        self.stable = 0;
                        return Ok(false);
                    }
                    self.stable += 1;
                    if self.stable < 3 {
                        return Ok(false);
                    }
                    visible_keys(s)
                };
                let mut visible = 0usize;
                for key in &keys {
                    if state(cx).cache.lru.contains(key) {
                        visible += cached_bytes(cx, key);
                    }
                }
                let unit = self.parked_bytes.max(visible);
                let mb = (4 * unit).div_ceil(1 << 20).max(4);
                self.budget = mb << 20;
                TextureCache::resize(mb, w, cx);
                ensure!(
                    state(cx).cache.lru.used() <= self.budget,
                    "缩小预算后仍超限：{} > {}",
                    state(cx).cache.lru.used(),
                    self.budget
                );
                for key in &keys {
                    ensure!(
                        state(cx).cache.lru.contains(key),
                        "缩小预算淘汰了当前可见纹理 {key:?}"
                    );
                }
                self.drops = app(cx).cache.drops;
                self.seen = keys.into_iter().collect();
                self.inserted = 0;
                self.flips = 0;
                println!(
                    "标签 B 可见 {} B；预算缩到 {} MiB，开始连续翻页",
                    visible, mb
                );
                self.stage = 3;
            }
            3 => {
                let mut fresh = Vec::new();
                {
                    let s = doc(cx, self.b);
                    ensure!(s.error.is_none(), "标签 B：{:?}", s.error);
                    if !settled(s) {
                        return Ok(false);
                    }
                    for key in visible_keys(s) {
                        if self.seen.insert(key) {
                            fresh.push((key, estimate(s, key)));
                        }
                    }
                }
                for (key, est) in fresh {
                    let actual = cached_bytes(cx, &key);
                    self.inserted += if actual > 0 { actual } else { est };
                }
                if self.inserted >= 3 * self.budget && self.flips >= 8 {
                    ensure!(
                        app(cx).cache.drops > self.drops,
                        "缓存未发生淘汰，测试未覆盖回收路径"
                    );
                    println!(
                        "翻页 {} 次，新插入 {} B，释放 {} 张纹理",
                        self.flips,
                        self.inserted,
                        app(cx).cache.drops - self.drops
                    );
                    let a = self.a;
                    self.root.update(cx, |v, cx| v.activate(a, w, cx));
                    self.stage = 4;
                    return Ok(false);
                }
                ensure!(self.flips < 400, "翻页 {} 次仍不足以制造淘汰", self.flips);
                shortcut(w, cx, "pagedown");
                self.flips += 1;
            }
            4 => {
                // 切回后的同一回合还没有绘制新帧，缓存内容即切走期间的存活结果。
                let missing: Vec<Key> = {
                    let cache = &state(cx).cache.lru;
                    self.keep
                        .iter()
                        .copied()
                        .filter(|key| !cache.contains(key))
                        .collect()
                };
                ensure!(
                    missing.is_empty(),
                    "切走的标签上一屏 {} 个纹理被淘汰：{:?}",
                    missing.len(),
                    missing
                );
                self.stage = 5;
            }
            5 => {
                // 切回首帧必须直接命中缓存：全部可见键已绘制，且没有重新派工。
                let (keys, pending, painted) = {
                    let s = doc(cx, self.a);
                    ensure!(s.error.is_none(), "标签 A：{:?}", s.error);
                    let keys = visible_keys(s);
                    let pending: Vec<Key> = keys
                        .iter()
                        .copied()
                        .filter(|key| s.pending(key).is_some())
                        .collect();
                    let painted = keys.iter().all(|key| s.painted.contains(key));
                    (keys, pending, painted)
                };
                ensure!(!keys.is_empty(), "切回后没有可见键");
                ensure!(
                    pending.is_empty(),
                    "切回首帧重新派工 {} 个键：{:?}",
                    pending.len(),
                    pending
                );
                ensure!(painted, "切回首帧未直接绘制缓存纹理");
                println!(
                    "切回标签 A：{} 个可见纹理全部命中缓存，零重新派工；缓存 {} / {} B",
                    keys.len(),
                    state(cx).cache.lru.used(),
                    self.budget
                );
                self.ok.set(true);
                cx.quit();
                return Ok(true);
            }
            _ => unreachable!(),
        }
        Ok(false)
    }
}

pub(crate) fn run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let root = cx.entity();
    let handle = w.window_handle();
    let start = Instant::now();
    cx.spawn(async move |_, cx| {
        let mut state = Parked {
            root,
            ok,
            start,
            stage: 0,
            stable: 0,
            a: 0,
            b: 0,
            keep: Vec::new(),
            parked_bytes: 0,
            budget: 0,
            seen: HashSet::new(),
            inserted: 0,
            drops: 0,
            flips: 0,
        };
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(4))
                .await;
            let result = handle.update(cx, |_, w, cx| {
                draw(w, cx);
                state.step(w, cx)
            });
            match result {
                Ok(Ok(false)) => {}
                Ok(Ok(true)) => break,
                Ok(Err(e)) | Err(e) => {
                    eprintln!("parked 冒烟失败：{e:#}");
                    cx.update(|cx| cx.quit());
                    break;
                }
            }
        }
    })
    .detach();
}
