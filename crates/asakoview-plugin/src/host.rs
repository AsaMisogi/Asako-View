//! 可信插件的本机接口，权限与当前用户一致。没有把 UI 句柄借给脚本；
//! 读写文件和运行进程在调用脚本的后台线程上同步进行。错误作为 Rhai 异常交给 try/catch。
use rhai::{
    Array, Dynamic, Engine, EvalAltResult, INT, Map,
    serde::{from_dynamic, to_dynamic},
};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Native<T> = Result<T, Box<EvalAltResult>>;
fn error(e: impl std::fmt::Display) -> Box<EvalAltResult> {
    e.to_string().into()
}

fn output(mut command: Command, cancel: &AtomicBool) -> Native<Map> {
    if cancel.load(Ordering::Relaxed) {
        return Err(error("脚本已取消"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW：不弹出额外控制台。
    }
    // 关闭标准输入防止子进程无限期等待 stdin；独立线程排空管道避免缓冲区满死锁，
    // 主线程轮询 try_wait 以响应取消并及时终止挂起子进程。
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(error)?;
    let out_reader = child.stdout.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let err_reader = child.stderr.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let status = loop {
        if let Some(status) = child.try_wait().map_err(error)? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = out_reader {
                let _ = h.join();
            }
            if let Some(h) = err_reader {
                let _ = h.join();
            }
            return Err(error("脚本已取消"));
        }
        thread::sleep(Duration::from_millis(25));
    };
    let stdout = out_reader.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_reader.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok([
        ("success".into(), status.success().into()),
        ("code".into(), INT::from(status.code().unwrap_or(-1)).into()),
        (
            "stdout".into(),
            String::from_utf8_lossy(&stdout).into_owned().into(),
        ),
        (
            "stderr".into(),
            String::from_utf8_lossy(&stderr).into_owned().into(),
        ),
    ]
    .into_iter()
    .collect())
}

fn exec(program: &str, args: Array, cancel: &AtomicBool) -> Native<Map> {
    let mut cmd = Command::new(program);
    // 不经 shell、不拼接参数。含空格或引号的文件名仍然是单个实参。
    for arg in args {
        cmd.arg(
            arg.into_string()
                .map_err(|_| error("exec 参数必须是字符串"))?,
        );
    }
    output(cmd, cancel)
}

fn shell(line: &str, cancel: &AtomicBool) -> Native<Map> {
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/D", "/S", "/C"]).raw_arg(format!("\"{line}\""));
        cmd
    };
    #[cfg(not(windows))]
    let cmd = {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", line]);
        cmd
    };
    output(cmd, cancel)
}

fn list(path: &str) -> Native<Array> {
    let mut names = fs::read_dir(path)
        .map_err(error)?
        .map(|entry| entry.map(|e| e.path().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(error)?;
    names.sort();
    Ok(names.into_iter().map(Dynamic::from).collect())
}

fn remove(path: &str) -> Native<()> {
    let m = fs::symlink_metadata(path).map_err(error)?;
    if m.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .map_err(error)
}

fn now_iso() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

fn han_count(s: &str) -> INT {
    s.chars()
        .filter(|&c| {
            matches!(c,
                '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
                | '\u{20000}'..='\u{2fa1f}' | '\u{30000}'..='\u{3347f}'
            )
        })
        .count() as INT
}

pub(crate) fn register(engine: &mut Engine, cancel: Arc<AtomicBool>) {
    engine.register_fn("fs_read", |path: &str| {
        fs::read_to_string(path).map_err(error)
    });
    engine.register_fn("fs_write", |path: &str, text: &str| {
        fs::write(path, text).map_err(error)
    });
    engine.register_fn("fs_append", |path: &str, text: &str| {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(error)
    });
    engine.register_fn("fs_exists", |path: &str| {
        Path::new(path).try_exists().map_err(error)
    });
    engine.register_fn("fs_list", list);
    engine.register_fn("fs_mkdir", |path: &str| {
        fs::create_dir_all(path).map_err(error)
    });
    engine.register_fn("fs_remove", remove);
    engine.register_fn("path_join", |base: &str, part: &str| {
        Path::new(base).join(part).to_string_lossy().into_owned()
    });
    let exec_cancel = cancel.clone();
    engine.register_fn("exec", move |program: &str, args: Array| {
        exec(program, args, &exec_cancel)
    });
    engine.register_fn("shell", move |line: &str| shell(line, &cancel));
    engine.register_fn("env_get", |name: &str| {
        std::env::var(name).unwrap_or_default()
    });
    engine.register_fn("now_unix", || {
        time::OffsetDateTime::now_utc().unix_timestamp() as INT
    });
    engine.register_fn("now_iso", now_iso);

    engine.register_fn("json_parse", |s: &str| {
        to_dynamic(serde_json::from_str::<serde_json::Value>(s).map_err(error)?)
    });
    engine.register_fn("json_stringify", |v: Dynamic| {
        serde_json::to_string(&from_dynamic::<serde_json::Value>(&v)?).map_err(error)
    });
    engine.register_fn("toml_parse", |s: &str| {
        to_dynamic(toml::from_str::<toml::Value>(s).map_err(error)?)
    });
    engine.register_fn("toml_stringify", |v: Dynamic| {
        toml::to_string_pretty(&from_dynamic::<toml::Value>(&v)?).map_err(error)
    });
    engine.register_fn("han_count", han_count);
    engine.register_fn("non_blank_count", |s: &str| {
        s.chars().filter(|c| !c.is_whitespace()).count() as INT
    });
}
