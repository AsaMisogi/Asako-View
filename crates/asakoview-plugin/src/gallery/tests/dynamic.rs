use super::*;
use crate::{Catalog, GalleryError::*, GalleryReason::*};
use std::{fs, sync::atomic::AtomicBool};

fn package(dir: &std::path::Path) -> Result<Catalog> {
    let path = dir.join("books");
    fs::create_dir(&path)?;
    fs::write(
        path.join("plugin.toml"),
        r#"
api=2
id="books"
version="1"
name="Books"
[gallery_provider]
resolve="resolve_page"
[[commands]]
id="open"
title="Open"
placement=["palette"]
entry="open"
[[views]]
id="login"
title="Login"
page="index.html"
handler="open"
"#,
    )?;
    fs::write(path.join("index.html"), "")?;
    fs::write(
        path.join("main.rhai"),
        r#"
        fn open(ctx) {ctx.message}
        fn stale(ctx) {https_session_clear("forum"); ctx.message}
        fn logout(ctx) {https_session_clear("forum")}
        fn resolve_page(ctx) {
            if ctx.len()!=3 || ctx.chapter!="opaque-secret" { throw "secret"; }
            if ctx.page==380 {
                print("secret");
                return #{url:"https://cdn.test/books/"+ctx.reason+"?key=secret",
                    headers:#{Referer:"https://books.test/",Authorization:"Bearer secret"},expires_at:4102444800};
            }
            if ctx.page==1 { return #{error:"login_required"}; }
            if ctx.page==2 { return #{error:"not_found"}; }
            if ctx.page==3 { return #{error:"rate_limited",retry_after_ms:2500}; }
            if ctx.page==4 { return #{action:"web_login",url:"https://secret.test"}; }
            if ctx.page==5 { return #{action:"log",message:"secret"}; }
            if ctx.page==6 { return #{url:"https://cdn.test/page",expires_at:1}; }
            if ctx.page==7 { return #{url:"http://secret.test"}; }
            if ctx.page==8 { return #{url:"https://cdn.test/page",headers:#{Host:"secret"}}; }
            if ctx.page==9 { return #{url:"https://cdn.test/a",headers:#{Cookie:"sid=secret"}}; }
            if ctx.page==10 { return #{error:"rate_limited", retry_after_ms:-1}; }
            if ctx.page==11 { return [#{action:"toast",message:"secret"}]; }
            if ctx.page==12 { return #{url:"https://cdn.test/a",error:"not_found"}; }
            if ctx.page==13 { return #{url:"https://cdn.test/a",headers:#{cookie:"one",Cookie:"two"}}; }
            if ctx.page==14 { return #{url:"https://@cdn.test/a"}; }
            if ctx.page==15 { return #{url:"https://cdn.test/a",expires_at:"later"}; }
            throw "secret";
        }
    "#,
    )?;
    let catalog = Catalog::discover(&[dir.to_owned()], &[]);
    assert!(catalog.errors.is_empty());
    Ok(catalog)
}

fn action() -> serde_json::Value {
    json!({"action":"open_dynamic_gallery", "chapter":"opaque-secret", "count":500, "page":380,
        "title":"第七话","proxy":"direct","session":"forum"})
}

fn open(
    script: &Script,
    dir: &std::path::Path,
    message: serde_json::Value,
) -> Result<DynamicGallerySpec> {
    let ctx = Context {
        plugin_data_dir: dir.join("storage").display().to_string(),
        message,
        ..Default::default()
    };
    let out = script.run("open", ctx)?;
    assert!(!format!("{out:?}").contains("secret"));
    let Action::OpenDynamicGallery(spec) = out.into_iter().next().unwrap() else {
        panic!()
    };
    Ok(spec)
}

#[test]
fn chapter_is_lazy_strict_and_requires_a_declared_entry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let catalog = package(root.path())?;
    let script = catalog.installed[0].script().unwrap();
    assert!(!script.activated());
    let spec = open(script, root.path(), action())?;
    assert_eq!(
        (spec.count(), spec.page(), spec.title(), spec.session()),
        (500, 380, "第七话", Some("forum"))
    );
    assert_eq!(spec.prefetch(), GalleryPrefetch::None);
    assert!(script.logs().is_empty());
    assert!(script.run("resolve_page", Context::default()).is_err());
    for (field, v) in [
        ("count", json!(0)),
        ("count", json!(10001)),
        ("count", json!(1.1)),
        ("chapter", json!("  ")),
        ("title", json!("a\nb")),
        ("page", json!(501)),
        ("page", json!(0)),
        ("page", json!("1")),
        ("proxy", json!("http://user:pass@secret")),
        ("session", json!("../bad")),
        ("prefetch", json!("all")),
        ("resolve", json!("other")),
        ("headers", json!({})),
    ] {
        let mut msg = action();
        msg[field] = v;
        assert!(open(script, root.path(), msg).is_err());
    }
    let mut msg = action();
    msg["count"] = json!(10_000);
    msg.as_object_mut().unwrap().remove("page");
    msg.as_object_mut().unwrap().remove("session");
    assert_eq!(open(script, root.path(), msg)?.page(), 1);
    let standalone = Script::compile("fn open(ctx){ctx.message}", &[])?;
    assert!(open(&standalone, root.path(), action()).is_err());
    let stale = script.run(
        "stale",
        Context {
            plugin_data_dir: spec.root.clone(),
            message: action(),
            ..Default::default()
        },
    );
    assert_eq!(stale.unwrap_err().to_string(), "stale_session");
    Ok(())
}

#[test]
fn resolver_only_returns_controlled_data_and_observes_activation_and_logout() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut catalog = package(root.path())?;
    let script = catalog.installed[0].script().unwrap().clone();
    let spec = open(&script, root.path(), action())?;
    let resolve = |page, reason| script.resolve_gallery_page(&spec, page, reason, Arc::default());
    assert_eq!(resolve(380, Prefetch), Err(InvalidRequest));
    let image = resolve(380, Visible)?;
    assert_eq!(image.expires_at, Some(4102444800));
    assert_eq!(image.url().path(), "/books/visible");
    assert_eq!(resolve(380, Refresh)?.url().path(), "/books/refresh");
    assert_eq!(image.image.route, Route::Direct);
    assert!(image.headers()["authorization"].is_sensitive());
    assert!(!format!("{image:?}").contains("secret"));
    for (n, err) in [
        (0, InvalidRequest),
        (501, InvalidRequest),
        (1, LoginRequired),
        (2, NotFound),
        (
            3,
            RateLimited {
                retry_after_ms: Some(2500),
            },
        ),
        (6, Expired),
        (16, ResolverFailed),
    ] {
        assert_eq!(resolve(n, Visible), Err(err));
    }
    for n in [4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
        assert_eq!(resolve(n, Visible), Err(InvalidResponse));
    }
    assert!(script.logs().is_empty());
    assert_eq!(
        script.resolve_gallery_page(&spec, 380, Visible, Arc::new(AtomicBool::new(true))),
        Err(Cancelled)
    );
    let mut msg = action();
    msg["prefetch"] = json!("next");
    msg.as_object_mut().unwrap().remove("session");
    let no_session = open(&script, root.path(), msg)?;
    assert_eq!(
        script
            .resolve_gallery_page(&no_session, 380, Prefetch, Arc::default())?
            .url()
            .path(),
        "/books/prefetch"
    );
    assert!(
        script
            .resolve_gallery_page(&no_session, 9, Visible, Arc::default())?
            .headers()["cookie"]
            .is_sensitive()
    );
    let other = Catalog::discover(&[root.path().to_owned()], &[]);
    assert_eq!(
        other.installed[0].script().unwrap().resolve_gallery_page(
            &spec,
            380,
            Visible,
            Arc::default()
        ),
        Err(InvalidRequest)
    );
    script.run(
        "logout",
        Context {
            plugin_data_dir: spec.root.clone(),
            ..Default::default()
        },
    )?;
    assert!(!spec.is_current() && no_session.is_current());
    assert_eq!(resolve(380, Visible), Err(Cancelled));
    let client = GalleryClient::default();
    let failure = client
        .download(&image.image, io::sink(), || true)
        .unwrap_err();
    assert_eq!(failure.downcast_ref::<GalleryError>(), Some(&Cancelled));
    assert!(client.0.get().is_none());
    catalog.installed[0].unload();
    assert!(!no_session.is_current());
    assert_eq!(
        script.resolve_gallery_page(&no_session, 380, Visible, Arc::default()),
        Err(Cancelled)
    );
    Ok(())
}

#[test]
fn session_snapshot_rechecks_path_and_never_reacquires_cookie_after_cross_origin_redirect()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let catalog = package(dir.path())?;
    let script = catalog.installed[0].script().unwrap();
    let root = dir.path().join("storage").display().to_string();
    let url = Url::parse("https://cdn.test/books/page")?;
    let checkpoint = script.session_checkpoint();
    let login = script.run("open",Context {plugin_data_dir:root.clone(), view_id:"login".into(),
        message:json!({"action":"web_login","session":"forum","url":url.as_str(),"cookie_url":url.as_str(),
            "allowed_origins":["https://cdn.test"], "required_cookies":["site","book"]}),..Default::default()})?;
    let [Action::WebLogin(login)] = login.as_slice() else {
        panic!()
    };
    let lease = script.prepare_login(&root, login, &checkpoint, None)?;
    let cookies = [("site", "/"), ("book", "/books")].map(|(name, path)| crate::LoginCookie {
        name: name.into(),
        path: path.into(),
        value: "ok".into(),
        domain: "cdn.test".into(),
        secure: true,
        http_only: true,
        same_site: None,
        expires_at: None,
    });
    assert_eq!(
        lease.commit_login(
            &cookies,
            Instant::now() + Duration::from_secs(10),
            &AtomicBool::default()
        ),
        crate::LoginCommitOutcome::Committed
    );
    let spec = open(script, dir.path(), action())?;
    let page = script.resolve_gallery_page(&spec, 380, Visible, Arc::default())?;
    let mut step = 0;
    fetch(
        &page.image,
        io::sink(),
        || true,
        |_, fields, _| {
            let next = match step {
                0 => {
                    let cookie = &fields["cookie"];
                    assert!(cookie.is_sensitive() && cookie.to_str()?.contains("book=ok"));
                    "/other"
                }
                1 => {
                    assert_eq!(fields["cookie"], "site=ok");
                    "https://another.test/books/page"
                }
                2 => {
                    assert!(fields.is_empty());
                    url.as_str()
                }
                _ => {
                    assert!(fields.is_empty());
                    return Ok(Response::new(Body::builder().data("image")));
                }
            };
            step += 1;
            Ok(Response::builder()
                .status(302)
                .header("Location", next)
                .body(Body::builder().data(""))?)
        },
    )?;
    assert_eq!(step, 3);
    Ok(())
}

#[test]
fn http_failures_expose_only_status_and_retry_delay() -> Result<()> {
    let image = RemoteImage::new("https://cdn.test/page?secret")?;
    for status in [401, 403, 429, 503] {
        let err = fetch(
            &image,
            io::sink(),
            || true,
            |_, _, _| {
                Ok(Response::builder()
                    .status(status)
                    .header("Retry-After", "3")
                    .header("set-cookie", "secret")
                    .body(Body::builder().data("secret"))?)
            },
        )
        .unwrap_err();
        assert_eq!(
            err.downcast_ref::<GalleryError>(),
            Some(&Http {
                status,
                retry_after_ms: Some(3000)
            })
        );
        assert!(!format!("{err:#}").contains("secret"));
    }
    Ok(())
}
