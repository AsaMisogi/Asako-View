//! 只给市场选择路由，不改进程环境或插件的 HTTPS API。每一跳都按目标 URL 解析 PAC。
use ureq::Proxy;
use url::Url;

pub(super) fn resolve(target: &Url) -> Option<Proxy> {
    if let Some(proxy) = Proxy::try_from_env() {
        // ureq 在连接时还会处理 NO_PROXY，命中时不能再回落到 Windows 代理。
        return Some(proxy);
    }
    #[cfg(windows)]
    return system::resolve(target);
    #[cfg(not(windows))]
    {
        let _ = target;
        None
    }
}

#[cfg(any(windows, test))]
fn bypassed(target: &Url, rules: &str) -> bool {
    let host = target.host_str().unwrap_or_default();
    let authority = format!("{}:{}", host, target.port_or_known_default().unwrap_or(443));
    rules.split([';', ',']).map(str::trim).any(|rule| {
        if rule.eq_ignore_ascii_case("<local>") {
            return (!host.contains(['.', ':']) && !host.is_empty())
                || matches!(host, "127.0.0.1" | "[::1]");
        }
        // Windows 的 * 可出现在域名或地址中间，例如 192.168.*、*.github.com。
        let rule = rule.to_ascii_lowercase();
        let mut rest = if rule.contains(':') && !rule.ends_with(']') {
            authority.as_str()
        } else {
            host
        };
        let Some((prefix, tail)) = rule.split_once('*') else {
            return !rule.is_empty() && rest == rule;
        };
        let Some(after) = rest.strip_prefix(prefix) else {
            return false;
        };
        rest = after;
        let mut parts = tail.split('*');
        let suffix = parts.next_back().unwrap();
        for part in parts {
            let Some((_, after)) = rest.split_once(part) else {
                return false;
            };
            rest = after;
        }
        rest.ends_with(suffix)
    })
}

#[cfg(any(windows, test))]
fn manual(enabled: bool, server: &str, bypass: &str, target: &Url) -> Option<Proxy> {
    if !enabled || bypassed(target, bypass) {
        return None;
    }
    let mut socks = None;
    let mut address = None;
    for entry in server.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((scheme, value)) = entry.split_once('=') {
            if scheme.trim().eq_ignore_ascii_case(target.scheme()) {
                address = Some(value.trim());
                break;
            }
            if scheme.trim().eq_ignore_ascii_case("socks") {
                socks = Some(value.trim());
            }
        } else {
            address = Some(entry);
            break;
        }
    }
    let raw = address.or(socks)?;
    if raw.is_empty() || raw.eq_ignore_ascii_case("DIRECT") {
        return None;
    }
    let uri = if raw.contains("://") {
        raw.to_string()
    } else if address.is_none() {
        format!("socks5://{raw}")
    } else {
        format!("http://{raw}")
    };
    Proxy::new(&uri).ok()
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::{Foundation::GlobalFree, Networking::WinHttp::*, System::Registry::*},
        core::{PCWSTR, w},
    };

    /// WinHTTP 的三个配置字符串及两个路由字符串都由调用者 GlobalFree。
    unsafe fn take(ptr: *mut u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: 只接收 WinHTTP 成功返回的、以 NUL 结束且尚未释放的字符串。
        unsafe {
            let value = String::from_utf16_lossy(windows::core::PCWSTR(ptr).as_wide());
            GlobalFree(ptr.cast());
            value
        }
    }

    // 部分代理软件仅写 Internet Settings，未同步当前连接的配置。
    const SETTINGS: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    fn setting(name: PCWSTR) -> String {
        let mut buf = vec![0u16; 16 << 10];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: 仅传入静态宽字符串和按字节标明容量的缓冲区。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                SETTINGS,
                name,
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..size as usize / 2])
            .trim_end_matches('\0')
            .into()
    }

    fn enabled() -> bool {
        let mut flag = 0u32;
        let mut size = 4;
        // SAFETY: 只读取 DWORD 到一个 u32。
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                SETTINGS,
                w!("ProxyEnable"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut flag as *mut u32).cast(),
                &mut size,
            ) == 0
                && flag == 1
        }
    }

    pub(super) fn resolve(target: &Url) -> Option<Proxy> {
        let mut ie = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
        let (mut pac, server, bypass) = unsafe {
            if WinHttpGetIEProxyConfigForCurrentUser(&mut ie) != 0 {
                (
                    take(ie.lpszAutoConfigUrl),
                    take(ie.lpszProxy),
                    take(ie.lpszProxyBypass),
                )
            } else {
                Default::default()
            }
        };
        if pac.is_empty() {
            pac = setting(w!("AutoConfigURL"));
        }
        if (!pac.is_empty() || ie.fAutoDetect != 0)
            && let Some(route) = automatic(target, &pac, ie.fAutoDetect != 0)
        {
            return route;
        }
        if !server.is_empty() {
            return manual(true, &server, &bypass, target);
        }
        if !enabled() {
            return None;
        }
        manual(
            true,
            &setting(w!("ProxyServer")),
            &setting(w!("ProxyOverride")),
            target,
        )
    }

    /// 外层 None 是解析失败，可退回手动配置；Some(None) 是脚本明确要求直连。
    fn automatic(target: &Url, pac: &str, detect: bool) -> Option<Option<Proxy>> {
        let url: Vec<_> = target.as_str().encode_utf16().chain([0]).collect();
        let script: Vec<_> = pac.encode_utf16().chain([0]).collect();
        let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
        if !pac.is_empty() {
            options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
            options.lpszAutoConfigUrl = script.as_ptr();
        }
        if detect {
            options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
            options.dwAutoDetectFlags =
                WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
        }
        // SAFETY: 同步调用期间 URL、脚本及输出结构均有效，结束后立即关闭会话。
        // 不向自动发现的 PAC 服务器提交 Windows 登录凭据。
        unsafe {
            let session = WinHttpOpen(
                w!("AsakoView"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                null(),
                null(),
                0,
            );
            if session.is_null() {
                return None;
            }
            WinHttpSetTimeouts(session, 3000, 3000, 3000, 3000);
            let mut info = WINHTTP_PROXY_INFO::default();
            let ok = WinHttpGetProxyForUrl(session, url.as_ptr(), &mut options, &mut info);
            WinHttpCloseHandle(session);
            if ok == 0 {
                return None;
            }
            let server = take(info.lpszProxy);
            let bypass = take(info.lpszProxyBypass);
            Some(manual(
                info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                &server,
                &bypass,
                target,
            ))
        }
    }

    /// 真正经 WinHTTP 运行本机提供的脚本，不修改 Windows 设置，也不连接目标域名。
    #[test]
    fn pac_chooses_proxy_and_explicit_direct() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
            time::{Duration, Instant},
        };
        const PAC: &str = r#"function FindProxyForURL(url, host) {
            return host == "api.github.com" ? "PROXY 127.0.0.1:7890" : "DIRECT";
        }"#;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pac = format!("http://{}/asakoview.pac", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (stop, done) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) && done.try_recv().is_err() {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let _ = stream.read(&mut [0; 4096]);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{PAC}",
                        PAC.len()
                    );
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let proxied = automatic(&Url::parse("https://api.github.com/").unwrap(), &pac, false);
        let direct = automatic(&Url::parse("https://github.com/").unwrap(), &pac, false);
        let _ = stop.send(());
        server.join().unwrap();
        let p = proxied.flatten().expect("PAC 未返回命名代理");
        assert_eq!((p.host(), p.port()), ("127.0.0.1", 7890));
        assert!(matches!(direct, Some(None)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::ProxyProtocol;

    #[test]
    fn manual_protocols_and_disabled() {
        let github = Url::parse("https://github.com/").unwrap();
        for (value, protocol, port) in [
            ("127.0.0.1:7890", ProxyProtocol::Http, 7890),
            ("http://proxy:81", ProxyProtocol::Http, 81),
            (
                "http=web:80; https=secure:82; socks=s:83",
                ProxyProtocol::Http,
                82,
            ),
            ("socks=proxy:1081", ProxyProtocol::Socks5, 1081),
            ("socks5://proxy:1082", ProxyProtocol::Socks5, 1082),
        ] {
            let p = manual(true, value, "", &github).unwrap();
            assert_eq!((p.protocol(), p.port()), (protocol, port));
        }
        assert!(manual(false, "proxy:123", "", &github).is_none());
        assert!(manual(true, "http=proxy:123", "", &github).is_none());
        assert!(manual(true, "DIRECT", "", &github).is_none());
    }

    #[test]
    fn windows_bypass_rules_apply_to_target_only() {
        let rules = "<local>; *.github.com;EXAMPLE.COM:443;192.168.*";
        for host in [
            "intranet",
            "127.0.0.1",
            "[::1]",
            "api.github.com",
            "example.com",
            "192.168.1.3",
        ] {
            let target = Url::parse(&format!("https://{host}/")).unwrap();
            assert!(manual(true, "proxy:80", rules, &target).is_none(), "{host}");
        }
        for host in [
            "notgithub.com",
            "example.com:8443",
            "raw.githubusercontent.com",
        ] {
            let target = Url::parse(&format!("https://{host}/")).unwrap();
            assert!(manual(true, "proxy:80", rules, &target).is_some(), "{host}");
        }
    }
}
