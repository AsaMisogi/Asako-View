//! 只取会话已经知道的事实。分桶不读文件、不解析网络地址，也不调用格式探测器。
//! 一个桶只在首次遇到成员时输出，成员内部和桶之间都保持原相对次序。
use super::*;
use config::{SavedRun, TabGroupOrigin as Origin};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Pdf,
    Images,
    Text,
    Office,
    Slides,
    Book,
    Extension,
}
impl Family {
    fn of(kind: DocumentKind, path: Option<&Path>) -> Self {
        use DocumentKind::*;
        let ext = path
            .and_then(Path::extension)
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match kind {
            Image | Comic => Self::Images,
            Epub if matches!(ext.as_str(), "cbz" | "cbr" | "cb7" | "cbc") => Self::Images,
            Presentation => Self::Slides,
            Pdf if matches!(
                ext.as_str(),
                "ppt" | "pptx" | "pps" | "ppsx" | "pptm" | "odp"
            ) =>
            {
                Self::Slides
            }
            Pdf => Self::Pdf,
            Epub => Self::Book,
            Word | Workbook => Self::Office,
            _ => Self::Text,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Pdf => tr("PDF 与文档"),
            Self::Images => tr("图片与漫画"),
            Self::Text => tr("文本与代码"),
            Self::Office => tr("Office 表格与文稿"),
            Self::Slides => tr("演示文稿"),
            Self::Book => tr("电子书"),
            Self::Extension => tr("扩展页面"),
        }
    }
}

struct Fact {
    id: TabId,
    family: Family,
    path: Option<PathBuf>,
    root: Option<PathBuf>,
}
fn lower(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}
fn label(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn specific(dir: &Path) -> bool {
    let name = label(dir).to_lowercase();
    !name.is_empty()
        && !matches!(
            name.as_str(),
            "users"
                | "home"
                | "desktop"
                | "downloads"
                | "download"
                | "documents"
                | "pictures"
                | "temp"
                | "tmp"
                | "桌面"
                | "下载"
                | "文档"
                | "图片"
                | "ダウンロード"
                | "デスクトップ"
                | "ドキュメント"
                | "下載"
                | "文件"
        )
        && !dir
            .parent()
            .is_some_and(|p| matches!(label(p).to_lowercase().as_str(), "users" | "home"))
}
fn project(dir: &Path) -> Option<&Path> {
    let root = if matches!(
        label(dir).to_lowercase().as_str(),
        "docs" | "notes" | "figures" | "figs" | "images" | "assets" | "src" | "笔记" | "插图"
    ) {
        dir.parent()?
    } else {
        dir
    };
    specific(root).then_some(root)
}
fn prefix(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || "-_.[]()【】#".contains(c))
}
fn template(s: &str) -> bool {
    let letters: String = s.chars().filter(|c| c.is_alphabetic()).collect();
    letters.is_empty()
        || [
            "img",
            "dsc",
            "screenshot",
            "扫描",
            "未命名",
            "untitled",
            "截屏",
            "截图",
            "scan",
            "image",
            "pxl",
            "photo",
        ]
        .iter()
        .any(|k| letters.to_lowercase().starts_with(k))
}
// 中文数字只在卷章标记旁生效，避免把书名中的“一”当作弱序号。
fn chapter_number(s: &str) -> Option<u32> {
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        return s.parse().ok();
    }
    let mut total = 0u32;
    let mut part = 0u32;
    for c in s.chars() {
        if let Some(scale) = match c {
            '十' => Some(10),
            '百' => Some(100),
            '千' => Some(1000),
            _ => None,
        } {
            total = total.checked_add(part.max(1).checked_mul(scale)?)?;
            part = 0;
        } else {
            let digit = match c {
                '〇' => 0,
                '两' | '兩' => 2,
                _ => "零一二三四五六七八九".chars().position(|v| v == c)? as u32,
            };
            part = part.checked_mul(10)?.checked_add(digit)?;
        }
    }
    total.checked_add(part)
}
fn series(stem: &str) -> Option<(&str, u32, bool)> {
    // 数字两侧分别检查标志与边界，避免把 March 2 误当成 Ch 2。
    let mut weak = None;
    let mut digits = stem.char_indices().peekable();
    while let Some((start, c)) = digits.next() {
        let chinese = |c: char| "零〇一二三四五六七八九十百千两兩".contains(c);
        if !c.is_ascii_digit() && !chinese(c) {
            continue;
        }
        while digits.peek().is_some_and(|(_, next)| {
            if c.is_ascii_digit() {
                next.is_ascii_digit()
            } else {
                chinese(*next)
            }
        }) {
            digits.next();
        }
        let end = digits.peek().map_or(stem.len(), |(i, _)| *i);
        let Some(number) = chapter_number(&stem[start..end]) else {
            continue;
        };
        let left = stem[..start].trim_end_matches([' ', '.', '_', '-', '#']);
        let right = stem[end..].trim_start();
        let mut title = left;
        let mut strong = false;
        for token in [
            "volume", "vol", "chapter", "ch", "卷", "册", "话", "章", "集", "冊", "話",
        ] {
            if let Some(rest) = left.get(..left.len().saturating_sub(token.len()))
                && left[rest.len()..].eq_ignore_ascii_case(token)
                && (!token.is_ascii() || !rest.ends_with(|c: char| c.is_ascii_alphanumeric()))
            {
                strong = true;
                title = rest;
                break;
            }
        }
        if right.starts_with(['卷', '册', '话', '章', '集', '冊', '話']) {
            strong = true;
            title = left.trim_end_matches('第');
        }
        let name = prefix(title);
        if name.is_empty() || template(name) {
            continue;
        }
        if strong {
            return Some((name, number, true));
        }
        if c.is_ascii_digit()
            && end == stem.len()
            && name.chars().count() >= 5
            && end - start <= 4
            && !name.ends_with(|c: char| c.is_ascii_digit())
        {
            weak = Some((name, number, false));
        }
    }
    weak
}

#[derive(Default)]
struct Bucket {
    title: String,
    items: Vec<(TabId, Family, u32)>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Series,
    Root,
    Project,
    Weak,
    Directory,
    Type,
}
impl Fact {
    fn key(&self, pass: Pass) -> Option<(String, String, u32)> {
        if pass == Pass::Type {
            return Some((
                format!("type:{:?}", self.family),
                self.family.label().into(),
                0,
            ));
        }
        let path = self.path.as_deref()?;
        let dir = path.parent()?;
        match pass {
            Pass::Series | Pass::Weak => {
                let (title, seq, strong) = series(path.file_stem()?.to_str()?)?;
                if strong != (pass == Pass::Series) {
                    return None;
                }
                Some((
                    format!("series:{}/{}", lower(dir), title.to_lowercase()),
                    title.into(),
                    seq,
                ))
            }
            Pass::Root | Pass::Project | Pass::Directory => {
                let root = match pass {
                    Pass::Root => self.root.as_deref()?,
                    Pass::Project => project(dir)?,
                    _ => dir,
                };
                if !specific(root) {
                    return None;
                }
                Some((format!("dir:{}", lower(root)), label(root), 0))
            }
            Pass::Type => None,
        }
    }
}
fn plan(facts: &[Fact], smart: bool) -> HashMap<TabId, Arc<(String, String)>> {
    let mut assigned = HashMap::new();
    for pass in [
        Pass::Series,
        Pass::Root,
        Pass::Project,
        Pass::Weak,
        Pass::Directory,
        Pass::Type,
    ] {
        if !smart && pass != Pass::Type {
            continue;
        }
        let mut bins: BTreeMap<String, Bucket> = BTreeMap::new();
        for f in facts {
            if !assigned.contains_key(&f.id)
                && let Some((key, title, seq)) = f.key(pass)
            {
                let b = bins.entry(key).or_default();
                b.title = title;
                b.items.push((f.id, f.family, seq));
            }
        }
        for (key, b) in bins {
            if b.items.len() < 2 {
                continue;
            }
            if pass == Pass::Project && b.items.iter().all(|x| x.1 == b.items[0].1) {
                continue;
            }
            if matches!(pass, Pass::Series | Pass::Weak) {
                let mut nums: Vec<_> = b.items.iter().map(|x| x.2).collect();
                nums.sort_unstable();
                nums.dedup();
                if nums.len() < 2
                    || (pass == Pass::Weak
                        && (nums.len() < 3 || nums.windows(2).any(|w| w[1] - w[0] != 1)))
                {
                    continue;
                }
            }
            let identity = Arc::new((key, b.title));
            for (id, ..) in b.items {
                assigned.insert(id, identity.clone());
            }
        }
    }
    assigned
}
impl Navigation {
    fn organize(&mut self, facts: &[Fact], smart: bool, include_manual: bool) -> usize {
        let assignments = plan(facts, smart);
        if assignments.is_empty() {
            return 0;
        }
        let origin = if smart {
            Origin::Smart
        } else {
            Origin::FileType
        };
        let prior: HashMap<_, _> = self
            .groups
            .live
            .groups
            .values()
            .filter(|g| g.origin == origin)
            .filter_map(|g| Some((g.semantic_key.clone()?, g.id)))
            .collect();
        let old = self.groups.live.clone();
        let mut by_key: HashMap<String, (GroupId, Vec<TabId>)> = HashMap::new();
        self.groups
            .live
            .of
            .retain(|_, g| !include_manual && old.groups[g].origin == Origin::Manual);
        for &id in &self.tabs {
            let Some(pair) = assignments.get(&id) else {
                continue;
            };
            let (key, title) = pair.as_ref();
            let color = COLORS[by_key.len() % 8];
            let (group, ids) = by_key.entry(key.clone()).or_insert_with(|| {
                let g = prior.get(key).copied().unwrap_or_else(|| {
                    self.groups.create(SavedRun {
                        title: title.clone(),
                        color,
                        origin,
                        semantic_key: Some(key.clone()),
                        ..Default::default()
                    })
                });
                (g, vec![])
            });
            self.groups.live.of.insert(id, *group);
            ids.push(id);
        }
        let mut order = Vec::with_capacity(self.tabs.len());
        for &id in &self.tabs {
            if let Some(pair) = assignments.get(&id) {
                order.append(&mut by_key.get_mut(&pair.0).unwrap().1);
            } else {
                order.push(id);
            }
        }
        // 重复点击同一命令不覆盖第一次整理前的还原点。
        if order != self.tabs || old.of != self.groups.live.of {
            self.groups.undo = Some(Arc::new((std::mem::replace(&mut self.tabs, order), old)));
            self.changed();
        }
        by_key.len()
    }
}
impl WorkspaceWindow {
    pub(crate) fn organize_tabs(
        &mut self,
        smart: bool,
        include_manual: bool,
        cx: &mut Context<Self>,
    ) {
        let a = app(cx);
        let roots: HashSet<_> = a
            .routing
            .scope(self.entity_id)
            .and_then(|name| a.config.workspaces.iter().find(|g| g.name == name))
            .into_iter()
            .flat_map(|g| &g.paths)
            .map(|p| lower(p))
            .collect();
        let facts: Vec<_> =
            self.nav
                .tabs
                .iter()
                .filter_map(|&id| {
                    if !include_manual
                        && self.nav.groups.of(id).is_some_and(|g| {
                            self.nav.groups.live.groups[&g].origin == Origin::Manual
                        })
                    {
                        return None;
                    }
                    let item = tab(cx, id);
                    let path = item.path();
                    let family = match &item.content {
                        TabContent::Home => return None,
                        TabContent::Picture(p) if p.editor.detached => return None,
                        TabContent::Picture(_) => Family::Images,
                        TabContent::Extension(_) => Family::Extension,
                        TabContent::Pdf(s) if s.deck.is_some() => Family::Slides,
                        TabContent::Pdf(s) => Family::of(s.meta.kind, path.as_deref()),
                        TabContent::Text(s) => Family::of(s.file.borrow().kind, path.as_deref()),
                    };
                    let explicit = item
                        .tree
                        .as_ref()
                        .filter(|t| t.anchor.is_some())
                        .map(|t| lower(&t.root));
                    let root = path
                        .as_ref()
                        .and_then(|p| {
                            p.ancestors().skip(1).find(|d| {
                                specific(d)
                                    && (roots.contains(&lower(d))
                                        || explicit.as_ref() == Some(&lower(d)))
                            })
                        })
                        .map(Path::to_owned);
                    Some(Fact {
                        id,
                        family,
                        path,
                        root,
                    })
                })
                .collect();
        let count = self.nav.organize(&facts, smart, include_manual);
        self.reveal = true;
        self.tab_notice(count, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn files(paths: &[&str]) -> Vec<Fact> {
        paths
            .iter()
            .enumerate()
            .map(|(id, p)| {
                let path = Path::new(p);
                Fact {
                    id,
                    family: Family::of(DocumentKind::from_path(path).unwrap(), Some(path)),
                    path: Some(path.into()),
                    root: None,
                }
            })
            .collect()
    }
    #[test]
    fn real_content_over_backend() {
        for ext in ["cbz", "cbr", "cb7", "cbc"] {
            assert_eq!(
                Family::of(DocumentKind::Epub, Some(Path::new(&format!("a.{ext}")))),
                Family::Images
            );
        }
        assert_eq!(
            Family::of(DocumentKind::Pdf, Some(Path::new("a.PPT"))),
            Family::Slides
        );
        assert_eq!(Family::of(DocumentKind::Presentation, None), Family::Slides);
        assert_eq!(Family::of(DocumentKind::Word, None), Family::Office);
        assert_eq!(Family::of(DocumentKind::Workbook, None), Family::Office);
        assert_eq!(Family::of(DocumentKind::Epub, None), Family::Book);
    }
    #[test]
    fn project_series_and_generic_folders() {
        let f = files(&[
            "X/paper.pdf",
            "X/notes/topic.md",
            "X/figures/fig1.png",
            "A/剑风 Vol.01.cbz",
            "A/剑风 Vol.02.cbz",
            "B/剑风 Vol.01.cbz",
            "B/剑风 Vol.02.cbz",
            "Downloads/IMG_0001.jpg",
            "Downloads/IMG_0002.jpg",
            "Downloads/IMG_0003.jpg",
            "Downloads/random.md",
        ]);
        let buckets = plan(&f, true);
        assert_eq!(buckets[&0], buckets[&1]);
        assert_eq!(buckets[&1], buckets[&2]);
        assert_eq!(buckets[&3], buckets[&4]);
        assert_ne!(buckets[&3], buckets[&5]);
        assert_eq!(buckets[&7].0, "type:Images");
        assert!(!buckets.contains_key(&10));
        assert_eq!(series("合订本 第十二章"), Some(("合订本", 12, true)));
        assert_eq!(series("长夜 第一百零二卷"), Some(("长夜", 102, true)));
        for text in [
            "练习册 第12章",
            "星 第3卷",
            "Series Ch. 02",
            "Series Volume 2",
            "Series chapter 14",
            "漫画册3",
        ] {
            assert!(series(text).unwrap().2);
        }
        for text in [
            "March 2",
            "IMG_1024",
            "DSC001",
            "Screenshot 2024-01-02",
            "未命名1",
            "2024-10-11",
        ] {
            assert!(!series(text).is_some_and(|s| s.2));
        }
    }
    #[test]
    fn undo_intersects_survivors_and_preserves_new_tail() {
        let mut nav = Navigation::new(None);
        for i in 0..6 {
            nav.append_tab(i);
        }
        nav.active = Some(2);
        let g = nav.new_group(0);
        nav.assign(1, Some(g));
        let f = files(&["0.pdf", "1.md", "2.pdf", "3.md", "4.pdf", "5.md"]);
        assert_eq!(nav.organize(&f[2..], false, false), 2);
        assert_eq!(nav.members(g), [0, 1]);
        assert_eq!(nav.tabs, [0, 1, 2, 4, 3, 5]);
        let rev = nav.groups.revision;
        nav.organize(&f[2..], false, false);
        assert_eq!(nav.groups.revision, rev);
        nav.dissolve(None);
        assert_eq!(nav.tabs, [0, 1, 2, 4, 3, 5]);
        nav.remove_tab(1);
        nav.remove_tab(3);
        nav.append_tab(9);
        nav.append_tab(7);
        nav.undo_groups();
        assert_eq!(nav.tabs, [0, 2, 4, 5, 9, 7]);
        assert_eq!(nav.members(g), [0]);
        assert_eq!(nav.active, Some(2));
    }
}
