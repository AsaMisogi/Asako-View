use super::*;
use serde_json::{Value, json};

fn example() -> Value {
    json!({"action":"web_login",
        "url":"https://forums.e-hentai.org/index.php?act=Login&CODE=00",
        "session":"forum", "cookie_url":"https://forums.e-hentai.org/index.php",
        "required_cookies":["ipb_member_id","ipb_pass_hash"],
        "allowed_origins":["https://forums.e-hentai.org","https://e-hentai.org"]})
}

fn parse(m: Value) -> Result<WebLoginSpec> {
    WebLoginSpec::parse(rhai::serde::to_dynamic(m)?.cast())
}

#[test]
fn login_has_exact_origins_redacted_debug_and_case_sensitive_names() -> Result<()> {
    let mut v = example();
    v["proxy"] = json!("https://secret.test");
    v["allowed_origins"] = json!([
        "HTTPS://FORUMS.e-hentai.org:443/",
        "https://[::1]:8888",
        "https://bücher.test/"
    ]);
    v["required_cookies"] = json!(["A", "a", "!#$%&'+-.^_|~", "b".repeat(128)]);
    v["session"] = json!("a_B-".repeat(8));
    let spec = parse(v)?;
    assert_eq!(spec.allowed_origins()[0], "https://forums.e-hentai.org");
    assert_eq!(spec.url().query(), Some("act=Login&CODE=00"));
    assert_eq!(spec.cookie_url().path(), "/index.php");
    for url in [
        "https://[0:0:0:0:0:0:0:1]:8888/x",
        "https://xn--bcher-kva.test/",
        "https://forums.e-hentai.org:443/a?key=1#x",
    ] {
        assert!(spec.allows_navigation(url));
    }
    for url in [
        "https://forums.e-hentai.org.secret",
        "https://forums.e-hentai.org:444/",
        "https://[::1]",
        "https://@forums.e-hentai.org/",
        "http://forums.e-hentai.org/",
    ] {
        assert!(!spec.allows_navigation(url));
    }
    assert_eq!(
        format!("{:?}", Action::WebLogin(spec)),
        "WebLogin(WebLoginSpec(<redacted>))"
    );
    Ok(())
}

#[test]
fn rejects_repaired_urls_ambiguous_lists_credentials_and_unknown_fields() {
    let reject = |field: &str, value: Value| {
        let mut v = example();
        v[field] = value;
        assert!(!format!("{:#}", parse(v).unwrap_err()).contains("secret"));
    };
    for field in [
        "url",
        "cookie_url",
        "session",
        "required_cookies",
        "allowed_origins",
        "proxy",
        "unknown",
    ] {
        reject(field, json!(7));
        let mut v = example();
        v.as_object_mut().unwrap().remove(field);
        if field != "proxy" && field != "unknown" {
            assert!(parse(v).is_err());
        }
    }
    for bad in [
        "",
        " /",
        "http://forums.e-hentai.org",
        "https://forums.e-hentai.org:",
        "https:///",
        "https:///forums.e-hentai.org",
        "https://forums.e-hentai.org:0",
        "https://forums.e-hentai.org:65536",
        "https://@forums.e-hentai.org",
        "https://secret:@forums.e-hentai.org",
        "https://forums.e-hentai.org/?\n",
        "https://forums.e-hentai.org\\secret",
        "https://forums.e-hentai.org/*",
        "https://e-hentai.org",
        "https://forums.e-hentai.org:444",
        "https://forums.e-hentai.org/a b",
    ] {
        for k in ["url", "cookie_url"] {
            reject(k, json!(bad));
        }
    }
    for bad in [
        "https://asako.invalid",
        "https://a.asako.invalid.",
        "https://%61sako.invalid",
        "https://*.secret",
        "https://%2a.secret",
        "https://site.test/..",
        "https://site.test/a",
        "https://site.test#",
        "https://site.test?",
        "https://site.test//",
        "https://@secret",
        "https://FORUMS.e-hentai.org:443/",
    ] {
        reject(
            "allowed_origins",
            json!(["https://forums.e-hentai.org", bad]),
        );
    }
    reject("allowed_origins", json!(["https://other.test"]));
    reject(
        "allowed_origins",
        json!([
            "https://forums.e-hentai.org",
            "https://bücher.test",
            "https://xn--bcher-kva.test"
        ]),
    );
    for field in ["required_cookies", "allowed_origins"] {
        for value in [json!([]), json!([1]), json!([""]), json!(["a", "a"])] {
            reject(field, value);
        }
    }
    let mut origins = vec![String::from("https://forums.e-hentai.org")];
    origins.extend((0..16).map(|i| format!("https://site{i}.test")));
    reject("allowed_origins", json!(origins));
    reject(
        "required_cookies",
        json!((0..17).map(|i| format!("a{i}")).collect::<Vec<_>>()),
    );
    for name in [
        "*",
        "sec*ret",
        "x y",
        "a,b",
        "a:b",
        "m=x",
        "x;y",
        "账户",
        "x\n",
        &"a".repeat(129),
    ] {
        reject("required_cookies", json!([name]));
    }
    for session in ["", ".", "../bad", "name:", "x y", "中文", &"a".repeat(33)] {
        reject("session", json!(session));
    }
    reject("proxy", json!("https://secret:pass@proxy.test"));
}

#[test]
fn login_is_only_an_authorized_view_result_never_a_partial_action_list() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("plugin");
    fs::create_dir(&dir)?;
    fs::write(dir.join("index.html"), "")?;
    fs::write(
        dir.join("plugin.toml"),
        "api=2\nid='login'\nname='test'\nversion='1'\n[[views]]\nid='main'\ntitle='main'\npage='index.html'\nhandler='handle'",
    )?;
    fs::write(
        dir.join("main.rhai"),
        r#"
        fn handle(ctx){ctx.message}
        fn other(ctx){ctx.message}
        fn status(ctx){
            let cookies = https_session_cookie("forum", "https://forums.e-hentai.org/index.php");
            #{action:"reply", data:cookies.contains("ipb_member_id=14") && cookies.contains("ipb_pass_hash=")}
        }
        fn clear(ctx){https_session_clear("forum")}
        "#,
    )?;
    let catalog = Catalog::discover(&[root.path().to_owned()], &[]);
    let script = catalog.installed[0].script().unwrap();
    let storage = root.path().join("data").display().to_string();
    let ctx = |message| Context {
        message,
        view_id: "main".into(),
        plugin_data_dir: storage.clone(),
        ..Default::default()
    };
    for other in [
        json!({"action":"log","message":"secret"}),
        example(),
        json!({"action":"reply","data":true}),
        json!({"action":"secret"}),
    ] {
        for v in [json!([example(), other]), json!([other, example()])] {
            let e = script.run("handle", ctx(v)).unwrap_err();
            assert!(e.to_string().contains("唯一"));
            assert!(!e.to_string().contains("secret"));
        }
    }
    assert!(script.logs().is_empty());
    assert!(script.run("other", ctx(example())).is_err());
    assert!(
        script
            .run(
                "handle",
                Context {
                    view_id: String::new(),
                    ..ctx(example())
                }
            )
            .is_err()
    );
    assert!(
        script
            .run(
                "handle",
                Context {
                    plugin_data_dir: String::new(),
                    ..ctx(example())
                }
            )
            .is_err()
    );
    let checkpoint = script.session_checkpoint();
    let out = script.run("handle", ctx(example()))?;
    assert_eq!(out, script.run("handle", ctx(json!([example()])))?);
    let [Action::WebLogin(spec)] = out.as_slice() else {
        panic!()
    };
    assert!(
        script
            .prepare_login(&format!("{storage}-other"), spec, &checkpoint, None)
            .is_err()
    );
    let lease = script.prepare_login(&storage, spec, &checkpoint, None)?;
    let cookies = [("ipb_member_id", "14"), ("ipb_pass_hash", "test")].map(|(name, value)| {
        crate::LoginCookie {
            name: name.into(),
            value: value.into(),
            domain: "forums.e-hentai.org".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires_at: None,
        }
    });
    assert_eq!(
        lease.commit_login(
            &cookies,
            Instant::now() + Duration::from_secs(30),
            &AtomicBool::default()
        ),
        crate::LoginCommitOutcome::Committed
    );
    let status = || script.run("status", ctx(Value::Null));
    assert_eq!(status()?, [Action::Reply(json!(true))]);
    script.run("clear", ctx(Value::Null))?;
    assert_eq!(status()?, [Action::Reply(json!(false))]);
    let current = script.prepare_login(&storage, spec, &script.session_checkpoint(), None)?;
    let old = script.clone();
    let fresh = Catalog::discover(&[root.path().to_owned()], &[]);
    let replacement = fresh.installed[0].script().unwrap();
    assert!(
        replacement
            .prepare_login(&storage, spec, &replacement.session_checkpoint(), None)
            .is_err()
    );
    drop(catalog);
    assert!(!current.is_current());
    assert!(old.run("handle", ctx(example())).is_err());
    assert_eq!(
        current.commit_login(
            &cookies,
            Instant::now() + Duration::from_secs(30),
            &AtomicBool::default()
        ),
        crate::LoginCommitOutcome::Stale
    );
    Ok(())
}
