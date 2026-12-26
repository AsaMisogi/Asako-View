//! 可信 Rhai 后端的 HTTPS GET。每次脚本调用独立持有延迟创建的连接池，不借浏览器
//! 的登录状态，也不将网络接口注入 HTML 页面。没有网络请求就不读取代理或初始化 TLS。
use anyhow::{Context as _, Result, ensure};
use rhai::{Engine, INT};
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ureq::{
    Agent, Body,
    http::{Uri, uri::Scheme},
};

const TEXT_LIMIT: u64 = 8 << 20;
const FILE_LIMIT: u64 = 128 << 20;

fn client() -> Agent {
    Agent::config_builder()
        .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
        // 除初始地址外，重定向的每一跳也由传输层检查，禁止降级到明文 HTTP。
        .https_only(true)
        .max_redirects(3)
        .timeout_resolve(Some(Duration::from_secs(6)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_read(Some(Duration::from_secs(5)))
        .timeout_per_write(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(12)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

fn check(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "脚本已取消");
    Ok(())
}

fn request(agent: &OnceLock<Agent>, url: &str, seconds: u64, cancel: &AtomicBool) -> Result<Body> {
    check(cancel)?;
    let uri: Uri = url.parse().context("需要完整的 HTTPS 地址")?;
    ensure!(
        uri.scheme() == Some(&Scheme::HTTPS)
            && uri
                .authority()
                .is_some_and(|a| !a.host().is_empty() && !a.as_str().contains('@')),
        "仅接受不含账号的 HTTPS 地址"
    );
    let response = agent
        .get_or_init(client)
        .get(uri)
        .header("Accept-Encoding", "identity")
        .config()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .call()?;
    check(cancel)?;
    // 不把部分内容（206）、重定向提示等误存成成功下载。
    ensure!(
        response.status().as_u16() == 200,
        "HTTP {}",
        response.status()
    );
    Ok(response.into_body())
}

/// Content-Length 只用于提前拒绝和终点核对，未知长度也按实际接收字节数限制。
/// 在阻塞读取前后分别检查取消；下载文件从不把整个响应放进内存。
fn transfer(body: Body, mut output: impl Write, limit: u64, cancel: &AtomicBool) -> Result<u64> {
    let expected = body.content_length();
    ensure!(expected.is_none_or(|n| n <= limit), "响应超过 {limit} 字节");
    let mut reader = body.into_reader();
    let mut buf = [0; 32 << 10];
    let mut total = 0;
    loop {
        check(cancel)?;
        let n = reader.read(&mut buf)?;
        check(cancel)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= limit, "响应超过 {limit} 字节");
        output.write_all(&buf[..n])?;
    }
    ensure!(expected.is_none_or(|n| n == total), "响应不完整");
    Ok(total)
}

fn text(body: Body, cancel: &AtomicBool) -> Result<String> {
    let mut bytes = Vec::new();
    transfer(body, &mut bytes, TEXT_LIMIT, cancel)?;
    String::from_utf8(bytes).context("响应不是 UTF-8 文本")
}

fn save(body: Body, target: &Path, cancel: &AtomicBool) -> Result<INT> {
    let dir = target.parent().context("无效的下载路径")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let size = transfer(body, &mut tmp, FILE_LIMIT, cancel)?;
    tmp.as_file().sync_all()?;
    check(cancel)?;
    // 同目录提交且不覆盖，避免下载期间恰好出现同名文件。任何错误都由临时文件
    // 自身清理，不通过目标路径删除，从而不碰其他程序写入的文件。
    tmp.persist_noclobber(target).map_err(|e| e.error)?;
    Ok(size as INT)
}

pub(super) fn register(engine: &mut Engine, cancel: Arc<AtomicBool>) {
    let agent = Arc::new(OnceLock::new());
    let pool = agent.clone();
    let token = cancel.clone();
    engine.register_fn("https_get", move |url: &str| {
        request(&pool, url, 30, &token)
            .and_then(|body| text(body, &token))
            .map_err(super::error)
    });
    engine.register_fn("https_download", move |url: &str, path: &str| {
        let target = Path::new(path);
        let download = || {
            check(&cancel)?;
            ensure!(!target.try_exists()?, "下载目标已存在");
            save(request(&agent, url, 120, &cancel)?, target, &cancel)
        };
        download().map_err(super::error)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn rejects_invalid_requests_without_starting_network() -> Result<()> {
        let agent = OnceLock::new();
        let cancel = AtomicBool::new(false);
        for url in [
            "http://example.invalid",
            "file:///x",
            "https://u@example.invalid",
            "missing",
        ] {
            assert!(request(&agent, url, 1, &cancel).is_err());
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(request(&agent, "https://example.invalid", 1, &cancel).is_err());
        assert!(agent.get().is_none());
        let mut engine = Engine::new();
        super::register(&mut engine, Arc::default());
        let error = engine
            .eval::<String>(r#"https_get("http://example.invalid")"#)
            .unwrap_err();
        assert!(error.to_string().contains("HTTPS"));
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("existing");
        fs::write(&target, "原文")?;
        let mut scope = rhai::Scope::new();
        scope.push("path", target.display().to_string());
        let error = engine
            .eval_with_scope::<INT>(
                &mut scope,
                r#"https_download("https://example.invalid", path)"#,
            )
            .unwrap_err();
        assert!(error.to_string().contains("已存在"));
        assert_eq!(fs::read_to_string(target)?, "原文");
        Ok(())
    }

    #[test]
    fn bounds_even_unknown_or_incorrect_lengths() -> Result<()> {
        let cancel = AtomicBool::new(false);
        assert_eq!(text(Body::builder().data("文本"), &cancel)?, "文本");
        assert!(text(Body::builder().data([0xff]), &cancel).is_err());
        assert_eq!(
            transfer(Body::builder().data("1234"), io::sink(), 4, &cancel)?,
            4
        );
        for body in [
            Body::builder().data("12345"),
            Body::builder().reader(io::repeat(1)),
            Body::builder().limit(4).data("12"),
        ] {
            assert!(transfer(body, io::sink(), 4, &cancel).is_err());
        }
        Ok(())
    }

    #[test]
    fn publishes_only_complete_new_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("插画.bin");
        let cancel = Arc::new(AtomicBool::new(false));
        // 在第一段数据已经落入临时文件后分别模拟断线和取消。
        struct Stop(Option<Arc<AtomicBool>>);
        impl Read for Stop {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if let Some(token) = &self.0 {
                    token.store(true, Ordering::Relaxed);
                    Ok(0)
                } else {
                    Err(io::Error::other("断线"))
                }
            }
        }
        for stop in [Stop(None), Stop(Some(cancel.clone()))] {
            let body = Body::builder().reader(io::Cursor::new([1, 2]).chain(stop));
            assert!(save(body, &target, &cancel).is_err());
            assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        }
        cancel.store(false, Ordering::Relaxed);
        let data = [0, 255, 128];
        assert_eq!(save(Body::builder().data(data), &target, &cancel)?, 3);
        // 即使调用前的存在性检查已经通过，最终的提交也不能覆盖同名文件。
        assert!(save(Body::builder().data([3]), &target, &cancel).is_err());
        assert_eq!(fs::read(&target)?, data);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
