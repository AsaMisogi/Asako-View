use super::LoginCommitOutcome::*;
use super::*;
use std::{thread, time::Duration};

fn spec() -> WebLoginSpec {
    WebLoginSpec::parse(
        rhai::serde::to_dynamic(serde_json::json!({
            "url":"https://forum.test/login", "cookie_url":"https://forum.test/books/start",
            "allowed_origins":["https://forum.test","https://test"], "session":"forum",
            "required_cookies":["ipb_member_id","ipb_pass_hash"]
        }))
        .unwrap()
        .cast(),
    )
    .unwrap()
}

fn batch() -> [LoginCookie; 2] {
    [("ipb_member_id", "17"), ("ipb_pass_hash", "synthetic-key")].map(|(name, value)| LoginCookie {
        name: name.into(),
        value: value.into(),
        domain: ".forum.test".into(),
        path: "/books".into(),
        secure: true,
        http_only: true,
        same_site: Some(LoginSameSite::Strict),
        expires_at: None,
    })
}

fn commit(lease: &LoginLease, items: &[LoginCookie]) -> LoginCommitOutcome {
    lease.commit_login(
        items,
        Instant::now() + Duration::from_secs(30),
        &AtomicBool::default(),
    )
}

fn sent(value: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::SET_COOKIE, HeaderValue::from_str(value).unwrap());
    h
}

#[test]
fn polling_never_assembles_partial_invalid_or_ambiguous_credentials() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    let lease = bank.prepare_login(&root, &spec(), &bank.checkpoint(), None)?;
    let items = batch();
    assert!(lease.accepts(&items));
    assert!(!lease.accepts(&items[..1]) && !lease.accepts(&items[1..]));
    let mut dup = items.clone();
    dup[1].name = dup[0].name.clone();
    dup[1].path = "/".into();
    assert!(!lease.accepts(&dup));
    for value in ["", "0", "000", "-1", "+1", "1.5", "1 ", "١", "deleteD"] {
        let mut bad = batch();
        bad[0].value = value.into();
        assert!(!lease.accepts(&bad));
    }
    for value in [
        "",
        "Deleted",
        "null",
        "expired",
        "x,y",
        "x=42; other=1",
        "a\nb",
        r#"bad""#,
        "a\\b",
        &"X".repeat(4096),
    ] {
        let mut bad = batch();
        bad[1].value = value.into();
        assert!(!lease.accepts(&bad));
    }
    for change in [
        |c: &mut LoginCookie| c.expires_at = Some(1),
        |c: &mut LoginCookie| c.expires_at = Some(i64::MAX),
        |c: &mut LoginCookie| c.domain = "else.test".into(),
        |c: &mut LoginCookie| c.path = "/book".into(),
        |c: &mut LoginCookie| c.path = "x; Path=/".into(),
        |c: &mut LoginCookie| c.name = "clearance".into(),
    ] {
        let mut bad = batch();
        change(&mut bad[1]);
        assert!(!lease.accepts(&bad));
    }
    for seconds in [f64::NAN, f64::INFINITY, -1.0, 1.0, f64::MAX] {
        assert!(LoginCookie::persistent_expiry(seconds).is_err());
    }
    assert!(!format!("{items:?}").contains("synthetic"));
    assert_eq!(commit(&lease, &items[..1]), Failed);
    assert_eq!(bank.cookie("forum", &root, spec().cookie_url())?, "");
    Ok(())
}

#[test]
fn atomic_switch_renews_epoch_rejects_old_http_preserves_unrelated_fields() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    let spec = spec();
    let url = spec.cookie_url();
    let begin = |uri: &Url| bank.begin("forum", &root, uri, &mut HeaderMap::new());
    let other = Url::parse("https://forum.test:444/books/start")?;
    begin(&other)?.finish(&sent("other=keep"))?;
    begin(url)?.finish(&sent("ipb_member_id=8; Path=/"))?;
    begin(url)?.finish(&sent("unrelated=keep; Path=/books"))?;
    let stale_request = begin(url)?;
    let epoch = bank.epoch("forum", &root)?;
    let lease = bank.prepare_login(&root, &spec, &bank.checkpoint(), None)?;
    assert!(
        bank.prepare_login(&root, &spec, &bank.checkpoint(), None)
            .is_err()
    );
    assert_eq!(commit(&lease, &batch()), Committed);
    assert_eq!(commit(&lease, &batch()), Stale);
    assert!(!epoch.is_current() && !lease.is_current());
    stale_request.finish(&sent("ipb_member_id=999; Path=/books"))?;
    let header = bank.cookie("forum", &root, url)?;
    assert!(header.contains("ipb_member_id=17") && header.contains("unrelated=keep"));
    assert_eq!(header.matches("ipb_member_id=").count(), 1);
    assert_eq!(bank.cookie("forum", &root, &other)?, "other=keep");
    for raw in [
        "https://forum.test/",
        "https://sub.forum.test/books",
        "https://test/books",
    ] {
        assert_eq!(bank.cookie("forum", &root, &Url::parse(raw)?)?, "");
    }
    assert!(!session_path("forum", &root)?.exists());
    Ok(())
}

#[test]
fn clear_before_reservation_while_waiting_and_on_delete_failure_all_revoke() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    let spec = spec();
    let checkpoint = bank.checkpoint();
    bank.clear("forum", &root)?;
    assert!(bank.prepare_login(&root, &spec, &checkpoint, None).is_err());
    assert!(
        bank.prepare_login(&root, &spec, &Sessions::default().checkpoint(), None)
            .is_err()
    );
    for delete_fails in [false, true] {
        let checkpoint = bank.checkpoint();
        bank.clear("different", &root)?;
        let epoch = bank.epoch("forum", &root)?;
        let wakes = Arc::new(AtomicU64::new(0));
        let counter = wakes.clone();
        let lease = bank.prepare_login(
            &root,
            &spec,
            &checkpoint,
            Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            })),
        )?;
        if delete_fails {
            fs::create_dir(session_path("forum", &root)?)?;
        }
        let old = bank.clone();
        let dir = root.clone();
        assert_eq!(
            thread::spawn(move || old.clear("forum", &dir))
                .join()
                .unwrap()
                .is_err(),
            delete_fails
        );
        assert!(!epoch.is_current());
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(commit(&lease, &batch()), Stale);
        assert!(bank.cookie("forum", &root, spec.cookie_url())?.is_empty());
    }
    Ok(())
}

#[test]
fn cancelled_timed_out_replaced_or_retired_requests_cannot_publish() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    let spec = spec();
    let prepare = || bank.prepare_login(&root, &spec, &bank.checkpoint(), None);
    let lease = prepare()?;
    assert!(lease.cancel());
    let next = prepare()?;
    assert_eq!(commit(&lease, &batch()), Stale);
    assert_eq!(
        next.commit_login(&batch(), Instant::now(), &AtomicBool::default()),
        Stale
    );
    assert_eq!(
        prepare()?.commit_login(
            &batch(),
            Instant::now() + Duration::from_secs(10),
            &AtomicBool::new(true)
        ),
        Stale
    );
    let before = bank.checkpoint();
    let lease = prepare()?;
    bank.begin("forum", &root, spec.cookie_url(), &mut HeaderMap::new())?
        .finish(&sent("new=account"))?;
    assert!(bank.prepare_login(&root, &spec, &before, None).is_err());
    assert_eq!(commit(&lease, &batch()), Stale);
    assert_eq!(
        bank.cookie("forum", &root, spec.cookie_url())?,
        "new=account"
    );
    let lease = prepare()?;
    bank.retire();
    assert_eq!(commit(&lease, &batch()), Stale);
    assert!(prepare().is_err() && bank.clear("forum", &root).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn logout_or_cancellation_during_staging_never_publishes_a_late_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    for logout in [true, false] {
        let lease = bank.prepare_login(&root, &spec(), &bank.checkpoint(), None)?;
        let old = lease.clone();
        let (ready, wait) = std::sync::mpsc::channel();
        let (resume, paused) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let mut items = batch();
            items[0].expires_at = Some(OffsetDateTime::now_utc().unix_timestamp() + 3600);
            old.commit_with(
                &items,
                Instant::now() + Duration::from_secs(15),
                &AtomicBool::default(),
                |path, bytes| {
                    let candidate = stage(path, bytes)?;
                    ready.send(())?;
                    paused.recv_timeout(Duration::from_secs(10))?;
                    Ok(candidate)
                },
            )
        });
        wait.recv_timeout(Duration::from_secs(10))?;
        assert!(!session_path("forum", &root)?.exists());
        if logout {
            bank.clear("forum", &root)?;
        } else {
            assert!(lease.cancel());
        }
        // 在旧任务恢复前先允许新请求登录；过期提交既不能覆盖新账号，也不能删掉它。
        let fresh = bank.prepare_login(&root, &spec(), &bank.checkpoint(), None)?;
        let mut items = batch();
        items[0].value = "88".into();
        assert_eq!(commit(&fresh, &items), Committed);
        resume.send(())?;
        assert_eq!(worker.join().unwrap(), Stale);
        assert!(
            bank.cookie("forum", &root, spec().cookie_url())?
                .contains("ipb_member_id=88")
        );
        assert_eq!(fs::read_dir(&root)?.count(), 0);
        bank.clear("forum", &root)?;
    }
    Ok(())
}

#[test]
fn http_credential_replacement_revokes_gallery_but_unrelated_fields_do_not() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().display().to_string();
    let bank = Sessions::default();
    let spec = spec();
    let lease = bank.prepare_login(&root, &spec, &bank.checkpoint(), None)?;
    assert_eq!(commit(&lease, &batch()), Committed);
    let epoch = bank.epoch("forum", &root)?;
    let begin = || bank.begin("forum", &root, spec.cookie_url(), &mut HeaderMap::new());
    begin()?.finish(&sent("language=zh; Path=/"))?;
    assert!(epoch.is_current());
    let old = begin()?;
    begin()?.finish(&sent("ipb_member_id=98; Path=/books"))?;
    assert!(!epoch.is_current());
    old.finish(&sent("ipb_member_id=3; Path=/books"))?;
    assert!(
        bank.cookie("forum", &root, spec.cookie_url())?
            .contains("ipb_member_id=98")
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn dpapi_roundtrip_preserves_attributes_and_publish_failure_keeps_old_credentials() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data").display().to_string();
    let path = session_path("forum", &root)?;
    let bank = Sessions::default();
    let spec = spec();
    let prepare = || bank.prepare_login(&root, &spec, &bank.checkpoint(), None);
    let mut items = batch();
    let expiry = OffsetDateTime::now_utc().unix_timestamp() + 3600;
    items[1].expires_at = Some(LoginCookie::persistent_expiry(expiry as f64 + 0.9)?);
    assert_eq!(commit(&prepare()?, &items), Committed);
    let sealed = fs::read(&path)?;
    assert!(!String::from_utf8_lossy(&sealed).contains("synthetic-key"));
    let url = spec.cookie_url();
    let restarted = Sessions::default();
    assert_eq!(
        restarted.cookie("forum", &root, url)?,
        "ipb_pass_hash=synthetic-key"
    );
    let stores = load(&path)?;
    let raw = stores[&url.origin().ascii_serialization()].matches(url)[0];
    assert!(matches!(raw.domain, CookieDomain::HostOnly(_)));
    assert_eq!(raw.secure(), Some(true));
    assert_eq!(raw.http_only(), Some(true));
    assert_eq!(raw.same_site().unwrap().to_string(), "Strict");
    assert_eq!(raw.expires_datetime().unwrap().unix_timestamp(), expiry);
    let old = bank.cookie("forum", &root, url)?;
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)?;
    items[0].expires_at = Some(expiry);
    items[0].value = "99".into();
    assert_eq!(commit(&prepare()?, &items), Failed);
    drop(locked);
    assert_eq!(bank.cookie("forum", &root, url)?, old);
    assert_eq!(fs::read(&path)?, sealed);
    assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
    assert_eq!(commit(&prepare()?, &items), Committed);
    assert!(
        Sessions::default()
            .cookie("forum", &root, url)?
            .contains("ipb_member_id=99")
    );
    assert_eq!(commit(&prepare()?, &batch()), Committed);
    assert!(!path.exists());
    Ok(())
}
