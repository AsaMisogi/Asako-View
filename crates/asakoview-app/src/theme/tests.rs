use super::*;

#[test]
fn eight_faces_have_readable_text_and_controls() {
    for family in themes() {
        for dark in [false, true] {
            let t = family.face(dark);
            for fg in [t.ink, t.muted, t.accent] {
                for bg in [t.canvas, t.chrome, t.surface, t.elevated, t.soft] {
                    assert!(
                        contrast(fg, bg) >= 5.3,
                        "{} {dark}: {fg:?}/{bg:?}",
                        family.id
                    );
                }
            }
            assert!(contrast(t.accent, t.on_accent()) >= 4.5);
            // 覆盖复制、批处理失败、插件警告和确认按钮的实色背景。
            for fg in [0x279969, 0xcb5746, 0xc56651, 0xd48b19, 0xcf5644].map(rgb) {
                for bg in [
                    t.chrome,
                    t.surface,
                    t.soft,
                    t.elevated,
                    mix(t.elevated, fg, 0.14),
                ] {
                    assert!(contrast(readable(fg, bg), bg) >= 4.5);
                }
            }
        }
    }
    for v in 0..=255 {
        let c = rgb(v * 0x010101);
        assert!(contrast(c, on_color(c)) >= 4.5);
    }
}

#[test]
fn family_commands_and_appearance_are_independent() -> anyhow::Result<()> {
    let mut a = AppState::new(true);
    let c = CustomTheme::new("自选".into(), [5; 9], [6; 9]);
    a.config.custom_themes.push(c.clone());
    a.refresh_themes();
    a.mods.themes.push(ThemeFamily::new(
        "plugin",
        "Plugin",
        Origin::Plugin,
        [1; 9],
        [2; 9],
        false,
    ));
    a.config.add_workspace("W", vec![]);
    a.config.paper_preset = PaperChoice::Preset(PaperId::Dark);
    for scope in [None, Some("W")] {
        for id in ["paper", "sepia", "obsidian", "midnight", &c.id, "plugin"] {
            choose_mode(&mut a.config, scope, None)?;
            choose_theme(&mut a.config, scope, id)?;
            for (appearance, dark) in [
                (WindowAppearance::Light, false),
                (WindowAppearance::Dark, true),
                (WindowAppearance::VibrantLight, false),
                (WindowAppearance::VibrantDark, true),
            ] {
                a.system_appearance = appearance;
                let p = a.config.prefs(scope);
                assert!(
                    p.follow_system_theme && p.paper_preset == PaperChoice::Preset(PaperId::Dark)
                );
                let t = resolve_theme(&a, p);
                assert_eq!(t.family.id, id);
                assert_eq!(t.is_dark, dark);
                assert_eq!(t.palette, if dark { t.family.dark } else { t.family.light });
            }
            for dark in [false, true] {
                choose_mode(&mut a.config, scope, Some(dark))?;
                let p = a.config.prefs(scope);
                assert_eq!(p.theme_id, id);
                assert!(
                    !p.follow_system_theme && p.paper_preset == PaperChoice::Preset(PaperId::Dark)
                );
                assert_eq!(resolve_theme(&a, p).is_dark, dark);
            }
        }
    }
    Ok(())
}

#[test]
fn missing_plugin_recovers_with_native_face_and_never_replays_old_policy() -> anyhow::Result<()> {
    let mut a = AppState::new(true);
    a.config = toml::from_str(
        r#"theme_id="night-plugin"
follow_system_theme=false
theme_before_mod=["sepia",true]
[[workspaces]]
name="W"
paths=[]
id="1"
[workspaces.overrides]
theme_id="day-plugin"
follow_system_theme=false
"#,
    )?;
    assert_eq!(resolve_theme(&a, &a.config).family.id, "sepia");
    assert_eq!(a.config.theme_id, "night-plugin");
    a.config = toml::from_str(&toml::to_string(&a.config)?)?;
    a.mods.themes.extend([
        ThemeFamily::new(
            "night-plugin",
            "Night",
            Origin::Plugin,
            [1; 9],
            [2; 9],
            true,
        ),
        ThemeFamily::new("day-plugin", "Day", Origin::Plugin, [3; 9], [4; 9], false),
    ]);
    assert!(migrate_plugin_faces(&mut a.config, &a.mods.themes));
    assert_eq!(a.config.dark_mode, Some(true));
    assert_eq!(a.config.prefs(Some("W")).dark_mode, Some(false));
    assert_eq!(resolve_theme(&a, &a.config).palette, [2; 9]);
    choose_theme(&mut a.config, None, "midnight")?;
    assert!(a.config.theme_before_mod.is_none());
    assert!(!a.config.follow_system_theme);
    Ok(())
}

#[test]
fn syntax_slots_follow_the_original_face() {
    let mut a = AppState::new(true);
    a.config.theme_id = "midnight".into();
    a.config.syntax_colors.insert("midnight".into(), [1; 8]);
    a.config
        .syntax_colors
        .insert("midnight@light".into(), [2; 8]);
    for (appearance, slot) in [(WindowAppearance::Dark, 1), (WindowAppearance::Light, 2)] {
        a.system_appearance = appearance;
        assert_eq!(resolve_theme(&a, &a.config).syntax, [slot; 8]);
    }
}

#[test]
fn markdown_ink_and_gutter_meet_contrast_on_each_paper() {
    let c = AppConfig::default();
    for family in themes() {
        for dark in [false, true] {
            let theme = family.face(dark);
            for paper in
                std::iter::once(PaperKey::Original).chain(c.papers().map(|p| PaperKey::preset(&p)))
            {
                let t = paper::palette(theme, paper);
                for bg in [t.surface, mix(t.surface, t.accent, 0.055)] {
                    let gutter = mix(bg, t.muted, 0.035);
                    for ink in [t.accent, t.muted] {
                        assert!(contrast(readable(ink, gutter), gutter) >= 4.5);
                    }
                    let text = "## 题记 [正文](link) `行内`";
                    let runs = syntax_theme::markdown_source(
                        text,
                        &mut Default::default(),
                        &"Consolas".into(),
                        t,
                        bg,
                    );
                    assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), text.len());
                    for run in runs {
                        assert!(
                            contrast(run.color.into(), bg) >= 4.5,
                            "{} {dark} {paper:?}",
                            family.id
                        );
                    }
                }
            }
        }
    }
}
