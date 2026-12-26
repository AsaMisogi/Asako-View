//! 可信插件的本机接口，权限与当前用户一致。没有把 UI 句柄借给脚本；
//! 读写文件和运行进程在调用脚本的后台线程上同步进行。错误作为 Rhai 异常交给 try/catch。
#[path = "api.rs"]
mod api;
#[path = "https.rs"]
pub(super) mod https;
#[path = "session.rs"]
pub(super) mod session;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use rhai::{
    Array, Dynamic, Engine, EvalAltResult, INT, Map,
    serde::{from_dynamic, to_dynamic},
};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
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

/// WebView 的 read 与可信脚本的 fs_read_chunk 共用字节边界和返回格式。
/// 路径由调用层决定：页面只能读自己的标签文件，脚本则能取本机转换器生成的文件。
/// 先验证长度再打开文件，按实际余量分配，避免因超大模型或异常参数分配整份文件。
pub fn read_chunk(path: &Path, offset: u64, length: u64) -> anyhow::Result<serde_json::Value> {
    anyhow::ensure!((1..=1 << 20).contains(&length), "invalid_length");
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    anyhow::ensure!(offset <= size, "invalid_offset");
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; length.min(size - offset) as usize];
    file.read_exact(&mut bytes)?;
    Ok(serde_json::json!({
        "base64": BASE64_STANDARD.encode(bytes),
        "offset": offset,
        "size": size,
    }))
}

fn fs_read_chunk(path: &str, offset: INT, length: INT) -> Native<Dynamic> {
    let offset = u64::try_from(offset).map_err(|_| error("invalid_offset"))?;
    let length = u64::try_from(length).map_err(|_| error("invalid_length"))?;
    to_dynamic(read_chunk(Path::new(path), offset, length).map_err(error)?)
}

fn output(mut command: Command, cancel: &AtomicBool) -> Native<Map> {
    if cancel.load(Ordering::Relaxed) {
        return Err(error("脚本已取消"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000004); // CREATE_NO_WINDOW：不弹出额外控制台。
    }
    // 关闭标准输入防止子进程无限期等待 stdin；独立线程排空管道避免缓冲区满死锁，
    // 主线程轮询 try_wait 以响应取消并及时终止挂起子进程。
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(error)?;
    // 在挂起状态加入 Job，不能先运行再补绑，否则最早启动的孙进程可能逃出清理范围。
    #[cfg(windows)]
    let job = match winjob::attach(&child) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error(e));
        }
    };
    let read = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).map(|_| bytes)
        })
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    // 即使直接子进程已经结束，继承标准管道的孙进程也可能还在写。
    // 在两个读者都结束前保持可取消，不在此处无条件 join。
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            #[cfg(windows)]
            drop(job);
            #[cfg(not(windows))]
            let _ = child.kill();
            child.wait().map_err(error)?;
            return Err(error("脚本已取消"));
        }
        if let Some(status) = child.try_wait().map_err(error)?
            && out.is_finished()
            && err.is_finished()
        {
            break status;
        }
        thread::sleep(Duration::from_millis(15));
    };
    let drain = |h: thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        h.join()
            .map_err(|_| error("命令输出读取线程异常退出"))?
            .map_err(error)
    };
    let stdout = drain(out)?;
    let stderr = drain(err)?;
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

/// 一个引擎只处理一次调用。共享连接和同一包的会话，不跨调用共用进度通道。
#[derive(Clone, Default)]
pub(crate) struct Network {
    pub sessions: session::Sessions,
    pub root: String,
    pub progress: Option<crate::DownloadProgress>,
}

pub(crate) fn register(
    engine: &mut Engine,
    cancel: Arc<AtomicBool>,
    pool: Arc<std::sync::OnceLock<ureq::Agent>>,
    network: Network,
) {
    https::register(
        engine,
        cancel.clone(),
        pool.clone(),
        network.progress.clone(),
    );
    api::register(engine, cancel.clone(), pool, network);
    engine.register_fn("fs_read_chunk", fs_read_chunk);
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

#[cfg(windows)]
mod winjob {
    use std::{
        io,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
            process::ChildExt,
        },
        process::Child,
        ptr,
    };
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        min: usize,
        max: usize,
        processes: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Extended {
        basic: Limits,
        io: [u64; 6],
        memory: [usize; 4],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const (), name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: u32,
            info: *const Extended,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn ResumeThread(thread: RawHandle) -> u32;
    }
    pub(super) fn attach(child: &Child) -> io::Result<OwnedHandle> {
        let mut limits = Extended::default();
        limits.basic.flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        unsafe {
            let raw = CreateJobObjectW(ptr::null(), ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            if SetInformationJobObject(raw, 9, &limits, size_of::<Extended>() as u32) == 0
                || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
                || ResumeThread(child.main_thread_handle().as_raw_handle()) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn cancel_kills_inherited_pipe_descendant() -> std::io::Result<()> {
    use std::{
        env,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        time::Instant,
    };
    const VAR: &str = "ASAKOVIEW_JOB_CHILD";
    let task = || {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "host::cancel_kills_inherited_pipe_descendant",
            "--nocapture",
        ]);
        cmd
    };
    if let Some(file) = env::var_os(VAR) {
        if env::var_os("ASAKOVIEW_JOB_GRANDCHILD").is_some() {
            fs::write(file, std::process::id().to_string())?;
            for _ in 0..256 {
                println!("{}", "a".repeat(4096));
                eprintln!("{}", "b".repeat(4096));
            }
            thread::sleep(Duration::from_secs(30));
        } else {
            let mut child = task().env("ASAKOVIEW_JOB_GRANDCHILD", "1").spawn()?;
            child.wait()?;
        }
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("pid");
    let mut cmd = task();
    cmd.env(VAR, &path);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let run = thread::spawn(move || output(cmd, &flag).unwrap_err().to_string());
    let start = Instant::now();
    let pid = loop {
        if let Some(n) = fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
        {
            break n;
        }
        assert!(start.elapsed() < Duration::from_secs(6) && !run.is_finished());
        thread::sleep(Duration::from_millis(10));
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
        fn WaitForSingleObject(handle: RawHandle, ms: u32) -> u32;
    }
    let handle = unsafe { OpenProcess(0x100000, 0, pid) };
    assert!(!handle.is_null());
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    assert_eq!(
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
        258
    );
    cancel.store(true, Ordering::Release);
    assert_eq!(
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 2000) },
        0
    );
    assert!(run.join().unwrap().contains("取消"));
    Ok(())
}
