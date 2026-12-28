use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::Arc,
    thread,
};

const OK: &str = "200 OK\r\nContent-Length: 2\r\n\r\nok";
const UNAVAILABLE: &str = "503 Busy\r\nContent-Length: 0\r\n\r\n";

/// 仅监听回环；服务端随测试结束而退出，少一次请求也不会永远卡在 accept。
fn simulate(replies: &[&str], read: impl FnOnce(&Client, &str)) -> Vec<String> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let mut c = client(2);
    c.local = true;
    thread::scope(|scope| {
        let finished = Arc::new(AtomicBool::new(false));
        let stop = finished.clone();
        let server = scope.spawn(move || {
            let mut calls = Vec::new();
            let start = Instant::now();
            while !stop.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(6) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                // Windows 上 accept 的连接会继承监听器的非阻塞模式。
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut headers = BufReader::new(&stream).lines().map(Result::unwrap);
                calls.push(headers.next().unwrap());
                for line in headers {
                    if line.is_empty() {
                        break;
                    }
                }
                let reply = replies.get(calls.len() - 1).unwrap_or(&OK);
                if !reply.is_empty() {
                    write!(stream, "HTTP/1.1 {reply}").unwrap();
                }
            }
            calls
        });
        read(&c, &url);
        finished.store(true, Ordering::Relaxed);
        server.join().unwrap()
    })
}

#[test]
fn retries_disconnect_including_partial_body_and_head() {
    let calls = simulate(
        &["", "200 OK\r\nContent-Length: 5\r\n\r\nx", OK],
        |client, url| {
            assert_eq!(client.get(url, 5).unwrap(), b"ok");
        },
    );
    assert_eq!(calls, ["GET /file HTTP/1.1"; 3]);
    let calls = simulate(&[UNAVAILABLE, OK], |client, url| client.head(url).unwrap());
    assert_eq!(calls, ["HEAD /file HTTP/1.1"; 2]);
}

#[test]
fn stops_after_three_attempts_and_separates_tls_errors() {
    let calls = simulate(&[UNAVAILABLE; 3], |c, url| {
        assert!(matches!(c.get(url, 16), Err(Failure::Status(503, _))));
    });
    assert_eq!(calls.len(), 3);
    assert!(Failure::from(Error::Tls("handshake interrupted")).transient());
    assert!(!Failure::from(Error::Tls("certificate expired")).transient());
    assert!(Failure::from(Error::Io(std::io::Error::from_raw_os_error(11002))).transient());
    assert_eq!(retry_after("Mon, 02 Jan 2023 00:00:00 GMT"), Some(0));
}

#[test]
fn permanent_and_oversized_fail_fast() {
    for response in [
        "404 Missing\r\n\r\n",
        "429 Slow\r\nRetry-After: 4\r\n\r\n",
        OK,
    ] {
        let calls = simulate(&[response], |client, url| {
            let err = client.get(url, 1).unwrap_err();
            assert!(!err.transient(), "{err}");
        });
        assert_eq!(calls.len(), 1);
    }
    for status in [400, 401, 403, 404, 410, 429] {
        assert!(!Failure::Status(status, None).transient());
    }
    for status in [408, 500, 502, 503, 504] {
        assert!(Failure::Status(status, None).transient());
    }
}

#[test]
fn rate_limit_and_cancel() {
    let calls = simulate(
        &["429 Slow\r\nRetry-After: 0\r\n\r\n", OK],
        |client, url| {
            assert_eq!(client.get(url, 5).unwrap(), b"ok");
        },
    );
    assert_eq!(calls.len(), 2);
    let calls = simulate(&["429 Slow\r\nRetry-After: 3\r\n\r\n"], |client, url| {
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                client.cancel();
            });
            let start = Instant::now();
            assert!(matches!(client.get(url, 5), Err(Failure::Cancelled)));
            assert!(start.elapsed() < Duration::from_secs(2));
        });
    });
    assert_eq!(calls.len(), 1);
}
