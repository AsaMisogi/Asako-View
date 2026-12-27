use super::*;
use crate::{Context, Script};
use serde_json::json;
use std::{cell::Cell, io};
mod dynamic;

#[test]
fn script_keeps_order_signed_query_and_per_page_credentials() -> Result<()> {
    let script = Script::compile(
        r#"
        fn open(ctx) {
            let src = "https://cdn.invalid/image?id=9&sign=t%2Bsecret%2F%3D";
            #{
                action: "open_gallery", title: "第七话", page: 3, proxy: "http://proxy.invalid:8080",
                headers: #{Referer: "https://reader.invalid/", "User-Agent": "viewer"},
                paths: [src, "C:\\封面.png", #{
                    url: src, headers: #{referer: "https://reader.invalid/7", Cookie: "sid=secret"}
                }, src]
            }
        }"#,
        &[],
    )?;
    let actions = script.run("open", Context::default())?;
    let [Action::OpenOnlineGallery(g)] = actions.as_slice() else {
        panic!("应返回在线图集");
    };
    assert_eq!(g.title.as_deref(), Some("第七话"));
    assert_eq!(g.page, 3);
    let [
        GalleryPage::Remote(first),
        GalleryPage::Local(file),
        GalleryPage::Remote(third),
        last,
    ] = g.pages.as_slice()
    else {
        panic!("图集顺序不正确");
    };
    assert_eq!(file, r"C:\封面.png");
    assert_eq!(first.url.query(), Some("id=9&sign=t%2Bsecret%2F%3D"));
    assert_eq!(last, &g.pages[0]);
    assert!(matches!(&first.route, Route::Proxy(p) if p.port() == 8080));
    assert_eq!(first.route, third.route);
    assert_ne!(first, third);
    assert_eq!(first.headers["referer"], "https://reader.invalid/");
    assert!(!first.headers.contains_key("cookie"));
    assert_eq!(third.headers["referer"], "https://reader.invalid/7");
    assert_eq!(third.headers["user-agent"], "viewer");
    assert_eq!(third.headers["cookie"], "sid=secret");
    assert!(third.headers["cookie"].is_sensitive());
    let debug = format!("{actions:?}");
    assert!(!debug.contains("secret") && !debug.contains(".invalid"));
    Ok(())
}

#[test]
fn unsafe_metadata_is_rejected_without_echoing_secrets() -> Result<()> {
    let script = Script::compile("fn open(ctx) { ctx.message }", &[])?;
    let url = "https://cdn.invalid/?secret";
    for mut message in [
        json!({"paths":["http://cdn.invalid/?secret"]}),
        json!({"paths":["https://secret@cdn.invalid/"]}),
        json!({"paths":["https:///cdn.invalid/secret"]}),
        json!({"paths":[url],"proxy":"http://secret@proxy.invalid/"}),
        json!({"paths":["file:///secret"]}),
        json!({"paths":["data:image/png;secret"]}),
        json!({"paths":[url], "headers":{"Authorization":"Bearer secret"}}),
        json!({"paths":[url], "headers":{"cookie":"secret"}}),
        json!({"paths":[url], "headers":{"Accept":"secret", "accept":"secret"}}),
        json!({"paths":[{"url":url, "headers":{"Host":"secret"}}]}),
        json!({"paths":[{"url":url, "headers":{"Referer":"secret\r\nOther: value"}}]}),
        json!({"paths":[{"url":url, "headers":{"Cookie":32}}]}),
        json!({"paths":[url],"title":"x".repeat(257)}),
    ] {
        message["action"] = json!("open_gallery");
        let err = script
            .run(
                "open",
                Context {
                    message,
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(!format!("{err:#}").contains("secret"));
    }
    assert!(script.logs().is_empty());
    Ok(())
}

#[test]
fn redirect_drops_sensitive_headers_permanently_on_origin_change() -> Result<()> {
    let mut image = RemoteImage::new("https://cdn.invalid/dir/page?secret")?;
    Arc::make_mut(&mut image.headers).insert(
        "authorization".into(),
        HeaderValue::from_static("Bearer secret"),
    );
    let mut output = Vec::new();
    let mut step = 0;
    let size = fetch(
        &image,
        &mut output,
        || true,
        |url, fields, _| {
            let dest = match step {
                0 => "next",
                1 => {
                    assert_eq!(url.as_str(), "https://cdn.invalid/dir/next");
                    "https://cdn.invalid:8443/next"
                }
                2 => "https://cdn.invalid/final",
                _ => {
                    assert!(fields.is_empty());
                    return Ok(Response::new(Body::builder().data("image")));
                }
            };
            assert_eq!(fields.contains_key("authorization"), step < 2);
            step += 1;
            Ok(Response::builder()
                .status(302)
                .header("Location", dest)
                .body(Body::builder().data(""))?)
        },
    )?;
    assert_eq!((step, size), (3, 5));
    assert_eq!(output, b"image");
    Ok(())
}

#[test]
fn rejects_downgrades_loops_partial_oversized_and_html_responses() -> Result<()> {
    let image = RemoteImage::new("https://cdn.invalid/page?secret")?;
    for location in ["http://cdn.invalid/secret", "/loop"] {
        let mut calls = 0;
        let err = fetch(
            &image,
            io::sink(),
            || true,
            |_, _, _| {
                calls += 1;
                Ok(Response::builder()
                    .status(307)
                    .header("Location", location)
                    .body(Body::builder().data(""))?)
            },
        )
        .unwrap_err();
        assert_eq!(
            calls,
            if location.starts_with('/') {
                MAX_REDIRECTS + 1
            } else {
                1
            }
        );
        assert!(!format!("{err:#}").contains("secret"));
    }
    for (status, body) in [
        (206, Body::builder().data("partial")),
        (403, Body::builder().data("private")),
        (200, Body::builder().limit(LIMIT + 1).data("large")),
        (
            200,
            Body::builder()
                .mime_type("text/html")
                .data("<!doctype html>"),
        ),
        (200, Body::builder().data("")),
    ] {
        let mut output = Vec::new();
        let mut body = Some(body);
        fetch(
            &image,
            &mut output,
            || true,
            |_, _, _| {
                Ok(Response::builder()
                    .status(status)
                    .body(body.take().unwrap())?)
            },
        )
        .unwrap_err();
        assert!(output.is_empty());
    }
    Ok(())
}

#[test]
fn cancellation_prevents_startup_and_stops_streaming() -> Result<()> {
    let image = RemoteImage::new("https://cdn.invalid/page")?;
    let client = GalleryClient::default();
    client.download(&image, io::sink(), || false).unwrap_err();
    assert!(client.0.get().is_none());
    let checks = Cell::new(0);
    let mut output = Vec::new();
    fetch(
        &image,
        &mut output,
        || {
            checks.set(checks.get() + 1);
            checks.get() <= 3
        },
        |_, _, _| Ok(Response::new(Body::builder().reader(io::repeat(7)))),
    )
    .unwrap_err();
    assert_eq!(output.len(), 32 << 10);
    Ok(())
}
