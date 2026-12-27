//! 可信 Rhai 后端的 HTTPS API 与下载。请求和响应均留在脚本线程，页面只收到插件主动
//! 交给它的内容。连接池随插件卸载而释放，不保存请求头，不借用 WebView 的 Cookie。
use super::https::{self, ProxyPlan as Route, check};
use anyhow::{Context as _, Result, bail, ensure};
use rhai::{Dynamic, Engine, INT, Map};
use std::{
    io::{self, Write},
    path::Path,
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::Duration,
};
use ureq::{
    Agent, Body,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, header},
};
use url::{Url, form_urlencoded};

const REQUEST_LIMIT: usize = 1 << 20;
const MAX_MS: INT = 30_000;
const DOWNLOAD_MS: INT = 120_000;

/// 不接受控制连接、代理、路由或报文边界的头。HeaderName 已把大小写归一，
/// 所以同一个头不能通过不同拼写重复发送。自定义签名也可能含密钥，一律标为敏感。
fn allowed(name: &str) -> bool {
    matches!(
        name,
        "accept"
            | "accept-language"
            | "authorization"
            | "cookie"
            | "content-type"
            | "if-match"
            | "if-none-match"
            | "if-modified-since"
            | "if-unmodified-since"
            | "cache-control"
            | "user-agent"
            | "referer"
            | "origin"
            | "api-key"
            | "client-id"
    ) || (name.starts_with("x-")
        && ![
            "x-forwarded",
            "x-real-ip",
            "x-http-method",
            "x-method-override",
            "x-original-",
            "x-rewrite-",
            "x-proxy-",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix)))
}

fn headers(values: Map) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    let mut bytes = 0;
    for (name, value) in values {
        let value = value
            .into_immutable_string()
            .ok()
            .context("请求头的值必须是字符串")?;
        bytes += name.len() + value.len() + 4;
        ensure!(bytes <= 16 << 10, "请求头超过 16 KiB");
        let name = HeaderName::from_bytes(name.as_bytes()).context("请求头名称无效")?;
        ensure!(allowed(name.as_str()), "不支持该请求头");
        ensure!(!value.chars().any(char::is_control), "请求头不能含控制字符");
        let mut value = HeaderValue::from_bytes(value.as_bytes()).context("请求头的值无效")?;
        value.set_sensitive(true);
        ensure!(headers.insert(name, value).is_none(), "请求头重复");
    }
    // 与文本下载保持一致，不让压缩后的长度替代实际文本长度。
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    Ok(headers)
}

/// 边序列化边限制 JSON 和表单的大小；例如同一段文字转义后可能膨胀数倍，
/// 不能等复制出完整的请求体后才拒绝。
#[derive(Default)]
struct LimitedBody(Vec<u8>);
impl Write for LimitedBody {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > REQUEST_LIMIT - self.0.len() {
            return Err(io::Error::other("请求体超过 1 MiB"));
        }
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn form_body(fields: Map) -> Result<Vec<u8>> {
    let mut body = LimitedBody::default();
    for (name, value) in fields {
        let text = if value.is_int() || value.is_float() || value.is_bool() {
            value.to_string().into()
        } else {
            value
                .into_immutable_string()
                .ok()
                .context("表单值只能是字符串、数字或布尔值")?
        };
        if !body.0.is_empty() {
            body.write_all(b"&")?;
        }
        for encoded in form_urlencoded::byte_serialize(name.as_bytes())
            .chain(["="])
            .chain(form_urlencoded::byte_serialize(text.as_bytes()))
        {
            body.write_all(encoded.as_bytes())?;
        }
    }
    Ok(body.0)
}

enum RequestKind {
    Api,
    Download,
}

enum SessionMode {
    SendAndCapture(String),
    CaptureOnly(String),
}

struct Options {
    url: Url,
    session: Option<SessionMode>,
    route: Route,
    timeout: Duration,
}

fn prepare(mut args: Map, kind: RequestKind) -> Result<(Request<Vec<u8>>, Options)> {
    // 下载仍把 capture_session 当作未知参数拒绝，避免下载因 302 失败却已更新会话。
    let (max_ms, capture) = match kind {
        RequestKind::Api => (MAX_MS, args.remove("capture_session")),
        RequestKind::Download => (DOWNLOAD_MS, None),
    };
    let session = match (args.remove("session"), capture) {
        (Some(_), Some(_)) => bail!("session 和 capture_session 不可同时指定"),
        (Some(name), None) => Some(SessionMode::SendAndCapture(
            name.into_string().ok().context("session 必须是字符串")?,
        )),
        (None, Some(name)) => Some(SessionMode::CaptureOnly(
            name.into_string()
                .ok()
                .context("capture_session 必须是字符串")?,
        )),
        (None, None) => None,
    };
    let raw = args
        .remove("url")
        .and_then(|v| v.into_immutable_string().ok())
        .context("url 必须是完整的 HTTPS 地址")?;
    let url = https::address(&raw, None)?;
    let route = Route::from_dynamic(args.remove("proxy"))?;
    let method = args
        .remove("method")
        .unwrap_or_else(|| "GET".into())
        .into_string()
        .ok()
        .context("method 必须是字符串")?;
    let method = match method.to_ascii_uppercase().as_str() {
        "GET" => Method::GET,
        "HEAD" => Method::HEAD,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        _ => bail!("method 仅支持 GET、HEAD、POST、PUT、PATCH、DELETE"),
    };
    let ms = args
        .remove("timeout_ms")
        .unwrap_or_else(|| max_ms.into())
        .try_cast::<INT>()
        .filter(|n| (1..=max_ms).contains(n))
        .with_context(|| format!("timeout_ms 必须是 1 到 {max_ms} 的整数"))?;
    let mut headers = headers(match args.remove("headers") {
        None => Map::new(),
        Some(h) => h.try_cast::<Map>().context("headers 必须是键值表")?,
    })?;
    let payload = (
        args.remove("body"),
        args.remove("json"),
        args.remove("form"),
    );
    ensure!(
        !matches!(session, Some(SessionMode::SendAndCapture(_)))
            || !headers.contains_key(header::COOKIE),
        "session 和 Cookie 不可同时指定"
    );
    ensure!(args.is_empty(), "HTTPS 请求含未知参数");
    let body = match payload {
        (None, None, None) => Vec::new(),
        _ if matches!(method, Method::GET | Method::HEAD) => bail!("GET、HEAD 不接受请求体"),
        (Some(text), None, None) => {
            let text = text
                .into_immutable_string()
                .ok()
                .context("body 必须是字符串")?;
            ensure!(text.len() <= REQUEST_LIMIT, "请求体超过 1 MiB");
            text.into_owned().into_bytes()
        }
        (None, Some(json), None) => {
            let mut body = LimitedBody::default();
            serde_json::to_writer(&mut body, &json).context("json 无法序列化或超过 1 MiB")?;
            headers
                .entry(header::CONTENT_TYPE)
                .or_insert(HeaderValue::from_static("application/json"));
            body.0
        }
        (None, None, Some(form)) => {
            headers
                .entry(header::CONTENT_TYPE)
                .or_insert(HeaderValue::from_static(
                    "application/x-www-form-urlencoded",
                ));
            form_body(form.try_cast::<Map>().context("form 必须是键值表")?)?
        }
        _ => bail!("body、json、form 只能指定一个"),
    };
    let mut req = Request::builder()
        .method(method)
        .uri(url.as_str())
        .body(body)
        .context("HTTPS 地址无效")?;
    *req.headers_mut() = headers;
    Ok((
        req,
        Options {
            url,
            session,
            route,
            timeout: Duration::from_millis(ms as u64),
        },
    ))
}

/// Location 可以是相对路径。只解析唯一且有效的目标，不自动跟随，也不继承凭据；
/// 插件若要二次访问，应自行确认域名并显式构造新的请求。
fn redirect_url(headers: &HeaderMap, base: &Url) -> Option<String> {
    let mut locations = headers.get_all(header::LOCATION).iter();
    let location = locations.next()?.to_str().ok()?;
    if locations.next().is_some() {
        return None;
    }
    https::address(location, Some(base)).ok().map(String::from)
}

fn unpack(response: Response<Body>, base: &Url, head: bool, cancel: &AtomicBool) -> Result<Map> {
    check(cancel)?;
    let (parts, body) = response.into_parts();
    let status = parts.status.as_u16();
    // 返回小写头名，重复时取第一项。不要将会话 Cookie 自动转交给页面。
    let mut headers = Map::new();
    for name in parts.headers.keys() {
        if !matches!(
            name.as_str(),
            "set-cookie" | "authorization" | "proxy-authorization" | "cookie"
        ) && let Ok(value) = parts.headers[name].to_str()
        {
            headers.insert(name.as_str().into(), value.into());
        }
    }
    // HEAD/304 的 Content-Length 指的是对应 GET 的表示长度，并非此次传输的长度。
    let text = if head || matches!(status, 204 | 304) {
        String::new()
    } else {
        // 只隐藏底层 I/O 细节，保留超限、非 UTF-8、取消等可操作的错误。
        let read = https::text(body, cancel);
        check(cancel)?;
        match read {
            Err(e) if e.is::<io::Error>() => bail!("HTTPS 响应读取失败"),
            other => other?,
        }
    };
    Ok([
        ("status".into(), INT::from(status).into()),
        (
            "redirect_url".into(),
            redirect_url(&parts.headers, base)
                .unwrap_or_default()
                .into(),
        ),
        ("headers".into(), Dynamic::from_map(headers)),
        ("body".into(), text.into()),
    ]
    .into_iter()
    .collect())
}

fn send(
    pool: &OnceLock<Agent>,
    mut req: Request<Vec<u8>>,
    opts: &Options,
    cancel: &AtomicBool,
    net: &super::Network,
) -> Result<Response<Body>> {
    check(cancel)?;
    // 只收模式不接触请求头：手填 Cookie 原样发送，不与旧会话合并，也不作为响应保存。
    let ticket = match &opts.session {
        Some(SessionMode::SendAndCapture(name)) => {
            Some(
                net.sessions
                    .begin(name, &net.root, &opts.url, req.headers_mut())?,
            )
        }
        Some(SessionMode::CaptureOnly(name)) => {
            Some(net.sessions.capture(name, &net.root, &opts.url)?)
        }
        None => None,
    };
    check(cancel)?;
    let agent = pool.get_or_init(https::client);
    // 配置仅作用于本次请求。包括同站跳转在内，所有 3xx 均交给脚本判断，
    // 不会把 Authorization、Cookie 或自定义头悄悄转发给另一个地址。
    let config = agent
        .configure_request(req)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(opts.timeout));
    // 按次覆盖，不能让上次调用指定的代理影响下一个请求。ureq 以代理区分连接池键。
    let req = match &opts.route {
        Route::Default => config,
        Route::Direct => config.proxy(None),
        Route::Proxy(p) => config.proxy(Some(p.0.clone())),
    }
    .build();
    let result = if req.body().is_empty()
        && matches!(*req.method(), Method::GET | Method::HEAD | Method::DELETE)
    {
        agent.run(req.map(|_| ()))
    } else {
        agent.run(req)
    };
    check(cancel)?;
    // 不向脚本或控制台拼接底层错误：URL 查询参数、代理信息可能携带凭据。
    match result {
        Ok(response) => {
            // 只按本次请求的 URL 收取响应头，不依赖状态码、Location 或后续正文读取。
            if let Some(ticket) = ticket {
                ticket.finish(response.headers())?;
            }
            Ok(response)
        }
        Err(ureq::Error::Timeout(_)) => bail!("HTTPS 请求超时"),
        Err(_) => bail!("HTTPS 请求失败，请检查地址、网络或证书"),
    }
}

fn request(
    pool: &OnceLock<Agent>,
    args: Map,
    cancel: &AtomicBool,
    net: &super::Network,
) -> Result<Map> {
    check(cancel)?;
    let (req, opts) = prepare(args, RequestKind::Api)?;
    let head = req.method() == Method::HEAD;
    let response = send(pool, req, &opts, cancel, net)?;
    unpack(response, &opts.url, head, cancel)
}

fn download(
    pool: &OnceLock<Agent>,
    args: Map,
    target: &Path,
    cancel: &AtomicBool,
    net: &super::Network,
) -> Result<INT> {
    check(cancel)?;
    ensure!(!target.try_exists()?, "下载目标已存在");
    let (req, opts) = prepare(args, RequestKind::Download)?;
    ensure!(req.method() != Method::HEAD, "下载不支持 HEAD");
    let response = send(pool, req, &opts, cancel, net)?;
    let status = response.status();
    ensure!(status.as_u16() == 200, "HTTP {}", status.as_u16());
    // 不经字符串转换或整包内存中转。与旧接口共用同目录临时文件、实际字节上限和禁止覆盖的提交。
    match https::save(response.into_body(), target, cancel, net.progress.as_ref()) {
        Err(e) if e.is::<io::Error>() => {
            check(cancel)?;
            bail!("下载失败，请检查网络或目标路径")
        }
        other => other,
    }
}

pub(super) fn register(
    engine: &mut Engine,
    cancel: Arc<AtomicBool>,
    pool: Arc<OnceLock<Agent>>,
    net: super::Network,
) {
    let cookies = net.clone();
    engine.register_fn("https_session_cookie", move |name: &str, url: &str| {
        https::address(url, None)
            .and_then(|url| cookies.sessions.cookie(name, &cookies.root, &url))
            .map_err(super::error)
    });
    let sessions = net.clone();
    engine.register_fn("https_session_clear", move |name: &str| {
        sessions
            .sessions
            .clear(name, &sessions.root)
            .map_err(super::error)
    });
    let token = cancel.clone();
    let agent = pool.clone();
    let context = net.clone();
    engine.register_fn("https_request", move |args: Map| {
        request(&agent, args, &token, &context).map_err(super::error)
    });
    engine.register_fn("https_download", move |args: Map, target: &str| {
        download(&pool, args, Path::new(target), &cancel, &net).map_err(super::error)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, sync::atomic::Ordering};
    use ureq::{SendBody, middleware::MiddlewareNext};

    fn options() -> Map {
        [("url".into(), "https://example.invalid/list".into())]
            .into_iter()
            .collect()
    }

    #[test]
    fn supports_rest_methods_and_conditional_fetch() -> Result<()> {
        let (get, opts) = prepare(options(), RequestKind::Api)?;
        assert_eq!(get.method(), Method::GET);
        assert_eq!(opts.timeout, Duration::from_secs(30));
        assert!(matches!(opts.route, Route::Default));
        assert!(get.body().is_empty());
        assert_eq!(get.headers()["accept-encoding"], "identity");
        for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"] {
            let mut args = options();
            args.insert("method".into(), method.to_lowercase().into());
            args.insert("timeout_ms".into(), 750_i64.into());
            args.insert(
                "headers".into(),
                Dynamic::from_map(
                    [("If-None-Match".into(), "v1".into())]
                        .into_iter()
                        .collect(),
                ),
            );
            let (req, opts) = prepare(args, RequestKind::Api)?;
            assert_eq!(req.method(), method);
            assert_eq!(opts.timeout, Duration::from_millis(750));
            assert_eq!(req.headers()["if-none-match"], "v1");
        }
        Ok(())
    }

    #[test]
    fn encodes_forms_and_selects_a_route_per_request() -> Result<()> {
        let mut args = Engine::new().eval::<Map>(
            r#"#{
            url: "https://example.invalid/search", method: "POST",
            proxy: "http://127.0.0.1:7890",
            form: #{"a&b": "画 +?", page: 2, safe: true}
        }"#,
        )?;
        let (req, opts) = prepare(args.clone(), RequestKind::Api)?;
        assert_eq!(
            req.headers()["content-type"],
            "application/x-www-form-urlencoded"
        );
        assert_eq!(req.body(), b"a%26b=%E7%94%BB+%2B%3F&page=2&safe=true");
        assert!(matches!(opts.route, Route::Proxy(p) if p.port() == 7890));
        args.insert("proxy".into(), "direct".into());
        assert!(matches!(
            prepare(args, RequestKind::Api)?.1.route,
            Route::Direct
        ));
        // 原文未到上限，转义后已超限。
        assert!(
            form_body(
                [("a".into(), "?".repeat(REQUEST_LIMIT / 2).into())]
                    .into_iter()
                    .collect()
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn resolves_only_unambiguous_secure_locations() -> Result<()> {
        let base = Url::parse("https://example.invalid/a/b?q=old")?;
        for (location, expected) in [
            ("../c?q=new#x", "https://example.invalid/c?q=new"),
            ("//cdn.invalid/image", "https://cdn.invalid/image"),
            ("http://example.invalid/", ""),
            ("https://user@example.invalid/", ""),
            ("", ""),
        ] {
            let response = Response::builder()
                .status(302)
                .header("Location", location)
                .body(Body::builder().data(""))?;
            let map = unpack(response, &base, false, &AtomicBool::new(false))?;
            assert_eq!(map["status"].as_int().unwrap(), 302);
            assert_eq!(map["redirect_url"].clone().into_string().unwrap(), expected);
        }
        let mut headers = HeaderMap::new();
        headers.append("Location", "/x".parse()?);
        headers.append("Location", "/y".parse()?);
        assert!(redirect_url(&headers, &base).is_none());
        Ok(())
    }

    #[test]
    fn map_download_streams_only_complete_new_files() -> Result<()> {
        fn mock(req: Request<SendBody>, _: MiddlewareNext) -> Result<Response<Body>, ureq::Error> {
            assert_eq!(req.headers()["referer"], "https://example.invalid/");
            let response = Response::builder();
            Ok(match req.uri().path() {
                "/partial" => response.status(206).body(Body::builder().data([1]))?,
                "/redirect" => response.status(302).body(Body::builder().data(""))?,
                "/broken" => response.body(Body::builder().limit(9).data([2]))?,
                "/ok" => response.body(Body::builder().data([1, 0xff, 2]))?,
                _ => unreachable!(),
            })
        }
        let agent = Agent::config_builder().middleware(mock).build().new_agent();
        let mut engine = Engine::new();
        let pool = Arc::new(OnceLock::from(agent));
        let token = Arc::new(AtomicBool::new(false));
        https::register(&mut engine, token.clone(), pool.clone(), None);
        let (tx, rx) = std::sync::mpsc::channel();
        register(
            &mut engine,
            token.clone(),
            pool,
            super::super::Network {
                progress: Some(Arc::new(move |received, total| {
                    tx.send((received, total)).unwrap()
                })),
                ..Default::default()
            },
        );
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("页.bin");
        let run = |path: &str| {
            let mut scope = rhai::Scope::new();
            scope
                .push("path", path.to_owned())
                .push("target", target.display().to_string());
            engine.eval_with_scope::<INT>(
                &mut scope,
                r#"https_download(#{
                url: "https://example.invalid/" + path, timeout_ms: 60000,
                headers: #{Referer: "https://example.invalid/"}
            }, target)"#,
            )
        };
        for path in ["partial", "redirect", "broken"] {
            assert!(run(path).is_err());
            assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        }
        token.store(true, Ordering::Relaxed);
        assert!(run("ok").unwrap_err().to_string().contains("已取消"));
        token.store(false, Ordering::Relaxed);
        assert_eq!(run("ok")?, 3);
        assert_eq!(rx.try_iter().last(), Some((3, Some(3))));
        assert!(run("ok").unwrap_err().to_string().contains("已存在"));
        assert_eq!(std::fs::read(target)?, [1, 0xff, 2]);
        Ok(())
    }

    #[test]
    fn rhai_receives_status_headers_and_text_without_leaking_secrets() -> Result<()> {
        // 在传输层前截获实际 Rhai 调用，覆盖 JSON 编码、错误状态和异常脱敏，不访问外网。
        fn mock(req: Request<SendBody>, _: MiddlewareNext) -> Result<Response<Body>, ureq::Error> {
            if req.method() == Method::GET {
                return Err(io::Error::other("sensitive-detail").into());
            }
            assert_eq!(req.method(), Method::POST);
            assert_eq!(req.headers()["content-type"], "application/json");
            assert!(req.headers()["authorization"].is_sensitive());
            assert!(req.headers()["x-api-key"].is_sensitive());
            let mut body = String::new();
            req.into_body().into_reader().read_to_string(&mut body)?;
            assert_eq!(body, r#"{"q":"漫画"}"#);
            Ok(Response::builder()
                .status(429)
                .header("Retry-After", "10")
                .header("Set-Cookie", "ignored")
                .body(Body::builder().data("请求过快"))?)
        }
        let agent = Agent::config_builder().middleware(mock).build().new_agent();
        let mut engine = Engine::new();
        register(
            &mut engine,
            Arc::default(),
            Arc::new(OnceLock::from(agent)),
            Default::default(),
        );
        assert!(engine.eval::<bool>(
            r#"
            let r = https_request(#{
                url: "https://example.invalid/search", method: "POST",
                headers: #{Authorization: "test", "X-API-Key": "test"}, json: #{q: "漫画"}
            });
            r.status == 429 && r.body == "请求过快" &&
                r.headers["retry-after"] == "10" && !r.headers.contains("set-cookie")
        "#
        )?);
        let msg = engine
            .eval::<Map>(r#"https_request(#{url: "https://example.invalid/?q=sensitive-query"})"#)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("HTTPS 请求失败") && !msg.contains("sensitive"));
        Ok(())
    }

    #[test]
    fn capture_session_keeps_manual_cookies_out_of_the_response_jar() -> Result<()> {
        // 用同一站点先建立旧会话，再带论坛凭据访问。任何额外跳转都会落到未预期的路径。
        fn mock(req: Request<SendBody>, _: MiddlewareNext) -> Result<Response<Body>, ureq::Error> {
            let response = Response::builder();
            let response = match req.uri().path() {
                "/seed" => response.header("Set-Cookie", "sid=old; Path=/"),
                "/login" => {
                    let cookie = &req.headers()[header::COOKIE];
                    assert!(cookie.is_sensitive());
                    assert_eq!(cookie, "forum=manual; user=42");
                    assert_eq!(req.headers().get_all(header::COOKIE).iter().count(), 1);
                    response
                        .status(302)
                        .header("Location", "/next")
                        .header("Set-Cookie", "sid=new; Path=/; HttpOnly")
                        .header("Set-Cookie", "sort=date; Path=/books")
                        .header("Cookie", "private")
                        .header("Authorization", "private")
                        .header("Proxy-Authorization", "private")
                }
                "/refresh" => {
                    assert_eq!(req.method(), Method::HEAD);
                    assert!(!req.headers().contains_key(header::COOKIE));
                    response
                        .status(304)
                        .header("Set-Cookie", "sid=fresh; Path=/")
                }
                "/use" => {
                    assert_eq!(req.headers()[header::COOKIE], "sid=fresh");
                    response
                }
                _ => unreachable!(),
            };
            Ok(response.body(Body::builder().data(""))?)
        }
        let dir = tempfile::tempdir()?;
        let agent = Agent::config_builder().middleware(mock).build().new_agent();
        let mut engine = Engine::new();
        register(
            &mut engine,
            Arc::default(),
            Arc::new(OnceLock::from(agent)),
            super::super::Network {
                root: dir.path().display().to_string(),
                ..Default::default()
            },
        );
        assert!(engine.eval::<bool>(
            r#"
            let base = "https://example.invalid/";
            https_request(#{url: base + "seed", session: "Site_1"});
            let r = https_request(#{
                url: base + "login", capture_session: "Site_1",
                headers: #{cOoKiE: "forum=manual; user=42"}
            });
            let saved = https_session_cookie("Site_1", base);
            let books = https_session_cookie("Site_1", base + "books/1");
            let head = https_request(#{url: base + "refresh", method: "HEAD", capture_session: "Site_1"});
            https_request(#{url: base + "use", session: "Site_1"});
            r.status == 302 && r.redirect_url == base + "next" &&
                r.headers.location == "/next" && r.headers.len() == 1 &&
                saved == "sid=new" && books.contains("sort=date") &&
                https_session_cookie("site_1", base) == "" &&
                head.status == 304 && https_session_cookie("Site_1", base) == "sid=fresh"
            "#
        )?);
        Ok(())
    }

    #[test]
    fn rejects_bad_arguments_and_cancellation_before_initializing_tls() -> Result<()> {
        let pool = Arc::new(OnceLock::new());
        let token = Arc::new(AtomicBool::new(false));
        let mut engine = Engine::new();
        register(&mut engine, token.clone(), pool.clone(), Default::default());
        for invalid in [
            r#"url: "https://user@example.invalid""#,
            r#"url: "https:/example.invalid""#,
            r#"url: "http://example.invalid""#,
            r#"method: "CONNECT""#,
            "timeout_ms: 0",
            "timeout_ms: 30001",
            "headers: []",
            "body: 1",
            "method: \"HEAD\", json: #{}",
            r#"method: "POST", json: #{}, body: """#,
            r#"method: "POST", form: #{x: []}"#,
            r#"method: "POST", form: #{}, json: #{}"#,
            r#"proxy: "http://user@example.invalid""#,
            "headers: #{Host: \"other\"}",
            r#"headers: #{"Transfer-Encoding": "chunked"}"#,
            r#"headers: #{"X-Forwarded-For": "test"}"#,
            r#"headers: #{Accept: "1", accept: "2"}"#,
            r#"headers: #{Origin: "a\r\nb"}"#,
            r#"session: "account", headers: #{cookie: ""}"#,
            r#"capture_session: false"#,
        ] {
            let code =
                format!(r#"let a = #{{url: "https://example.invalid"}}; a += #{{{invalid}}}; a"#);
            let args = engine.eval::<Map>(&code)?;
            assert!(prepare(args, RequestKind::Api).is_err(), "{invalid}");
        }
        let dir = tempfile::tempdir()?;
        let mut scope = rhai::Scope::new();
        scope
            .push("url", "https://example.invalid/")
            .push("target", dir.path().join("file.bin").display().to_string());
        for (script, expected) in [
            (
                r#"https_request(#{url: url, session: "a", capture_session: "b"})"#,
                "不可同时指定",
            ),
            (r#"https_request(#{url: url, capture_session: ""})"#, "1–32"),
            (
                r#"https_request(#{url: url, capture_session: "a/b"})"#,
                "1–32",
            ),
            (
                r#"https_request(#{url: url, capture_session: "site"})"#,
                "API 2",
            ),
            (
                r#"https_download(#{url: url, capture_session: "site"}, target)"#,
                "未知参数",
            ),
        ] {
            let err = engine
                .eval_with_scope::<Dynamic>(&mut scope, script)
                .unwrap_err();
            assert!(err.to_string().contains(expected), "{script}: {err}");
        }
        token.store(true, Ordering::Relaxed);
        let msg = engine
            .eval::<Map>(r#"https_request(#{url: "https://example.invalid"})"#)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("已取消"));
        assert!(pool.get().is_none());
        Ok(())
    }

    #[test]
    fn bounds_bodies_and_respects_no_content() -> Result<()> {
        for key in ["json", "body"] {
            let mut args = options();
            args.insert("method".into(), "POST".into());
            args.insert(key.into(), "x".repeat(REQUEST_LIMIT + 1).into());
            assert!(prepare(args, RequestKind::Api).is_err());
        }
        let cancel = AtomicBool::new(false);
        let base = Url::parse("https://example.invalid/")?;
        for (status, head) in [(204, false), (304, false), (200, true)] {
            let response = Response::builder()
                .status(status)
                .body(Body::builder().limit(1024).data(""))?;
            let result = unpack(response, &base, head, &cancel)?;
            assert_eq!(result["status"].as_int().unwrap(), INT::from(status));
            assert_eq!(result["body"].clone().into_string().unwrap(), "");
        }
        for body in [
            Body::builder().data([0xff]),
            Body::builder().limit((8 << 20) + 1).data(""),
        ] {
            assert!(unpack(Response::new(body), &base, false, &cancel).is_err());
        }
        Ok(())
    }
}
