//! 发现和编译只在后台做；前台只持有当前目录快照，切换开关无需重新读盘。
mod host;
pub mod manifest;
mod runtime;
use anyhow::{Context as _, Result, ensure};
use manifest::Plugin;
pub use manifest::{Command, Hook, Hooks, Placement};
pub use runtime::{Action, Context, LogEntry, LogLevel, Script};
use std::{
    collections::HashSet,
    fs,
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

pub enum Kind {
    Theme(Theme),
    Script(Script),
}
pub struct Installed {
    pub plugin: Plugin,
    pub kind: Kind,
    // 保留旧版 Kind 的两种穷举分支。混合包以脚本身份注册，同时向主题目录提供配色。
    companion_theme: Option<Theme>,
}
impl Installed {
    pub fn theme(&self) -> Option<&Theme> {
        match &self.kind {
            Kind::Theme(t) => Some(t),
            Kind::Script(_) => self.companion_theme.as_ref(),
        }
    }
    pub fn script(&self) -> Option<&Script> {
        match &self.kind {
            Kind::Script(s) => Some(s),
            Kind::Theme(_) => None,
        }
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
fn asset(root: &Path, path: &Path) -> Result<String> {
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
    Ok(fs::read_to_string(file)?)
}
fn load(plugin: Plugin) -> Result<Installed> {
    let m = &plugin.manifest;
    ensure!(
        !m.id.trim().is_empty() && !m.name.trim().is_empty(),
        "缺少名称或 ID"
    );
    let mut companion_theme = m
        .theme
        .as_ref()
        .map(|p| Theme::parse(&asset(&plugin.directory, p)?))
        .transpose()?;
    let kind = if m.entry.is_none() && m.commands.is_empty() && m.hooks.entries().next().is_none() {
        Kind::Theme(
            companion_theme
                .take()
                .context("未声明主题、脚本、命令或钩子")?,
        )
    } else {
        let mut ids = HashSet::new();
        for c in &m.commands {
            ensure!(
                !c.id.is_empty()
                    && ids.insert(&c.id)
                    && !c.title.is_empty()
                    && !c.entry.trim().is_empty()
                    && !c.placement.is_empty(),
                "无效或重复的命令 {}",
                c.id
            );
        }
        let source = asset(
            &plugin.directory,
            m.entry.as_deref().unwrap_or(Path::new("main.rhai")),
        )?;
        // 已禁用脚本仅登记源码、延迟到启用后首次调用再编译，避免启动期无谓初始化 Rhai。
        let entries = m
            .commands
            .iter()
            .map(|c| c.entry.as_str())
            .chain(m.hooks.entries())
            .map(str::to_owned)
            .collect();
        let script = Script::new(source, entries, plugin.directory.clone(), plugin.enabled)?;
        Kind::Script(script)
    };
    Ok(Installed {
        plugin,
        kind,
        companion_theme,
    })
}
impl Catalog {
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
                let item =
                    entry
                        .and_then(|plugin| runtime::isolate(|| load(plugin)))
                        .and_then(|item| {
                            ensure!(
                                !catalog.installed.iter().any(
                                    |other| other.plugin.manifest.id == item.plugin.manifest.id
                                ),
                                "重复的插件 ID"
                            );
                            if let Some(t) = item.theme() {
                                ensure!(
                                    !["paper", "sepia", "obsidian", "midnight"]
                                        .contains(&t.id.as_str())
                                        && !catalog.installed.iter().any(|other| other
                                            .theme()
                                            .is_some_and(|x| x.id == t.id)),
                                    "重复的主题 ID"
                                );
                            }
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
    pub fn script(&self, i: usize, j: usize) -> Option<(Script, String)> {
        let p = self.installed.get(i)?;
        if p.plugin.enabled
            && let Kind::Script(script) = &p.kind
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
mod tests {
    use super::*;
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
        assert_eq!(catalog.errors.len(), 2);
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
