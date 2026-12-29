//! 改名只切换文件身份，不重置相机或退出编辑器。目录按原偏好异步排序，显式图集不改顺序。
use super::*;
use asakoview_image::edit::SourceStamp;

impl Picture {
    pub(crate) fn rename_locked(&self, key: &Path) -> bool {
        (file_key(&self.path) == key || self.editor.uses_batch_path(key))
            && self.editor.rename_locked()
    }
    pub(crate) fn stamp_for(&self, path: &Path) -> Option<SourceStamp> {
        self.menu_hit
            .as_ref()
            .filter(|h| h.path == path)
            .and_then(|h| h.stamp)
            .or_else(|| self.assets.get(path)?.file_stamp)
    }
}

pub(crate) fn prepare_move(key: &Path, cx: &mut App) {
    for p in state(cx)
        .sessions
        .values_mut()
        .filter_map(TabEntry::picture_mut)
    {
        for (path, a) in &mut p.assets {
            if file_key(path) == key {
                a.stop_for_rename();
            }
        }
    }
}

pub(crate) fn finish_move(old: &Path, new: &Path, stamp: SourceStamp, cx: &mut App) {
    let key = file_key(old);
    for path in [old, new] {
        thumb_service::invalidate(None, path, cx);
        raster::cache::forget_path(&file_key(path), cx);
    }
    let ids: Vec<_> = app(cx)
        .sessions
        .iter()
        .filter_map(|(&id, e)| e.picture().map(|_| id))
        .collect();
    for id in ids {
        editor::rename_queue(id, &key, new, cx);
        let p = pic_mut(cx, id);
        let current = file_key(&p.path) == key;
        let scanning =
            p.scan.is_some() && p.path.parent().map(file_key) == key.parent().map(Path::to_owned);
        // 普通目录只有一个父级。先排除无关标签，长列表只比较文件名，避免逐项解析绝对路径。
        if !p.gallery && !current && p.path.parent().map(file_key).as_deref() != key.parent() {
            continue;
        }
        let tail = key.file_name().unwrap().to_string_lossy();
        let matches = |path: &Path| {
            if path == old {
                return true;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            name.chars().flat_map(char::to_lowercase).eq(tail.chars()) && file_key(path) == key
        };
        if let Some(first) = p.files.iter().position(|f| matches(f)) {
            let files = Arc::make_mut(&mut p.files);
            files[first] = new.into();
            // 显式图集可能重复同一页，当前页下标本身必须留在原来的槽位。
            if p.gallery {
                for file in &mut files[first + 1..] {
                    if matches(file) {
                        *file = new.into();
                    }
                }
            }
        } else if !current && !scanning {
            continue;
        }
        if current {
            p.path = new.to_owned();
        }
        p.scan = None;
        p.list_revision += 1;
        p.menu_hit = None;
        p.turns = Default::default();
        p.strip = None;
        p.wake = None;
        p.slides.cancel();
        let asset = p
            .assets
            .keys()
            .find(|k| matches(k))
            .cloned()
            .and_then(|k| p.assets.remove(&k));
        let rescan =
            (p.sortable() && !p.editor.detached).then(|| (p.path.clone(), p.prefs.clone()));
        let reload = p
            .details
            .as_mut()
            .is_some_and(|d| d.renamed(&key, new, stamp));
        raster::forget_frame(id, cx);
        if let Some(mut a) = asset {
            if a.file_stamp == Some(stamp) && a.error.is_none() {
                if let Some(mut stale) = pic_mut(cx, id).assets.insert(new.to_owned(), a) {
                    stale.discard(cx, true);
                }
            } else {
                a.discard(cx, true);
            }
        }
        if reload {
            tools::load_details(id, new.into(), Some(stamp), cx);
        }
        if let Some((path, prefs)) = rescan {
            folder::rescan(id, path, prefs, cx);
        }
    }
}
