//! 交换文件使用可直接阅读和手改的 #RRGGBB。文件里的数据只替换草稿内容，
//! 不能指定本机 ID 或让导入操作隐式覆盖另一套已经保存的主题。
use super::*;
use anyhow::{Context as _, Result, ensure};
use std::collections::BTreeMap;

const KEYS: [&str; 9] = [
    "canvas", "chrome", "surface", "elevated", "line", "ink", "muted", "accent", "soft",
];
type Face = BTreeMap<String, String>;
#[derive(serde::Serialize, serde::Deserialize)]
struct File {
    name: String,
    light: Face,
    dark: Face,
}
fn encode(t: &CustomTheme, json: bool) -> Result<String> {
    let face = |colors: [u32; 9]| {
        KEYS.into_iter()
            .map(str::to_owned)
            .zip(colors.map(hex))
            .collect()
    };
    let file = File {
        name: t.name.clone(),
        light: face(t.light),
        dark: face(t.dark),
    };
    Ok(if json {
        serde_json::to_string_pretty(&file)?
    } else {
        toml::to_string_pretty(&file)?
    })
}
fn decode(raw: &str) -> Result<CustomTheme> {
    let raw = raw.trim_start_matches('\u{feff}').trim();
    let file: File = if raw.starts_with('{') {
        serde_json::from_str(raw)?
    } else {
        toml::from_str(raw)?
    };
    let face = |m: Face| -> Result<[u32; 9]> {
        let mut colors = [0; 9];
        for (i, key) in KEYS.iter().enumerate() {
            colors[i] = m.get(*key).and_then(|s| parse_hex(s)).context(*key)?;
        }
        Ok(colors)
    };
    ensure!(!file.name.trim().is_empty(), tr("请填写主题名称"));
    Ok(CustomTheme::new(
        file.name,
        face(file.light)?,
        face(file.dark)?,
    ))
}

impl WorkspaceWindow {
    pub(super) fn import_theme(&mut self, w: &mut Window, cx: &mut Cx) {
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("导入主题（JSON / TOML）").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<_> = async {
                let Some(path) = picker.await??.and_then(|mut v| v.pop()) else {
                    return Ok(None);
                };
                cx.background_spawn(
                    async move { decode(&std::fs::read_to_string(path)?).map(Some) },
                )
                .await
            }
            .await;
            let _ = this.update_in(cx, |v, _, cx| match result {
                Ok(Some(mut t)) => {
                    if let Some(d) = &mut v.studio {
                        t.id.clone_from(&d.value.id);
                        d.checkpoint = true;
                        d.remember();
                        d.value = t;
                        d.select(d.slot);
                        v.preview_studio(cx);
                    }
                }
                Ok(None) => {}
                Err(e) => v.notify(trf!("无法导入主题：{e:#}", [e]), cx),
            });
        })
        .detach();
    }
    pub(super) fn export_theme(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &self.studio else { return };
        if d.invalid {
            return self.notify(tr("请输入六位色值，例如 #38704E"), cx);
        }
        if d.value.name.trim().is_empty() {
            return self.notify(tr("请填写主题名称"), cx);
        }
        let t = d.value.clone();
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let picker = cx.prompt_for_new_path(&dir, Some("AsakoView-theme.toml"));
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<_> = async {
                let Some(mut path) = picker.await?? else {
                    return Ok(false);
                };
                cx.background_spawn(async move {
                    if path.extension().is_none() {
                        path.set_extension("toml");
                        ensure!(
                            !path.try_exists()?,
                            tr("同名主题文件已存在，请指定完整文件名")
                        );
                    }
                    let ext = path.extension().unwrap_or_default().to_string_lossy();
                    let json = ext.eq_ignore_ascii_case("json");
                    ensure!(
                        json || ext.eq_ignore_ascii_case("toml"),
                        tr("请使用 .json 或 .toml 扩展名")
                    );
                    std::fs::write(&path, encode(&t, json)?)?;
                    Ok(true)
                })
                .await
            }
            .await;
            let _ = this.update_in(cx, |v, _, cx| match result {
                Ok(true) => v.notify(tr("主题已导出"), cx),
                Ok(false) => {}
                Err(e) => v.notify(trf!("无法导出主题：{e:#}", [e]), cx),
            });
        })
        .detach();
    }
}
#[test]
fn transfer_both_formats() -> Result<()> {
    let t = CustomTheme::new("测试".into(), themes()[0].light, themes()[1].dark);
    for json in [true, false] {
        let raw = encode(&t, json)?;
        let mut imported = decode(&raw)?;
        assert_ne!(imported.id, t.id);
        imported.id.clone_from(&t.id);
        assert_eq!(imported, t);
        assert!(decode(&raw.replace("#ECE9E2", "#oops")).is_err());
    }
    Ok(())
}
