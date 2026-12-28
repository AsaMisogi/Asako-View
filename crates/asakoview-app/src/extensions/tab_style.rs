//! 清单只在启用目录变化时解析；动态样式属于一个 Mount，绝不写回插件或文档。
//! 主题色在绘制时才混入，切换明暗主题不需要重建 WebView 或 SVG。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::manifest::{tab_badge, tab_color, valid_icon_path};
use gpui::{Rgba, SharedString};

#[derive(Clone, Debug, PartialEq)]
enum TabIcon {
    Builtin(&'static str),
    Mask(Rc<[u8]>),
}
impl TabIcon {
    fn parse(value: &str) -> Option<Self> {
        if let Some(name) = icons::builtin(value) {
            return Some(Self::Builtin(name));
        }
        valid_icon_path(value).then(|| Self::Mask(bar::icon_mask(value).into()))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TabLook {
    icon: TabIcon,
    pub(super) title: Option<SharedString>,
    pub accent: Option<Rgba>,
    pub tint: Option<Rgba>,
    pub badge: Option<SharedString>,
    pub dot: Option<Rgba>,
}

impl TabLook {
    pub fn named(name: &'static str) -> Self {
        Self {
            icon: TabIcon::Builtin(name),
            title: None,
            accent: None,
            tint: None,
            badge: None,
            dot: None,
        }
    }

    /// 同一插件的多个视图共用顶层路径的蒙版。旧宿主不认识的内置名逐级回退。
    pub fn index(m: &Manifest, activation: u64, styles: &mut HashMap<String, (u64, Self)>) {
        let fallback = m
            .icon
            .as_deref()
            .and_then(TabIcon::parse)
            .unwrap_or(TabIcon::Builtin("puzzle"));
        for view in m.views.iter().filter(|v| v.location == Location::Tab) {
            let icon = view
                .icon
                .as_deref()
                .and_then(TabIcon::parse)
                .unwrap_or_else(|| fallback.clone());
            let mut style = Self {
                icon,
                ..Self::named("puzzle")
            };
            if let Some(s) = &view.tab_style {
                let color = |v: &Option<String>| v.as_deref().and_then(tab_color).map(rgb);
                style.accent = color(&s.accent);
                style.tint = color(&s.tint);
                style.dot = color(&s.dot);
                style.badge = s.badge.clone().filter(|s| !s.is_empty()).map(Into::into);
            }
            styles.insert(format!("{}/{}", m.id, view.id), (activation, style));
        }
    }

    pub fn title(&self, entry: &TabEntry) -> String {
        self.title
            .as_ref()
            .map_or_else(|| entry.title(), ToString::to_string)
    }

    pub fn icon(&self, size: f32, fallback: Rgba) -> Div {
        let color = self.accent.unwrap_or(fallback);
        let glyph = match &self.icon {
            TabIcon::Builtin(name) => icon(name, size).text_color(color),
            TabIcon::Mask(mask) => div()
                .relative()
                .flex_none()
                .size(px(size))
                .child(gpui::svg().data(mask).size(px(size)).text_color(color)),
        };
        glyph.when_some(self.dot, |d, dot| {
            d.child(
                div()
                    .absolute()
                    .right(px(-4.))
                    .top(px(-3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(dot),
            )
        })
    }

    /// 先在副本上应用完整补丁。缺失键不动、null 只恢复该键；非法值不留下半套样式。
    fn patched(&self, patch: &Value, defaults: &Self) -> Result<Self> {
        if patch.is_null() {
            return Ok(defaults.clone());
        }
        let fields = patch.as_object().context("invalid_tab_style")?;
        if fields.is_empty() {
            return Ok(defaults.clone());
        }
        let mut next = self.clone();
        for (key, value) in fields {
            let string = || value.as_str().context("invalid_tab_style");
            let color = |default| -> Result<Option<Rgba>> {
                if value.is_null() {
                    Ok(default)
                } else {
                    Ok(Some(rgb(tab_color(string()?).context("invalid_color")?)))
                }
            };
            match key.as_str() {
                "title" => {
                    next.title = if value.is_null() {
                        None
                    } else {
                        let title = string()?.trim();
                        ensure!(!title.contains(char::is_control), "invalid_title");
                        (!title.is_empty())
                            .then(|| title.chars().take(100).collect::<String>().into())
                    };
                }
                "icon" => {
                    next.icon = if value.is_null() {
                        defaults.icon.clone()
                    } else {
                        TabIcon::parse(string()?).context("invalid_icon")?
                    };
                }
                "accent" => next.accent = color(defaults.accent)?,
                "tint" => next.tint = color(defaults.tint)?,
                "dot" => next.dot = color(defaults.dot)?,
                "badge" => {
                    next.badge = if value.is_null() {
                        defaults.badge.clone()
                    } else {
                        let text = tab_badge(string()?)?;
                        (!text.is_empty()).then(|| text.into())
                    };
                }
                _ => {}
            }
        }
        Ok(next)
    }
}

impl Surfaces {
    pub(crate) fn tab_look(&self, id: TabId, key: &str, mods: &mods::Mods) -> TabLook {
        let Some((activation, defaults)) = mods.tab_styles.get(key) else {
            return TabLook::named("puzzle");
        };
        self.mounts
            .get(&Slot::Tab(id))
            .filter(|m| m.key == key && m.activation == *activation)
            .and_then(|m| m.tab_style.as_ref())
            .unwrap_or(defaults)
            .clone()
    }

    /// slot 来自 WebView 回调闭包，消息体里的 id / view 不能选择目标。
    pub(super) fn set_tab_style(
        &mut self,
        slot: Slot,
        key: &str,
        patch: &Value,
        mods: &mods::Mods,
    ) -> Result<bool> {
        ensure!(matches!(slot, Slot::Tab(_)), "not_a_tab");
        let (activation, defaults) = mods.tab_styles.get(key).context("inactive")?;
        let mount = self
            .mounts
            .get_mut(&slot)
            .filter(|m| m.ready && m.key == key && m.activation == *activation)
            .context("inactive")?;
        let current = mount.tab_style.as_ref().unwrap_or(defaults);
        let next = current.patched(patch, defaults)?;
        if *current == next {
            return Ok(false);
        }
        mount.tab_style = (next != *defaults).then_some(next);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "gallery/shelf";

    fn fixture() -> Result<(mods::Mods, Surfaces)> {
        let manifest: Manifest = toml::from_str(
            r##"
            api=2
            id="gallery"
            name="Gallery"
            version="1"
            icon="M3 4H21V20H3Z"
            [[views]]
            id="shelf"
            title="Shelf"
            page="index.html"
            icon="book"
            tab_style={accent="#0055AA",badge="EX",dot="#118844"}
            [[views]]
            id="detail"
            title="Detail"
            page="detail.html"
        "##,
        )?;
        asakoview_plugin::validate(&manifest)?;
        let mut mods = mods::Mods::default();
        TabLook::index(&manifest, 7, &mut mods.tab_styles);
        let mut surfaces = Surfaces::default();
        for id in [1, 2] {
            let mut mount = Mount::new(KEY.into(), id, 7);
            mount.ready = true;
            surfaces.mounts.insert(Slot::Tab(id), mount);
        }
        Ok((mods, surfaces))
    }

    #[test]
    fn tab_icon_priority_and_resets() -> Result<()> {
        let (mods, mut surfaces) = fixture()?;
        let slot = Slot::Tab(1);
        let get = |s: &Surfaces| s.tab_look(1, KEY, &mods);
        let defaults = get(&surfaces);
        assert_eq!(defaults.icon, TabIcon::Builtin("book"));
        assert_eq!(
            surfaces.tab_look(3, "gallery/detail", &mods).icon,
            TabIcon::Mask(bar::icon_mask("M3 4H21V20H3Z").into())
        );
        let mut no_icon: Manifest = toml::from_str(
            "api=2\nid='simple'\nname='S'\nversion='1'\n[[views]]\nid='tab'\ntitle='T'\npage='t.html'",
        )?;
        let mut styles = HashMap::new();
        TabLook::index(&no_icon, 1, &mut styles);
        assert_eq!(styles["simple/tab"].1, TabLook::named("puzzle"));
        no_icon.views[0].icon = Some("future-icon".into());
        TabLook::index(&no_icon, 1, &mut styles);
        assert_eq!(styles["simple/tab"].1, TabLook::named("puzzle"));

        let patch = json!({"title":" 进度 2 ", "icon":"M1 1L12 22L23 1Z", "accent":"#E97545",
            "tint":"#99BBDD", "dot":"#D31124", "badge":"一二三四五六七八九十甲乙丙"});
        assert!(surfaces.set_tab_style(slot, KEY, &patch, &mods)?);
        assert!(!surfaces.set_tab_style(slot, KEY, &patch, &mods)?);
        let first = get(&surfaces);
        assert_eq!(
            first.icon,
            TabIcon::Mask(bar::icon_mask("M1 1L12 22L23 1Z").into())
        );
        assert_eq!(first.title.as_deref(), Some("进度 2"));
        assert_eq!(first.accent, Some(rgb(0xe97545)));
        assert_eq!(first.tint, Some(rgb(0x99bbdd)));
        assert_eq!(first.dot, Some(rgb(0xd31124)));
        assert_eq!(first.badge.as_deref(), Some("一二三四五六七八九十甲乙"));
        surfaces.set_tab_style(
            slot,
            KEY,
            &json!({"icon":null,"title":" ","dot":null}),
            &mods,
        )?;
        let partial = get(&surfaces);
        assert_eq!(partial.icon, defaults.icon);
        assert_eq!(partial.dot, defaults.dot);
        assert!(partial.title.is_none());
        assert_eq!(partial.badge, first.badge);
        for reset in [Value::Null, json!({})] {
            surfaces.set_tab_style(slot, KEY, &json!({"icon":"star"}), &mods)?;
            assert_eq!(get(&surfaces).icon, TabIcon::Builtin("star"));
            surfaces.set_tab_style(slot, KEY, &reset, &mods)?;
            assert_eq!(get(&surfaces), defaults);
            assert!(surfaces.mounts[&slot].tab_style.is_none());
        }
        Ok(())
    }

    #[test]
    fn tab_style_is_atomic_and_bound_to_the_live_mount() -> Result<()> {
        let (mut mods, mut surfaces) = fixture()?;
        let slot = Slot::Tab(1);
        let defaults = surfaces.tab_look(1, KEY, &mods);
        for bad in [
            json!({"accent":"#fff"}),
            json!({"badge":"A","icon":"M1\"/>"}),
            json!({"title":"two\nlines"}),
            json!({"dot":2}),
            json!([]),
        ] {
            assert!(surfaces.set_tab_style(slot, KEY, &bad, &mods).is_err());
            assert_eq!(surfaces.tab_look(1, KEY, &mods), defaults);
        }
        let patch = json!({"id":2,"title":"Only me"});
        for wrong in [Slot::Home, Slot::Side, Slot::Tab(3)] {
            assert!(surfaces.set_tab_style(wrong, KEY, &patch, &mods).is_err());
        }
        assert!(
            surfaces
                .set_tab_style(slot, "gallery/detail", &patch, &mods)
                .is_err()
        );
        surfaces.set_tab_style(slot, KEY, &patch, &mods)?;
        assert_eq!(
            surfaces.tab_look(1, KEY, &mods).title.as_deref(),
            Some("Only me")
        );
        assert_eq!(surfaces.tab_look(2, KEY, &mods), defaults);
        mods.tab_styles.get_mut(KEY).unwrap().0 += 1;
        assert!(surfaces.set_tab_style(slot, KEY, &patch, &mods).is_err());
        assert_eq!(surfaces.tab_look(1, KEY, &mods), defaults);
        surfaces.detach(1);
        surfaces.mounts.insert(slot, Mount::new(KEY.into(), 3, 8));
        assert_eq!(surfaces.tab_look(1, KEY, &mods), defaults);
        mods.tab_styles.clear();
        assert_eq!(surfaces.tab_look(1, KEY, &mods), TabLook::named("puzzle"));
        Ok(())
    }
}
