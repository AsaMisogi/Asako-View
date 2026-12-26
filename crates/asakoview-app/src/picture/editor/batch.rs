//! 批量编辑只共享操作栈。输入顺序、预览焦点、输出计划和逐项结果均归属于标签，
//! 不改变看图会话的文件夹、下标或临时旋转。文件系统检查全部在后台进行。
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameField {
    Base,
    Prefix,
    Suffix,
    Start,
    Folder,
}

#[derive(Clone)]
pub(super) struct Options {
    pub folder: Option<PathBuf>,
    pub overwrite: bool,
    pub base: String,
    pub prefix: String,
    pub suffix: String,
    pub sequence: bool,
    pub start: u32,
    pub digits: usize,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            folder: None,
            overwrite: false,
            base: String::new(),
            prefix: String::new(),
            suffix: tr("-副本").into(),
            sequence: false,
            start: 1,
            digits: 3,
        }
    }
}

impl Options {
    pub fn text(&self, field: NameField) -> String {
        match field {
            NameField::Base => self.base.clone(),
            NameField::Prefix => self.prefix.clone(),
            NameField::Suffix => self.suffix.clone(),
            NameField::Start => self.start.to_string(),
            NameField::Folder => self
                .folder
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        }
    }
    pub fn set(&mut self, field: NameField, value: &str) -> Result<()> {
        if field == NameField::Folder {
            // 资源管理器「复制文件地址」常附一对双引号；不展开命令、变量或相对路径。
            let value = value.trim();
            let path = PathBuf::from(
                value
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(value),
            );
            ensure!(path.is_absolute(), tr("请输入完整的文件夹路径"));
            self.folder = Some(path);
            self.overwrite = false;
            return Ok(());
        }
        ensure!(
            !value
                .chars()
                .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)),
            tr("文件名不能包含路径或特殊符号")
        );
        match field {
            NameField::Folder => unreachable!(),
            NameField::Base => self.base = value.to_owned(),
            NameField::Prefix => self.prefix = value.to_owned(),
            NameField::Suffix => self.suffix = value.to_owned(),
            NameField::Start => {
                self.start = value
                    .parse()
                    .ok()
                    .filter(|n| *n <= 999_999_999)
                    .context(tr("请输入 0 到 999999999 之间的整数"))?
            }
        }
        Ok(())
    }

    pub(super) fn stem(&self, path: &Path, index: usize) -> Result<String> {
        let base = if self.sequence {
            format!(
                "{:0width$}",
                u64::from(self.start) + index as u64,
                width = self.digits
            )
        } else if !self.base.is_empty() {
            self.base.clone()
        } else {
            path.file_stem()
                .and_then(|s| s.to_str())
                .context(tr("文件名无效"))?
                .to_owned()
        };
        let stem = format!("{}{base}{}", self.prefix, self.suffix);
        // Windows 设备名即使拼上扩展名仍是保留名（例如 CON.backup.png）。
        let key = stem
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            key.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || key
            .strip_prefix("COM")
            .or_else(|| key.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
        ensure!(
            !device && !stem.trim_matches([' ', '.']).is_empty(),
            tr("文件名无效")
        );
        Ok(stem)
    }

    fn destination(
        &self,
        source: &Path,
        index: usize,
        format: Format,
        names: &mut HashMap<PathBuf, usize>,
    ) -> Result<PathBuf> {
        let dir = self
            .folder
            .as_deref()
            .or_else(|| source.parent())
            .context(tr("文件夹无效"))?;
        let stem = self.stem(source, index)?;
        let ext = format.extension();
        let base = dir.join(format!("{stem}.{ext}"));
        let key = file_key(&base);
        let mut n = names.get(&key).copied().unwrap_or(1);
        loop {
            let name = if n == 1 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem} ({n}).{ext}")
            };
            ensure!(name.encode_utf16().count() <= 255, tr("文件名过长"));
            let out = dir.join(name);
            let candidate = file_key(&out);
            // 同批不同目录下的同名文件也要分配不同的目标。按主名记住下一个编号，
            // 避免大量重名时每次都从 2 开始探测。发布时仍由 noclobber 做最终裁决。
            if !names.contains_key(&candidate) {
                match std::fs::symlink_metadata(&out) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        names.insert(candidate, 2);
                        names.insert(key, n + 1);
                        return Ok(out);
                    }
                    Err(err) => return Err(err.into()),
                    Ok(_) => {}
                }
            }
            n += 1;
        }
    }
}

#[derive(Clone)]
pub(super) struct Target {
    pub path: PathBuf,
    pub stamp: SourceStamp,
    pub format: Format,
}

pub(super) struct Item {
    pub path: PathBuf,
    pub checked: bool,
    pub stamp: Option<SourceStamp>,
    pub target: Result<Target, String>,
    pub result: Option<Result<(), String>>,
}

impl Item {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            checked: true,
            stamp: None,
            target: Err(String::new()),
            result: None,
        }
    }
    pub fn error(&self) -> Option<&str> {
        self.result
            .as_ref()
            .and_then(|r| r.as_ref().err())
            .or_else(|| self.target.as_ref().err())
            .map(String::as_str)
    }
    pub fn saved(&self) -> bool {
        matches!(self.result, Some(Ok(())))
    }
}

pub(super) struct Batch {
    pub items: Vec<Item>,
    // 从单张套用时，样板可能不在待处理列表中；不能偷偷导出它。
    pub focus: Option<usize>,
    // Shift 继承锚点的勾选状态，因此也可以成段取消，不跟预览焦点相互覆盖。
    pub anchor: Option<(usize, bool)>,
    pub count: usize,
    pub folder_error: bool,
    pub options: Options,
    pub output_page: bool,
    pub list: gpui::UniformListScrollHandle,
    pub plan: Option<gpui::Task<()>>,
    pub ready: usize,
    pub has_jpeg: bool,
    pub has_webp: bool,
    pub finished: bool,
    pub written: usize,
    // 上一次已启动的批次尚未完成。重算文件名不能抹掉关窗提示。
    pub incomplete: bool,
    pub thumbs: HashMap<PathBuf, Option<Image>>,
    pub range: std::ops::Range<usize>,
    pub loading: Option<gpui::Task<()>>,
}
impl Batch {
    pub fn new(paths: Vec<PathBuf>, sample: &Path) -> Box<Self> {
        let mut seen = HashSet::new();
        let items: Vec<_> = paths
            .into_iter()
            .filter(|p| seen.insert(file_key(p)))
            .map(Item::new)
            .collect();
        let key = file_key(sample);
        let focus = items.iter().position(|i| file_key(&i.path) == key);
        Box::new(Self {
            count: items.len(),
            anchor: None,
            folder_error: false,
            items,
            focus,
            options: Options::default(),
            output_page: true,
            list: gpui::UniformListScrollHandle::new(),
            plan: None,
            ready: 0,
            has_jpeg: false,
            has_webp: false,
            finished: false,
            written: 0,
            incomplete: false,
            thumbs: HashMap::new(),
            range: 0..0,
            loading: None,
        })
    }
    pub fn check(&mut self, index: usize, shift: bool) {
        let value = !self.items[index].checked;
        let (anchor, checked) = if shift {
            self.anchor.unwrap_or((self.focus.unwrap_or(index), true))
        } else {
            (index, value)
        };
        for item in &mut self.items[anchor.min(index)..=anchor.max(index)] {
            item.checked = checked;
        }
        self.anchor = Some((anchor, checked));
    }

    /// 删除后先按路径找回原来的预览；它也被移除时才换相邻行。只修改队列，不碰原件。
    pub fn remove(&mut self, index: Option<usize>) -> bool {
        let focused = self.current().map(|i| i.path.clone());
        let mut row = 0;
        self.items.retain(|item| {
            let remove = index.map_or(item.checked, |i| i == row);
            row += 1;
            !remove
        });
        self.anchor = None;
        let Some(path) = focused else { return false };
        let position = self.items.iter().position(|i| i.path == path);
        if position.is_some() {
            self.focus = position;
            false
        } else {
            self.focus = self
                .focus
                .filter(|_| !self.items.is_empty())
                .map(|i| i.min(self.items.len() - 1));
            true
        }
    }
    pub fn current(&self) -> Option<&Item> {
        self.items.get(self.focus?)
    }
    pub fn pending_rows(&self) -> impl Iterator<Item = (usize, &Item)> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.checked && !i.saved())
    }

    pub fn record(&mut self, row: usize, status: Result<(), String>) {
        let item = &mut self.items[row];
        debug_assert!(item.checked && !item.saved());
        self.written += usize::from(status.is_ok());
        item.result = Some(status);
    }

    pub fn locked(&self) -> bool {
        self.options.overwrite && self.written != 0
    }
    pub fn dispose(&mut self, cx: &mut App) {
        for image in self.thumbs.drain().filter_map(|(_, i)| i) {
            cx.drop_image(image, None);
        }
    }
}

pub(super) struct Plan {
    folder_error: bool,
    rows: Vec<(usize, Option<SourceStamp>, Result<Target, String>)>,
}

impl Batch {
    /// 首次规划时检查所有勾选项。重试只重查当初未能生成目标的行，保留
    /// 原序号、版本戳和已经展示的目标路径，不因前面几行成功而从 1 重新编号。
    pub fn check_targets(&self, format: Format) -> impl Future<Output = Plan> + Send + use<> {
        let options = self.options.clone();
        let mut names = HashMap::new();
        let input: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.checked)
            .enumerate()
            .filter_map(|(index, (row, i))| {
                if let Ok(t) = &i.target {
                    names.insert(file_key(&t.path), 2);
                    return None;
                }
                (!i.saved()).then(|| (index, row, i.path.clone(), i.stamp))
            })
            .collect();
        async move {
            let folder_error =
                !options.overwrite && options.folder.as_ref().is_some_and(|p| !p.is_dir());
            let rows = input
                .into_iter()
                .map(|(index, row, path, old)| {
                    let mut stamp = old;
                    let target = (|| -> Result<Target> {
                        ensure!(!folder_error, tr("文件夹不存在或不可访问"));
                        let current = SourceStamp::read(&path)?;
                        ensure!(
                            old.is_none_or(|v| v == current),
                            tr("图片已被其他程序更改，请重新打开")
                        );
                        stamp = Some(current);
                        let (out, format) = if options.overwrite {
                            (path.clone(), engine::overwrite_format(&path, current)?)
                        } else {
                            (
                                options.destination(&path, index, format, &mut names)?,
                                format,
                            )
                        };
                        Ok(Target {
                            path: out,
                            stamp: current,
                            format,
                        })
                    })();
                    (row, stamp, target.map_err(|err| diagnostics::reason(&err)))
                })
                .collect::<Vec<_>>();
            Plan { folder_error, rows }
        }
    }

    pub fn apply_plan(&mut self, plan: Plan) {
        self.folder_error = plan.folder_error;
        for (row, stamp, target) in plan.rows {
            let i = &mut self.items[row];
            i.stamp = i.stamp.or(stamp);
            i.target = target.and_then(|t| {
                if i.stamp == Some(t.stamp) {
                    Ok(t)
                } else {
                    Err(tr("图片已被其他程序更改，请重新打开").into())
                }
            });
            if let Ok(target) = &i.target {
                self.ready += 1;
                self.has_jpeg |= target.format == Format::Jpeg;
                self.has_webp |= target.format == Format::WebP;
            }
        }
    }
}

pub(super) fn replan(id: TabId, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(b) = e.batch.as_mut() else { return };
    if b.locked() || e.progress.is_some() || e.confirming {
        return;
    }
    b.plan = None;
    b.finished = false;
    b.ready = 0;
    b.has_jpeg = false;
    b.has_webp = false;
    b.folder_error = false;
    b.written = 0;
    for item in &mut b.items {
        item.result = None;
        item.target = Err(String::new());
    }
    b.count = b.items.iter().filter(|i| i.checked).count();
    if b.count == 0 {
        b.incomplete = false;
        return;
    }
    // Task 归 Batch 所有。替换计划或关闭标签时旧回调随之撤销，不会把旧名字写回。
    let check = b.check_targets(e.format);
    let task = cx.spawn(async move |cx| {
        let plan = cx.background_spawn(check).await;
        cx.update(|cx| {
            let owner = tab(cx, id).owner;
            let b = pic_mut(cx, id).editor.batch.as_mut().unwrap();
            b.apply_plan(plan);
            b.plan = None;
            cx.notify(owner);
        });
    });
    pic_mut(cx, id).editor.batch.as_mut().unwrap().plan = Some(task);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_stem_preserves_sources_and_resolves_duplicates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut opts = Options::default();
        opts.set(NameField::Base, "夏日")?;
        opts.set(NameField::Prefix, "集_")?;
        opts.set(NameField::Suffix, "")?;
        let mut names = HashMap::new();
        for (i, out) in ["集_夏日.png", "集_夏日 (2).png"].iter().enumerate() {
            assert_eq!(
                opts.destination(
                    &dir.path().join(format!("{i}.jpg")),
                    i,
                    Format::Png,
                    &mut names
                )?,
                dir.path().join(out)
            );
        }
        assert!(opts.set(NameField::Base, "../a").is_err());
        opts.set(NameField::Base, "")?;
        assert_eq!(opts.stem(Path::new("01.jpg"), 0)?, "集_01");
        Ok(())
    }
    #[test]
    fn paths_match_preview_and_do_not_collide() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut options = Options::default();
        let mut names = HashMap::new();
        let source = dir.path().join("夏天.jpeg");
        std::fs::write(dir.path().join("夏天-副本.png"), b"kept")?;
        assert_eq!(
            options.destination(&source, 0, Format::Png, &mut names)?,
            dir.path().join("夏天-副本 (2).png")
        );
        options.folder = Some(dir.path().into());
        assert_eq!(
            options.destination(Path::new("a/夏天.png"), 1, Format::Png, &mut names)?,
            dir.path().join("夏天-副本 (3).png")
        );
        options.set(NameField::Prefix, "旅行_")?;
        options.set(NameField::Suffix, "-成片")?;
        options.set(NameField::Start, "8")?;
        options.sequence = true;
        assert_eq!(
            options.destination(&source, 1, Format::Jpeg, &mut names)?,
            dir.path().join("旅行_009-成片.jpg")
        );
        assert!(options.set(NameField::Prefix, "../目录").is_err());
        assert!(options.set(NameField::Start, "-3").is_err());
        assert!(
            Options {
                suffix: String::new(),
                ..Default::default()
            }
            .stem(Path::new("con.png"), 0)
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn range_selection_in_both_directions_and_removal_preserve_focus() {
        let mut b = Batch::new(
            (0..6).map(|n| PathBuf::from(format!("{n}.png"))).collect(),
            Path::new("4.png"),
        );
        b.check(3, false);
        b.check(1, true);
        assert_eq!(
            b.items.iter().map(|i| i.checked).collect::<Vec<_>>(),
            [true, false, false, false, true, true]
        );
        b.check(1, false);
        b.check(2, true);
        assert!(!b.remove(Some(0)));
        assert_eq!(b.focus, Some(3));
        assert!(b.remove(None));
        assert_eq!(b.current().unwrap().path, PathBuf::from("3.png"));
        assert!(b.remove(Some(0)));
        assert!(b.focus.is_none() && b.items.is_empty() && b.anchor.is_none());
    }
    #[test]
    fn pasted_folder_handles_explorer_quotes_without_silent_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut opts = Options::default();
        opts.set(
            NameField::Folder,
            &format!("  \"{}\"  ", dir.path().display()),
        )?;
        assert_eq!(opts.folder.as_deref(), Some(dir.path()));
        assert!(opts.set(NameField::Folder, "relative").is_err());
        Ok(())
    }
    #[test]
    fn sample_is_not_added_to_the_queue() {
        let b = Batch::new(
            vec!["a.png".into(), "a.png".into(), "b.png".into()],
            Path::new("示例.jpg"),
        );
        assert!(b.focus.is_none());
        assert_eq!(b.items.len(), 2);
    }
}
