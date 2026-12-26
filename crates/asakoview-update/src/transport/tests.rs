use super::*;
use crate::publish;

#[test]
fn route_order_and_cancel() {
    let mut routes = Vec::new();
    let _ = Source::Auto.try_routes::<()>(|s| {
        routes.push(s.to_owned());
        anyhow::bail!("测试断线")
    });
    assert_eq!(routes, ["https://gh-proxy.org/", ""]);
    for (source, expected) in [
        (Source::GitHub, ""),
        (Source::Mirror, "https://gh-proxy.org/"),
        (Source::Auto, "https://gh-proxy.org/"),
    ] {
        let mut seen = Vec::new();
        let _ = source.try_routes::<()>(|s| {
            seen.push(s.to_owned());
            Err(Cancelled.into())
        });
        assert_eq!(seen, [expected]);
    }
}

#[test]
fn invalid_key_and_ambiguous_versions_are_rejected() {
    let signed = br#"{"payload":"{}","signature":"00"}"#;
    assert!(
        manifest(signed, Some("abc0"))
            .unwrap_err()
            .to_string()
            .contains("签名")
    );
    for s in ["v1.2.3", "1.2", "1.2.3-rc1", "1.2.3+build", "../1.2.3"] {
        assert!(version(s).is_err());
    }
}

#[test]
fn checked_stream_does_not_accept_corruption_or_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dest = dir.path().join("item");
    let blob = Blob::read(b"safe");
    for invalid in ["bad!", "sa", "safee"] {
        assert!(receive(invalid.as_bytes(), &dest, &blob, &mut |_, _| true).is_err());
    }
    assert!(
        receive(&b"safe"[..], &dest, &blob, &mut |_, _| false)
            .unwrap_err()
            .is::<Cancelled>()
    );
    Ok(())
}

#[test]
fn binary_delta_and_full_converge_and_preserve_user_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let next = tempfile::tempdir()?;
    let out = tempfile::tempdir()?;
    fs::write(root.join("user.toml"), "keep")?;
    // 类似真实发行包：大多数代码保持不变，只有 EXE 中间一段变更，PDFium 原样复用。
    let mut data = (0..1024)
        .flat_map(|i: u64| i.wrapping_mul(0xd4791f37).to_le_bytes())
        .collect::<Vec<u8>>();
    for name in FILES {
        fs::write(root.join(name), &data)?;
        fs::write(next.path().join(name), &data)?;
    }
    data.splice(112..149, "新增功能".bytes());
    fs::write(next.path().join(EXE), &data)?;
    let baseline = publish::pack(root, out.path(), "1.0.0", None)?;
    let m = publish::pack(next.path(), out.path(), "1.0.1", Some((baseline, root)))?;
    assert!(offer(m.clone(), vec![], Source::Auto, root, "1.0.1")?.is_none());
    let update = offer(m.clone(), vec![], Source::Auto, root, "1.0.0")?.unwrap();
    assert!(update.patch_size.unwrap() < update.full_size);
    for full in [false, true] {
        let ready = prepare(&update, full, root, root, false, |name, blob, dest| {
            let stream = File::open(out.path().join(name))?;
            receive(stream, dest, blob, &mut |_, _| true)
        })?;
        assert!(!ready.can_install);
        assert_eq!(fs::read(ready.path.join(EXE))?, data);
        assert_eq!(
            fs::read(ready.path.join("pdfium.dll"))?,
            fs::read(root.join("pdfium.dll"))?
        );
    }
    fs::write(root.join(EXE), "changed")?;
    let offer = offer(m, vec![], Source::Auto, root, "1.0.0")?.unwrap();
    assert!(offer.patch_size.is_none());
    assert_eq!(fs::read_to_string(root.join("user.toml"))?, "keep");
    Ok(())
}

#[test]
#[ignore = "可选：直接检查编译时配置的公开仓，绝不下载或安装"]
fn public_metadata() -> Result<()> {
    match check(Source::Auto) {
        Err(e) if e.downcast_ref::<FetchIssue>() == Some(&FetchIssue::NoRelease) => println!("{e}"),
        other => println!("新版：{:?}", other?.map(|o| o.version)),
    }
    Ok(())
}

#[test]
fn http_errors_keep_status_and_category() {
    for (code, expected) in [
        (404, FetchIssue::NoRelease),
        (403, FetchIssue::RateLimited),
        (429, FetchIssue::RateLimited),
        (503, FetchIssue::Network),
    ] {
        let e = fetch_issue(ureq::Error::StatusCode(code), true);
        assert_eq!(e.downcast_ref::<FetchIssue>(), Some(&expected));
        assert!(e.is::<ureq::Error>());
    }
}
