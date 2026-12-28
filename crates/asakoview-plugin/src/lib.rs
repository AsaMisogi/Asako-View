//! 发现阶段只读取清单和小型主题；脚本、页面及重型引擎在第一次使用时才加载。
mod assets;
mod gallery;
pub use assets::PrivateAsset;
mod host;
pub mod manifest;
mod runtime;
use anyhow::{Context as _, Result, ensure};
pub use gallery::{
    DynamicGallerySpec, GalleryClient, GalleryCode, GalleryError, GalleryEvent, GalleryEventKind,
    GalleryFailure, GalleryIdentity, GalleryPage, GalleryPrefetch, GalleryReason, GallerySource,
    LocalGalleryPage, OnlineGallery, RemoteImage, ResolvedGalleryPage, retry_after_secs,
};
pub use host::https::{ProxyEndpoint, ProxyPlan};
pub use host::session::{
    LoginCommitOutcome, LoginCookie, LoginLease, LoginSameSite, LoginWake, SessionCheckpoint,
    SessionEpoch,
};
pub use host::{ByteChunk, FileRevision, read_bytes, read_chunk};
use manifest::Plugin;
pub use manifest::{
    Anchor, Command, Contribution, ContributionContext, ContributionTarget, Dock, GalleryProvider,
    Hook, Hooks, Location, Placement, Snapshot, TabStyle, View, is_bar_eligible, resolve_bar_entry,
};
pub use runtime::{Action, Context, LogEntry, LogLevel, Script, WebLoginSpec};
/// 已写入字节数和已知总量。网络线程只报告数值，不跨线程调用 UI。
pub type DownloadProgress = std::sync::Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

pub struct Theme {
    pub id: String,
    pub name: String,
    pub colors: [u32; 9],
}
impl Theme {
    fn parse(source: &str) -> Result<Self> {
        let table = source.parse::<toml::Table>()?;
        let string = |key: &str| {
            table
                .get(key)
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .with_context(|| format!("缺少主题字段 {key}"))
        };
        let mut colors = [0; 9];
        for (i, key) in [
            "canvas", "chrome", "surface", "elevated", "line", "ink", "muted", "accent", "soft",
        ]
        .iter()
        .enumerate()
        {
            let value = string(key)?;
            let hex = value.strip_prefix('#').unwrap_or(value);
            ensure!(
                hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                "{key} 应为 #RRGGBB"
            );
            colors[i] = u32::from_str_radix(hex, 16)?;
        }
        Ok(Self {
            id: string("id")?.into(),
            name: string("name")?.into(),
            colors,
        })
    }
}

/// 贡献彼此独立；同一个插件可以同时提供主题、脚本和多个视图。
pub struct Installed {
    pub plugin: Plugin,
    theme: Option<Theme>,
    script: Option<ScriptOwner>,
}

/// 目录拥有激活权，工作线程只借用 Script。重扫、覆盖升级和卸载会直接丢弃旧目录项，
/// 即使后台或登录窗仍持克隆，也要在这里撤销，而不是等最后一个引用释放。
struct ScriptOwner(Script);
impl Drop for ScriptOwner {
    fn drop(&mut self) {
        self.0.revoke_sessions();
    }
}
impl Installed {
    /// 已通过校验的暂存目录以改名方式发布。只重定向尚未运行的入口，
    /// 无需重新扫描、关闭其它插件的视图或丢弃它们的编译缓存。
    pub fn relocate_pending(&mut self, directory: PathBuf) {
        assert!(self.plugin.pending && !self.plugin.enabled);
        if let Some(script) = &mut self.script {
            script.0.relocate_pending(directory.clone());
        }
        self.plugin.directory = directory;
    }
    pub fn unload(&mut self) {
        if let Some(script) = &mut self.script {
            script.0.unload();
        }
    }
    pub fn theme(&self) -> Option<&Theme> {
        self.theme.as_ref()
    }
    pub fn script(&self) -> Option<&Script> {
        self.script.as_ref().map(|s| &s.0)
    }
}
pub struct Fault {
    pub path: PathBuf,
    pub message: String,
}
#[derive(Default)]
pub struct Catalog {
    pub installed: Vec<Installed>,
    pub errors: Vec<Fault>,
}
/// 清单的入口仅允许本包内的相对路径，拒绝绝对路径和经链接逃出目录的文件。
fn asset(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(
        path.components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "入口必须在插件目录内"
    );
    let file = root
        .join(path)
        .canonicalize()
        .with_context(|| format!("无法打开 {}", path.display()))?;
    ensure!(
        file.starts_with(root.canonicalize()?) && file.is_file(),
        "入口不是插件内的文件"
    );
    Ok(file)
}
/// 市场检查和本地发现共用结构校验，避免一个能被识别的包因字段错误无法安装。
pub fn validate(m: &manifest::Manifest) -> Result<()> {
    ensure!(
        !m.id.trim().is_empty() && !m.name.trim().is_empty(),
        "缺少名称或 ID"
    );
    ensure!(matches!(m.api, 1 | 2), "不支持的插件 API 版本 {}", m.api);
    ensure!(m.api == 2 || m.views.is_empty(), "视图需声明 api = 2");
    ensure!(
        m.api == 2 || (m.gallery_provider.is_none() && m.contributions.is_empty()),
        "动态图集与插槽需声明 api = 2"
    );
    if let Some(provider) = &m.gallery_provider {
        let entry = &provider.resolve;
        ensure!(
            !entry.trim().is_empty() && !entry.chars().any(|c| c.is_control() || c.is_whitespace()),
            "无效的动态图集入口"
        );
        ensure!(
            !m.commands.iter().any(|c| &c.entry == entry)
                && !m.hooks.entries().any(|h| h == entry)
                && !m.views.iter().any(|v| v.handler.as_ref() == Some(entry)),
            "图集解析入口不能兼作普通动作入口"
        );
    }
    for contribution in &m.contributions {
        contribution.validate(m)?;
    }
    if m.api == 2 {
        ensure!(
            valid_id(&m.id) && !m.version.trim().is_empty(),
            "无效的扩展 ID 或版本"
        );
        ensure!(
            m.capabilities.iter().all(|s| s == "reader"),
            "未知的页面权限"
        );
    }
    let mut ids = HashSet::new();
    let mut suffixes = HashSet::new();
    for v in &m.views {
        ensure!(
            valid_id(&v.id)
                && ids.insert(&v.id)
                && !v.title.trim().is_empty()
                && v.width.is_none_or(|width| (180..=960).contains(&width))
                && (v.location == Location::Sidebar || (v.dock.is_none() && v.width.is_none()))
                && v.page
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("html"))
                && (v.location == Location::Tab || v.extensions.is_empty()),
            "无效或重复的视图 {}",
            v.id
        );
        for ext in &v.extensions {
            ensure!(
                valid_extension(ext) && suffixes.insert(ext.to_ascii_lowercase()),
                "无效或重复的后缀 {ext}"
            );
        }
        if let Some(icon) = &v.icon {
            ensure!(manifest::valid_tab_icon(icon), "视图 {} 的图标无效", v.id);
        }
        if let Some(style) = &v.tab_style {
            for (key, value) in [
                ("accent", &style.accent),
                ("tint", &style.tint),
                ("dot", &style.dot),
            ] {
                if let Some(value) = value {
                    ensure!(
                        manifest::tab_color(value).is_some(),
                        "tab_style.{key} 应为 #RRGGBB"
                    );
                }
            }
        }
    }
    ensure!(
        m.theme.is_some() || !m.views.is_empty() || m.scripted(),
        "未声明任何扩展内容"
    );
    if m.scripted() {
        ids.clear();
        for cmd in &m.commands {
            ensure!(
                !cmd.id.is_empty()
                    && ids.insert(&cmd.id)
                    && !cmd.title.trim().is_empty()
                    && !cmd.entry.trim().is_empty()
                    && (!cmd.placement.is_empty() || m.contributions.iter().any(|c|
                        matches!(&c.target, ContributionTarget::Command(id) if id == &cmd.id))),
                "无效或重复的命令 {}",
                cmd.id
            );
        }
    }
    if let Some(icon) = &m.icon {
        ensure!(
            manifest::valid_icon_path(icon),
            "icon 需要 24×24 SVG 路径数据"
        );
    }
    if let Some(target) = &m.launcher {
        ensure!(
            m.views
                .iter()
                .any(|v| Some(v.id.as_str()) == target.strip_prefix("view:"))
                || m.commands
                    .iter()
                    .any(|c| Some(c.id.as_str()) == target.strip_prefix("command:"))
                || (target == "theme" && m.theme.is_some()),
            "扩展栏入口不存在: {target}"
        );
    }
    Ok(())
}

fn load(plugin: Plugin) -> Result<Installed> {
    let m = &plugin.manifest;
    validate(m)?;
    for v in &m.views {
        asset(&plugin.directory, &v.page)?;
    }
    let theme = m
        .theme
        .as_ref()
        .map(|path| Theme::parse(&manifest::read_metadata(&asset(&plugin.directory, path)?)?))
        .transpose()?;
    let script = if m.scripted() {
        let entry = m.entry.as_deref().unwrap_or(Path::new("main.rhai"));
        asset(&plugin.directory, entry)?;
        let entries = m
            .commands
            .iter()
            .map(|c| c.entry.clone())
            .chain(m.hooks.entries().map(str::to_owned))
            .chain(m.views.iter().filter_map(|v| v.handler.clone()))
            .chain(m.gallery_provider.iter().map(|g| g.resolve.clone()))
            .collect();
        Some(Script::lazy(
            Some(m.id.clone()),
            plugin.directory.clone(),
            entry.to_owned(),
            entries,
            m.views
                .iter()
                .filter_map(|v| Some((v.id.clone(), v.handler.clone()?)))
                .collect(),
            m.gallery_provider.as_ref().map(|g| g.resolve.clone()),
        ))
    } else {
        None
    };
    Ok(Installed {
        plugin,
        theme,
        script: script.map(ScriptOwner),
    })
}

fn valid_extension(ext: &str) -> bool {
    (1..=32).contains(&ext.len())
        && ext
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_+".contains(&b))
}

fn valid_id(id: &str) -> bool {
    id.len() <= 96
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl Catalog {
    /// 安装前与完整扫描使用相同的去重规则。未启用的主题也占用 ID，否则启用顺序会改变颜色。
    pub fn check_conflict(&self, item: &Installed) -> Result<()> {
        self.check_conflict_except(item, None)
    }

    /// 原位更新只豁免要替换的那一项。不能先从目录中拿走旧插件再检查，
    /// 否则校验失败、文件被占用等情况都会意外改变正在运行的目录。
    pub fn check_conflict_except(&self, item: &Installed, replacing: Option<usize>) -> Result<()> {
        let mut others = self
            .installed
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| (Some(i) != replacing).then_some(entry));
        ensure!(
            !others
                .clone()
                .any(|other| other.plugin.manifest.id == item.plugin.manifest.id),
            "重复的插件 ID"
        );
        if let Some(t) = item.theme() {
            ensure!(
                !["paper", "sepia", "obsidian", "midnight"].contains(&t.id.as_str())
                    && !others.any(|other| other.theme().is_some_and(|x| x.id == t.id)),
                "重复的主题 ID"
            );
        }
        Ok(())
    }

    pub fn discover(roots: &[PathBuf], disabled: &[String]) -> Self {
        let mut catalog = Self::default();
        let mut dirs = HashSet::new();
        for root in roots {
            if !dirs.insert(root.canonicalize().unwrap_or_else(|_| root.clone())) {
                continue;
            }
            let entries = match manifest::scan(root, disabled) {
                Ok(v) => v,
                Err(e) => {
                    catalog.errors.push(Fault {
                        path: root.clone(),
                        message: e.to_string(),
                    });
                    continue;
                }
            };
            for entry in entries {
                let path = entry
                    .as_ref()
                    .map(|p| p.directory.clone())
                    .unwrap_or_else(|_| root.clone());
                let item = entry
                    .and_then(|plugin| runtime::isolate(|| load(plugin)))
                    .and_then(|item| {
                        catalog.check_conflict(&item)?;
                        Ok(item)
                    });
                match item {
                    Ok(good) => catalog.installed.push(good),
                    Err(e) => catalog.errors.push(Fault {
                        path,
                        message: format!("{e:#}"),
                    }),
                }
            }
        }
        catalog
    }
    /// 激活状态由宿主授权流程决定，清单不能靠 show_in_bar 自行启用。
    pub fn bar_entries(&self) -> impl Iterator<Item = (usize, ContributionTarget)> {
        self.installed
            .iter()
            .enumerate()
            .filter(|(_, p)| p.plugin.enabled && !p.plugin.pending)
            .filter_map(|(i, p)| Some((i, resolve_bar_entry(&p.plugin.manifest)?)))
    }
    pub fn views(&self) -> impl Iterator<Item = (usize, usize, &View)> {
        self.installed
            .iter()
            .enumerate()
            .filter(|(_, item)| item.plugin.enabled)
            .flat_map(|(i, item)| {
                item.plugin
                    .manifest
                    .views
                    .iter()
                    .enumerate()
                    .map(move |(j, v)| (i, j, v))
            })
    }
    /// 不能让重扫后的索引指向另一插件。跨帧存储使用稳定的插件 ID / 视图 ID。
    pub fn view(&self, key: &str) -> Option<(usize, usize, &View)> {
        let (plugin, view) = key.split_once('/')?;
        self.views()
            .find(|(i, _, v)| self.installed[*i].plugin.manifest.id == plugin && v.id == view)
    }
    pub fn renderer(&self, ext: &str) -> Option<(usize, usize)> {
        self.views()
            .find(|(_, _, v)| v.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            .map(|(i, j, _)| (i, j))
    }
    pub fn themes(&self) -> impl Iterator<Item = &Theme> {
        self.installed
            .iter()
            .filter(|i| i.plugin.enabled)
            .filter_map(Installed::theme)
    }
    /// 只枚举订阅，不在扫描清单时触发脚本。窗口层可复用命令的异步调度与过期检查。
    pub fn hooks(&self, hook: Hook) -> impl Iterator<Item = (usize, Script, String)> + '_ {
        self.installed
            .iter()
            .enumerate()
            .filter(|(_, p)| p.plugin.enabled)
            .filter_map(move |(i, p)| {
                let entry = p.plugin.manifest.hooks.entry(hook)?;
                Some((i, p.script()?.clone(), entry.to_owned()))
            })
    }
    pub fn commands(&self, place: Placement) -> impl Iterator<Item = (usize, usize, &Command)> {
        self.installed
            .iter()
            .enumerate()
            .filter(|(_, p)| p.plugin.enabled)
            .flat_map(move |(i, p)| {
                p.plugin
                    .manifest
                    .commands
                    .iter()
                    .enumerate()
                    .filter(move |(_, c)| c.placement.contains(&place))
                    .map(move |(j, c)| (i, j, c))
            })
    }
    /// 仅返回当前启用包的匹配项。组内 order 小的排在前，相同优先级保留清单顺序。
    /// 同锚点不同条件可能同时命中同一目标，按优先级只展示一次。旧 placement 仍由 commands 枚举。
    pub fn contributions(
        &self,
        anchor: Anchor,
        ctx: &ContributionContext<'_>,
    ) -> Vec<(usize, &Contribution)> {
        self.contributions_for_gallery(anchor, ctx, None)
    }
    /// 归属来自宿主保存的原始动作身份，而非页面可伪造的上下文字段。
    pub fn contributions_for_gallery(
        &self,
        anchor: Anchor,
        ctx: &ContributionContext<'_>,
        gallery: Option<&GalleryIdentity>,
    ) -> Vec<(usize, &Contribution)> {
        let mut items: Vec<_> = self
            .installed
            .iter()
            .enumerate()
            .filter(|(_, p)| p.plugin.enabled)
            .flat_map(|(i, p)| p.plugin.manifest.contributions.iter().map(move |c| (i, c)))
            .filter(|(i, c)| {
                c.anchor == anchor
                    && c.matches_owner(
                        ctx,
                        gallery.is_some_and(|g| {
                            self.installed[*i]
                                .script()
                                .is_some_and(|s| s.owns_gallery(g))
                        }),
                    )
            })
            .collect();
        items.sort_by(|(_, a), (_, b)| a.group.cmp(&b.group).then(a.order.cmp(&b.order)));
        let mut seen = HashSet::new();
        items.retain(|(i, c)| seen.insert((*i, &c.target)));
        items
    }
    pub fn script(&self, i: usize, j: usize) -> Option<(Script, String)> {
        let p = self.installed.get(i)?;
        if p.plugin.enabled
            && let Some(script) = p.script()
        {
            Some((
                script.clone(),
                p.plugin.manifest.commands.get(j)?.entry.clone(),
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod contributions_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn large_catalog_defers_scripts_until_first_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for n in 0..100 {
            let root = dir.path().join(format!("p{n:03}"));
            fs::create_dir(&root)?;
            fs::write(
                root.join("plugin.toml"),
                format!(
                    r#"api=2
id="p{n}"
name="Plugin {n}"
version="1"
launcher="view:main"
[[views]]
id="main"
title="Main"
page="index.html"
handler="answer"
extensions=["obj{n}"]
"#
                ),
            )?;
            fs::write(root.join("index.html"), "<!doctype html>")?;
            // 非 UTF-8 文件在扫描时不应被读取和编译。
            fs::write(root.join("main.rhai"), [0xff])?;
        }
        let now = std::time::Instant::now();
        let mut catalog = Catalog::discover(&[dir.path().into()], &[]);
        eprintln!("100 个本地插件目录，扫描耗时 {:?}", now.elapsed());
        assert_eq!(catalog.installed.len(), 100);
        assert!(catalog.errors.is_empty() && catalog.views().next().is_none());
        let item = &mut catalog.installed[0];
        item.plugin.enabled = true;
        assert_eq!(catalog.renderer("OBJ0"), Some((0, 0)));
        assert_eq!(catalog.renderer("obj1"), None);
        assert!(
            catalog
                .installed
                .iter()
                .all(|p| !p.script().unwrap().activated())
        );
        let item = &mut catalog.installed[0];
        fs::write(
            item.plugin.directory.join("main.rhai"),
            "fn answer(ctx) { #{action: \"reply\",data:42} }",
        )?;
        item.script().unwrap().run("answer", Context::default())?;
        assert!(item.script().unwrap().activated());
        item.unload();
        assert!(!item.script().unwrap().activated());
        Ok(())
    }

    #[test]
    fn invalid_api_contracts_are_rejected() -> Result<()> {
        let good = r#"api=2
id="mesh"
version="1"
name="Mesh"
launcher="view:main"
capabilities=["reader"]
[[views]]
id="main"
title="Main"
page="index.html"
extensions=["obj"]
"#;
        validate(&toml::from_str(good)?)?;
        let sidebar = good.replace(
            "extensions=[\"obj\"]",
            "location='sidebar'\ndock='left'\nwidth=340",
        );
        validate(&toml::from_str(&sidebar)?)?;
        assert!(validate(&toml::from_str(&sidebar.replace("340", "0"))?).is_err());
        assert!(validate(&toml::from_str(&sidebar.replace("sidebar", "tab"))?).is_err());
        for (from, to) in [
            ("api=2", "api=3"),
            ("view:main", "view:missing"),
            ("mesh", "../escape"),
            ("reader", "readre"),
            ("index.html", "start.cmd"),
            ("extensions=", "location='sidebar'\nextensions="),
            ("[\"obj\"]", "[\"obj\",\"OBJ\"]"),
            ("obj", "*.obj"),
        ] {
            assert!(
                validate(&toml::from_str(&good.replace(from, to))?).is_err(),
                "{to}"
            );
        }
        Ok(())
    }

    #[test]
    fn samples_and_faults() -> Result<()> {
        // 仓库中用户另装的 Mod 不应改变示例契约测试的结果。
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let bundled = tempfile::tempdir()?;
        let root = bundled.path().to_owned();
        for (name, asset) in [
            ("markdown-quote", "main.rhai"),
            ("matcha-paper-theme", "theme.toml"),
        ] {
            fs::create_dir(root.join(name))?;
            for file in ["plugin.toml", asset] {
                fs::copy(examples.join(name).join(file), root.join(name).join(file))?;
            }
        }
        let temp = tempfile::tempdir()?;
        let broken = temp.path().join("bad");
        fs::create_dir(&broken)?;
        fs::write(broken.join("plugin.toml"), "id = ?")?;
        let bad_script = temp.path().join("bad-script");
        fs::create_dir(&bad_script)?;
        fs::write(
            bad_script.join("plugin.toml"),
            "id='bad-script'\nname='bad'\nversion='1'\n[[commands]]\nid='run'\ntitle='run'\nentry='run'\nplacement=['toolbar']",
        )?;
        fs::write(bad_script.join("main.rhai"), "fn run(ctx) {")?;
        let roots = [root, temp.path().to_owned()];
        let catalog = Catalog::discover(&roots, &[]);
        for err in &catalog.errors {
            println!("{}", err.message)
        }
        assert_eq!(catalog.errors.len(), 1);
        // 坏脚本也只在首次触发时报告，不让一个未用的入口拖慢整个目录。
        let i = catalog.commands(Placement::Toolbar).next().unwrap().0;
        let script = catalog.installed[i].script().unwrap();
        assert!(!script.activated());
        assert!(script.run("run", Context::default()).is_err());
        assert_eq!(catalog.commands(Placement::Selection).count(), 2);
        fs::write(
            bad_script.join("main.rhai"),
            "fn run(ctx) { #{action:\"toast\", message:ctx.doc_title} }",
        )?;
        let updated = Catalog::discover(&roots, &[]);
        assert_eq!(updated.commands(Placement::Toolbar).count(), 1);
        assert_eq!(updated.errors.len(), 1);
        assert_eq!(catalog.themes().next().unwrap().colors[7], 0x34694d);
        let disabled = Catalog::discover(
            &roots,
            &["matcha-paper-theme".into(), "markdown-quote".into()],
        );
        assert_eq!(disabled.themes().count(), 0);
        assert_eq!(disabled.commands(Placement::Palette).count(), 0);
        let ctx = || Context {
            selected_text: "一 二\r\nABC".into(),
            doc_title: "书名".into(),
            page_number: 12,
            ..Default::default()
        };
        for (i, j, c) in catalog.commands(Placement::Selection) {
            let (script, name) = catalog.script(i, j).unwrap();
            let out = script.run(&name, ctx())?;
            if c.id == "quote" {
                assert!(
                    matches!(&out[0],Action::Copy(s,_) if s=="> 一 二\n> ABC\n> ——《书名》第 12 页")
                )
            } else {
                assert!(
                    matches!(&out[0],Action::Toast(s) if s=="中文 2 字   ·   共 8 字符   ·   非空 5")
                )
            }
        }
        Ok(())
    }
}
