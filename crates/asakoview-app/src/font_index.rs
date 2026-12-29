//! DirectWrite 的一个 family 可能有多个本地化名称。配置保存一个可解析的族名，
//! 中文名和英文名都进入检索键；虚拟列表只让可见行触发字体解析与排版。
use super::*;
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    Ui,
    Reading,
    Heading,
    Mono,
}
impl Role {
    pub const ALL: [Self; 4] = [Self::Ui, Self::Reading, Self::Heading, Self::Mono];
    pub fn title(self) -> &'static str {
        match self {
            Self::Ui => tr("界面默认字体"),
            Self::Reading => tr("文档阅读字体"),
            Self::Heading => tr("文档标题字体"),
            Self::Mono => tr("等宽 / 源码字体"),
        }
    }
    pub fn resolved(self, c: &WindowPrefs) -> String {
        let f = &c.fonts;
        match self {
            Self::Ui => text_view::family(&f.ui_font, "Microsoft YaHei UI"),
            Self::Heading => text_view::family(&f.heading_font, "Microsoft YaHei UI"),
            Self::Reading => text_view::family(&f.reading_font, "Microsoft YaHei"),
            Self::Mono => text_view::family(&f.mono_font, "Consolas"),
        }
    }
}
#[derive(Default)]
pub enum Index {
    #[default]
    Cold,
    Loading,
    Ready(Vec<Family>),
}
pub struct Family {
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) key: String,
}
pub(crate) fn key(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect()
}
fn merge(groups: Vec<Vec<(String, String)>>, registered: Vec<String>) -> Vec<Family> {
    let mut values = vec![];
    let mut known = HashSet::new();
    for names in groups {
        let Some((_, name)) = names
            .iter()
            .find(|(lang, _)| lang == "en-us")
            .or_else(|| names.first())
        else {
            continue;
        };
        let cn = names
            .iter()
            .filter(|(lang, _)| lang.starts_with("zh"))
            .min_by_key(|(lang, _)| lang != "zh-cn")
            .map(|(_, s)| s);
        let label = cn
            .filter(|s| *s != name)
            .map_or_else(|| name.clone(), |s| format!("{s}  /  {name}"));
        let aliases = names.iter().map(|(_, s)| key(s)).collect::<Vec<_>>();
        known.extend(aliases.iter().cloned());
        values.push(Family {
            name: name.clone(),
            label,
            key: aliases.join("|"),
        });
    }
    for name in registered {
        let k = key(&name);
        if !k.is_empty() && known.insert(k.clone()) {
            values.push(Family {
                name: name.clone(),
                label: name,
                key: k,
            });
        }
    }
    values.sort_by_cached_key(|f| key(&f.name));
    values
}
#[cfg(windows)]
fn system_families() -> windows::core::Result<Vec<Vec<(String, String)>>> {
    use windows::Win32::Graphics::DirectWrite::*;
    let mut result = Vec::new();
    // SAFETY: COM 接口在建索引的同一线程内获取和释放；Get*Length 不含终止 NUL，
    // 给每个 UTF-16 切片多分配一个单元，返回前只保留 Rust 字符串。
    unsafe {
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mut out = None;
        factory.GetSystemFontCollection(&mut out, true)?;
        let Some(collection) = out else {
            return Ok(result);
        };
        for i in 0..collection.GetFontFamilyCount() {
            let Ok(names) = collection
                .GetFontFamily(i)
                .and_then(|family| family.GetFamilyNames())
            else {
                continue;
            };
            let mut group = Vec::new();
            for j in 0..names.GetCount() {
                let (Ok(l), Ok(n)) = (names.GetLocaleNameLength(j), names.GetStringLength(j))
                else {
                    continue;
                };
                let mut locale = vec![0; l as usize + 1];
                let mut name = vec![0; n as usize + 1];
                if n > 0
                    && names.GetLocaleName(j, &mut locale).is_ok()
                    && names.GetString(j, &mut name).is_ok()
                {
                    group.push((
                        String::from_utf16_lossy(&locale[..l as usize]).to_ascii_lowercase(),
                        String::from_utf16_lossy(&name[..n as usize]),
                    ));
                }
            }
            result.push(group);
        }
    }
    Ok(result)
}
pub fn load(cx: &mut App) {
    if !matches!(app(cx).font_index, Index::Cold) {
        return;
    }
    state(cx).font_index = Index::Loading;
    let system = cx.text_system().clone();
    let task = cx.background_spawn(async move {
        #[cfg(windows)]
        let groups = system_families().unwrap_or_else(|e| {
            eprintln!("DirectWrite 字体枚举失败：{e}");
            vec![]
        });
        #[cfg(not(windows))]
        let groups = vec![];
        merge(groups, system.all_font_names())
    });
    cx.spawn(async move |cx| {
        let values = task.await;
        cx.update(|cx| {
            state(cx).font_index = Index::Ready(values);
            cx.refresh_windows();
        });
    })
    .detach();
}
impl AppState {
    pub fn invalidate_fonts(&mut self) {
        for entry in self.sessions.values_mut() {
            // 包括暂时切回纸面的 PDF 源码列表；下一帧由真实可用宽度重测。
            let flow = match &mut entry.content {
                TabContent::Text(s) => &mut s.flow,
                TabContent::Pdf(s) => &mut s.source.flow,
                TabContent::Home | TabContent::Extension(_) | TabContent::Picture(_) => continue,
            };
            flow.metrics = Default::default();
            flow.geometry.borrow_mut().clear();
        }
    }
}
impl WorkspaceWindow {
    pub fn set_font(&mut self, role: Role, name: String, cx: &mut Context<Self>) {
        let field = match role {
            Role::Ui => "fonts.ui_font",
            Role::Reading => "fonts.reading_font",
            Role::Heading => "fonts.heading_font",
            Role::Mono => "fonts.mono_font",
        };
        set_pref_leaf(cx, field, name);
        self.font_picker = None;
        self.field = Default::default();
        self.scroll_motion = None;
        let a = state(cx);
        a.invalidate_fonts();
        a.save();
        cx.refresh_windows();
    }
    pub fn font_sheet(&self, role: Role, dims: gpui::Size<Pixels>, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let current = role.resolved(prefs(cx));
        let mut body = col().flex_none().px(px(16.));
        let mut count = tr("正在读取本机字体…").to_owned();
        if let Index::Ready(fonts) = &app(cx).font_index {
            let q = key(&self.field.value);
            let found = fonts
                .iter()
                .filter(|f| f.key.contains(&q))
                .collect::<Vec<_>>();
            count = trf!("{} 个字体族", found.len());
            if found.is_empty() {
                body = body.child(
                    div()
                        .p_4()
                        .text_color(t.muted)
                        .child(tr("没有找到匹配的字体，试试中文名或英文名。")),
                );
            }
            let height = 42.;
            let start = ((-f32::from(self.fonts_scroll.offset().y) / height) as usize)
                .saturating_sub(2)
                .min(found.len());
            let end = (start + (f32::from(dims.height) / height) as usize + 5).min(found.len());
            body = body.child(div().flex_none().h(px(start as f32 * height)));
            for (i, f) in found[start..end].iter().enumerate() {
                let name = f.name.clone();
                let selected = name == current;
                body =
                    body.child(
                        row()
                            .id(("font", i + start))
                            .h(px(height))
                            .flex_none()
                            .rounded(px(7.))
                            .px(px(12.))
                            .gap(px(10.))
                            .cursor_pointer()
                            .when(selected, |d| d.bg(t.soft).text_color(t.accent))
                            .hover(move |d| d.bg(t.chrome))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .font_family(name.clone())
                                    .text_size(ui_size(15.))
                                    .child(trf!("{}  ·  Aa 朝禊 123", f.label)),
                            )
                            .when(selected, |d| {
                                d.child(icon("check", 16.).text_color(t.accent))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_font(role, name.clone(), cx)
                            })),
                    );
            }
            body = body.child(div().flex_none().h(px((found.len() - end) as f32 * height)));
        }
        col()
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .flex_none()
                    .px(px(20.))
                    .h(px(58.))
                    .gap(px(10.))
                    .child(self.button_in(
                        anim::IconId("fonts", "prev", 0),
                        tr("返回外观与字体|Esc"),
                        Cmd::Cancel,
                        false,
                        cx,
                    ))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(role.title()))
                    .child(div().flex_1())
                    .child(div().text_color(t.muted).child(count)),
            )
            .child(
                row()
                    .flex_none()
                    .mx(px(20.))
                    .mb(px(10.))
                    .px(px(12.))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.accent)
                    .h(px(38.))
                    .bg(t.elevated)
                    .child(icon("search", 16.).text_color(t.accent))
                    .child(self.editor(tr("搜索中文或英文字体名"), cx)),
            )
            .child(self.scroll_box(scroll::Area::Fonts, body, cx))
    }
}
#[test]
fn bilingual_aliases_merge_registered() {
    let v = merge(
        vec![vec![
            ("zh-cn".into(), "微软雅黑".into()),
            ("en-us".into(), "Microsoft YaHei".into()),
        ]],
        vec!["微软雅黑".into(), "Consolas".into()],
    );
    assert_eq!(v.len(), 2);
    for q in ["微软雅黑", "Microsoft YaHei", "yahei"] {
        assert!(v[1].key.contains(&key(q)));
    }
}
#[cfg(windows)]
#[test]
fn dwrite_local_families() {
    let list = merge(system_families().unwrap(), vec![]);
    println!("DirectWrite: {} 个本机字体族", list.len());
    assert!(list.iter().any(|f| f.key.contains("consolas")));
    if let Some(f) = list.iter().find(|f| f.name == "Microsoft YaHei") {
        assert!(f.key.contains("微软雅黑"));
    }
}
