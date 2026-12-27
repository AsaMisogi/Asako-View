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

/// 只在宿主侧保存。长度、写入时间相同的另一份文件也不能拼入当前模型。
/// 这是文件系统级修订（不扫描或摘要整份文件），不是页面可自报的授权凭据。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileRevision {
    identity: (u64, u64),
    size: u64,
    modified: std::time::SystemTime,
}

pub(crate) fn revision(file: &fs::File) -> std::io::Result<FileRevision> {
    let meta = file.metadata()?;
    #[cfg(windows)]
    let identity = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: 使用本次读取持有的有效句柄，输出只写入栈上结构，系统不保留指针。
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    Ok(FileRevision {
        identity,
        size: meta.len(),
        modified: meta.modified()?,
    })
}

pub struct ByteChunk {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub revision: FileRevision,
}

/// readBytes 首块传 None，后续块必须由宿主传回同一读取任务的修订。
/// 在同一个句柄上前后核对，避免按路径查询和实际打开之间被替换；短读也不交付。
pub fn read_bytes(
    path: &Path,
    offset: u64,
    length: u64,
    expected: Option<&FileRevision>,
) -> anyhow::Result<ByteChunk> {
    anyhow::ensure!((1..=1 << 20).contains(&length), "invalid_length");
    read_open_bytes(&mut fs::File::open(path)?, offset, length, expected)
}

/// 私有资产必须复用刚刚通过越界检查的文件句柄，不能再按路径开一次。
pub(crate) fn read_open_bytes(
    file: &mut fs::File,
    offset: u64,
    length: u64,
    expected: Option<&FileRevision>,
) -> anyhow::Result<ByteChunk> {
    anyhow::ensure!((1..=1 << 20).contains(&length), "invalid_length");
    let before = revision(file)?;
    anyhow::ensure!(expected.is_none_or(|v| v == &before), "file_changed");
    let size = before.size;
    anyhow::ensure!(offset <= size, "invalid_offset");
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; length.min(size - offset) as usize];
    let read = file.read_exact(&mut bytes);
    anyhow::ensure!(revision(file)? == before, "file_changed");
    read?;
    Ok(ByteChunk {
        bytes,
        size,
        revision: before,
    })
}

/// 旧 read / fs_read_chunk 保留原 JSON 形状和随机读取语义，不要求旧页面管理修订。
pub fn read_chunk(path: &Path, offset: u64, length: u64) -> anyhow::Result<serde_json::Value> {
    let ByteChunk { bytes, size, .. } = read_bytes(path, offset, length, None)?;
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

const PIPE_LIMIT: u64 = 8 << 20;

/// 只保留每一路的前 8 MiB。超过上限仍读到 EOF，否则子进程写满管道后无法退出。
fn drain_pipe(mut pipe: impl Read) -> std::io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    pipe.by_ref().take(PIPE_LIMIT).read_to_end(&mut bytes)?;
    let discarded = std::io::copy(&mut pipe, &mut std::io::sink())?;
    Ok((bytes, discarded != 0))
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
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out = thread::spawn(move || drain_pipe(stdout));
    let err = thread::spawn(move || drain_pipe(stderr));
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
    let drain = |h: thread::JoinHandle<std::io::Result<(Vec<u8>, bool)>>| {
        h.join()
            .map_err(|_| error("命令输出读取线程异常退出"))?
            .map_err(error)
    };
    let (stdout, stdout_truncated) = drain(out)?;
    let (stderr, stderr_truncated) = drain(err)?;
    Ok([
        ("success".into(), status.success().into()),
        ("stdout_truncated".into(), stdout_truncated.into()),
        ("stderr_truncated".into(), stderr_truncated.into()),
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

#[cfg(test)]
#[test]
fn byte_chunks_refuse_changes_and_keep_legacy_wire_format() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("模型");
    fs::write(&path, [0, 1, 255, 2])?;
    let first = read_bytes(&path, 0, 2, None)?;
    assert_eq!((first.bytes, first.size), (vec![0, 1], 4));
    let read = |off, n| read_bytes(&path, off, n, Some(&first.revision));
    assert_eq!(read(2, 1 << 20)?.bytes, [255, 2]);
    assert!(read(4, 1)?.bytes.is_empty());
    for (off, n) in [(5, 1), (u64::MAX, 1), (0, 0), (0, (1 << 20) + 1)] {
        assert!(read(off, n).is_err());
    }
    assert_eq!(
        read_chunk(&path, 2, 7)?,
        serde_json::json!({"base64":"/wI=","offset":2,"size":4})
    );
    fs::rename(&path, dir.path().join("old"))?;
    fs::write(&path, [9; 4])?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(first.revision.modified)?;
    assert_eq!(read(2, 1).err().unwrap().to_string(), "file_changed");
    let next = read_bytes(&path, 0, 2, None)?;
    fs::write(&path, [3; 2])?;
    assert!(read_bytes(&path, 0, 2, Some(&next.revision)).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn pipe_capture_is_bounded_but_drains_to_eof() -> std::io::Result<()> {
    for n in [1, PIPE_LIMIT, PIPE_LIMIT + 64_000] {
        let mut source = std::io::repeat(42).take(n);
        let (data, truncated) = drain_pipe(&mut source)?;
        assert_eq!(source.limit(), 0);
        assert_eq!(data.len() as u64, n.min(PIPE_LIMIT));
        assert_eq!(truncated, n > PIPE_LIMIT);
    }
    Ok(())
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
