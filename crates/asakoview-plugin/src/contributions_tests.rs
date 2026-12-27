use super::*;
use std::fs;

const WEB: &str = r#"
api=2
id="demo"
name="Demo"
version="1"
[[views]]
id="drawing"
title="Drawing"
page="index.html"
extensions=["dxf"]
"#;

#[test]
fn pure_web_contributions_are_static_localized_filtered_and_revocable() -> Result<()> {
    let root = tempfile::tempdir()?;
    let package = root.path().join("drawing");
    fs::create_dir(&package)?;
    fs::write(package.join("index.html"), "")?;
    let mut source = WEB.to_owned();
    let anchors = [
        ("reader.toolbar.more", Anchor::ReaderToolbarMore),
        ("file.context", Anchor::FileContext),
        ("selection.context", Anchor::SelectionContext),
        ("status.trailing", Anchor::StatusTrailing),
        ("palette", Anchor::Palette),
    ];
    for (anchor, _) in anchors {
        source.push_str(&format!(
            r#"
[[contributions]]
anchor="{anchor}"
target="view:drawing"
title="Fallback"
title_i18n={{ zh-CN="图纸", zh-TW="圖紙", en="Drawing", ja="図面" }}
kinds=["image","drawing"]
extensions=["dxf"]
has_selection=true
editable=false
is_local=true
order=-10
group="tools"
"#
        ));
    }
    fs::write(package.join("plugin.toml"), source)?;
    let mut catalog = Catalog::discover(&[root.path().into()], &[]);
    assert!(catalog.errors.is_empty());
    let mut ctx = ContributionContext {
        kind: Some("drawing"),
        extension: Some("DXF"),
        has_selection: true,
        is_local: true,
        editable: false,
    };
    assert!(catalog.contributions(Anchor::FileContext, &ctx).is_empty());
    let item = &mut catalog.installed[0];
    assert!(item.script().is_none() && !item.plugin.manifest.scripted());
    assert_eq!(
        item.plugin.manifest.grant_capabilities().as_ref(),
        ["contributions"]
    );
    item.plugin.enabled = true;
    for (_, anchor) in anchors {
        let list = catalog.contributions(anchor, &ctx);
        assert_eq!(list.len(), 1);
        let (i, c) = list[0];
        assert_eq!((i, c.order, c.group.as_str()), (0, -10, "tools"));
        for (locale, title) in [
            ("zh-CN", "图纸"),
            ("zh-TW", "圖紙"),
            ("en", "Drawing"),
            ("ja", "図面"),
            ("fr", "Fallback"),
        ] {
            assert_eq!(c.title_for(locale), title);
        }
    }
    for other in [
        ContributionContext { kind: None, ..ctx },
        ContributionContext {
            extension: Some("png"),
            ..ctx
        },
        ContributionContext {
            is_local: false,
            ..ctx
        },
        ContributionContext {
            editable: true,
            ..ctx
        },
        ContributionContext {
            has_selection: false,
            ..ctx
        },
    ] {
        assert!(catalog.contributions(Anchor::Palette, &other).is_empty());
    }
    ctx.kind = Some("image");
    catalog.installed[0].plugin.enabled = false;
    assert!(catalog.contributions(Anchor::FileContext, &ctx).is_empty());
    Ok(())
}

#[test]
fn placement_coexists_with_sorted_deduplicated_targets() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("plugin");
    fs::create_dir(&dir)?;
    fs::write(dir.join("main.rhai"), "fn go(ctx) { () }")?;
    fs::write(
        dir.join("plugin.toml"),
        r#"
api=2
id="tools"
version="2"
name="Tools"
[[commands]]
id="one"
entry="go"
title="One"
placement=["toolbar"]
[[commands]]
id="two"
entry="go"
title="Two"
[[contributions]]
anchor="palette"
title="One"
target="command:one"
order=20
[[contributions]]
anchor="palette"
title="Two"
target="command:two"
order=1
[[contributions]]
anchor="palette"
title="Two again"
target="command:two"
order=3
"#,
    )?;
    let mut catalog = Catalog::discover(&[root.path().into()], &[]);
    assert!(catalog.errors.is_empty());
    catalog.installed[0].plugin.enabled = true;
    assert_eq!(catalog.commands(Placement::Toolbar).count(), 1);
    let list = catalog.contributions(Anchor::Palette, &ContributionContext::default());
    assert_eq!(
        list.iter()
            .map(|(_, c)| c.title.as_str())
            .collect::<Vec<_>>(),
        ["Two", "One"]
    );
    assert!(!catalog.installed[0].script().unwrap().activated());
    Ok(())
}

#[test]
fn invalid_targets_conditions_locales_and_providers_fail_install_validation() -> Result<()> {
    let valid =
        |s: &str| toml::from_str::<manifest::Manifest>(s).is_ok_and(|m| validate(&m).is_ok());
    for extra in [
        "target='command:missing'",
        "target='view:other'",
        "target='theme'",
        "target='view:drawing'\ntitle_i18n={fr='titre'}",
        "target='view:drawing'\nkinds=['']",
        "target='view:drawing'\nextensions=['*.dxf']",
        "target='view:drawing'\neditble=true",
    ] {
        assert!(!valid(&format!(
            "{WEB}\n[[contributions]]\nanchor='file.context'\ntitle='demo'\n{extra}"
        )));
    }
    let basic = "api=2\nid='gallery'\nname='Gallery'\nversion='1'\n[gallery_provider]\nresolve='resolve_page'";
    let m: manifest::Manifest = toml::from_str(basic)?;
    assert!(m.scripted());
    assert_eq!(m.grant_capabilities().as_ref(), ["gallery_provider"]);
    assert!(valid(basic));
    assert!(!valid(&basic.replace("api=2", "api=1")));
    assert!(!valid(&basic.replace("resolve_page", " ")));
    assert!(!valid(&format!("{basic}\n[hooks]\non_load='resolve_page'")));
    let old: manifest::Manifest = toml::from_str(WEB)?;
    assert_eq!(old.grant_capabilities().as_ref(), old.capabilities);
    Ok(())
}
