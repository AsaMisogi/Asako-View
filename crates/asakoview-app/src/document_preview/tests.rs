use super::*;
use anyhow::{Result, ensure};
use resources::Route;
use std::fs;
#[test]
fn sandbox_and_memory_responses() -> Result<()> {
    let mut draft = Site::draft("preview-draft", "草稿.html", Policy::default())?;
    draft.page = Arc::from("draft".as_bytes());
    assert!(matches!(draft.route(draft.entry.as_str()), Route::Local(_)));
    assert!(matches!(
        draft.route(draft.entry.join("theme.css")?.as_str()),
        Route::Reject
    ));
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("项目");
    let child = dir.join("子 目录");
    fs::create_dir_all(&child)?;
    let html = child.join("页面 #.html");
    let css = dir.join("蓝 色.css");
    fs::write(&html, "disk")?;
    fs::write(&css, "saved")?;
    fs::write(dir.join("本地.js"), "ok")?;
    fs::write(child.join("图 标.svg"), "<svg/>")?;
    let mut site = Site::new("preview-42", &html, &dir, Some(&css), Policy::default())?;
    site.page = Arc::from("unsaved".as_bytes());
    site.sheet = Some(Arc::from("live".as_bytes()));
    let read = |s: &Site, path: &str| -> Result<(String, &'static str)> {
        let Route::Local(r) = s.route(s.entry.join(path)?.as_str()) else {
            anyhow::bail!("missing {path}")
        };
        Ok((String::from_utf8(r.bytes.to_vec())?, r.mime))
    };
    assert_eq!(
        read(&site, "")?,
        ("unsaved".into(), "text/html; charset=utf-8")
    );
    assert_eq!(read(&site, "../蓝%20色.css?v=12")?.0, "live");
    assert_eq!(read(&site, "图 标.svg")?.1, "image/svg+xml");
    assert!(read(&site, "../本地.js").is_err());
    assert!(site.policy.csp().contains("script-src 'none'"));
    for path in [
        "../蓝%20色.css",
        "%2e%2e/蓝%20色.css",
        "%2Fserver/share.svg",
        "%5c%5cfoo/1.svg",
        "C%3A/a.css",
        "nul.svg",
        "A.svg%3Astream.svg",
        "a%00.svg",
        "a%5C..%5C本地.js",
        "..%2Fsecret.css",
        "profile.json",
    ] {
        assert!(
            matches!(
                site.route(&format!("https://preview-42.asako.invalid/{path}")),
                Route::Reject
            ),
            "{path}"
        );
    }
    for uri in [
        "file:///C:/x",
        "https://a.com/a.css",
        "https://preview-43.asako.invalid/蓝%20色.css",
    ] {
        assert!(matches!(site.route(uri), Route::Reject));
    }
    site.policy.scripts = true;
    assert_eq!(read(&site, "../本地.js")?.0, "ok");
    assert!(matches!(site.route("https://a.com/"), Route::Reject));
    site.policy = Policy {
        scripts: false,
        network: true,
    };
    assert!(matches!(site.route("https://a.com/"), Route::Network));
    assert!(site.policy.csp().contains("script-src 'none'"));
    assert!(matches!(
        site.route("https://preview-43.asako.invalid/a.css"),
        Route::Reject
    ));
    assert!(
        Site::new(
            "preview-1",
            &html,
            &dir.join("wrong"),
            None,
            Default::default()
        )
        .is_err()
    );
    Ok(())
}
#[test]
fn discovery_prefers_link_over_name() -> Result<()> {
    let root = tempfile::tempdir()?;
    let p = root.path();
    fs::write(
        p.join("样 式.html"),
        "<!--<link href='样 式.css' rel='stylesheet'>-->",
    )?;
    fs::write(
        p.join("A.html"),
        "<script>let x='<link href=\"样 式.css\" rel=stylesheet>'</script>",
    )?;
    fs::write(
        p.join("B.HTM"),
        "<LINK HREF='./样%20式.css?v=2' REL = 'alternate STYLESHEET'>",
    )?;
    let options = resources::discover(&p.join("样 式.css"));
    ensure!(
        options.len() == 3
            && options[0].path.ends_with("B.HTM")
            && options[0].linked
            && options[1].path.ends_with("样 式.html")
            && !options[1].linked
    );
    Ok(())
}
#[test]
fn no_active_pane_requirement_and_overlays_hide() {
    assert!(allowed(true, true, true, false));
    for (visible, reading, enabled, overlay) in [
        (true, true, true, true),
        (false, true, true, false),
        (true, false, true, false),
        (true, true, false, false),
    ] {
        assert!(!allowed(visible, reading, enabled, overlay));
    }
}
#[test]
fn svgz_never_enters_the_editable_xml_route() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let p = temp.path().join("图片.SVGZ");
    fs::write(&p, [0x1f, 0x8b, 8, 0])?;
    assert_eq!(compat::detect(&p), Some(DocumentKind::Image));
    assert!(TextFile::load(Some(p.clone())).is_err());
    assert!(TextFile::try_text(p.clone(), None).is_err());
    for ext in ["svg", "SVGZ", "png", "ExR"] {
        assert!(picture::candidate(&p.with_extension(ext)));
    }
    assert!(!picture::candidate(&p.with_extension("html")));
    Ok(())
}
