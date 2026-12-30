//! 只托管本次排版的子树；不枚举进程名，也不碰用户自己启动的 Calibre。
use super::{
    scheduler::{Stop, lock},
    *,
};
use std::{
    io::Read,
    process::{Child, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
pub(super) type Tree = std::os::windows::io::OwnedHandle;
#[cfg(unix)]
pub(super) struct Tree(i32);
#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // process_group(0) 使本次子进程成为独立组长。
        unsafe {
            kill(-self.0, 9);
        }
    }
}

const TAIL: usize = 64 * 1024;
fn drain(mut pipe: impl Read) -> Vec<u8> {
    let mut tail = std::collections::VecDeque::with_capacity(TAIL);
    let mut buf = [0; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                tail.drain(..(tail.len() + n).saturating_sub(TAIL));
                tail.extend(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    tail.into()
}

fn attach(child: &Child) -> Result<Tree> {
    #[cfg(windows)]
    {
        Ok(winjob::attach(child)?)
    }
    #[cfg(unix)]
    {
        Ok(Tree(child.id().try_into()?))
    }
}

pub(super) fn run(
    mut cmd: Command,
    stop: &Stop,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>)> {
    stop.check()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context(tr("无法启动 Calibre 排版器"))?;
    let start = Instant::now();
    let (tx, rx) = mpsc::sync_channel(1);
    let status = (|| {
        {
            let mut tree = lock(&stop.tree);
            stop.check()?;
            *tree = Some(attach(&child)?);
        }
        let pipe = child.stderr.take().context(tr("无法启动 Calibre 排版器"))?;
        thread::Builder::new()
            .name("ebook-stderr".into())
            .spawn(move || {
                let _ = tx.send(drain(pipe));
            })?;
        loop {
            stop.check()?;
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= timeout {
                bail!(tr("电子书排版超时，请确认文件完整且未损坏"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    })();
    // 根已退出但后代仍可能继承管道写端。只给正常收尾一个短宽限，
    // 无论等待/绑 Job/启动读者是否失败，都先终止子树再有界回收，绝不无界 join。
    let early = if status.is_ok() {
        rx.recv_timeout(Duration::from_millis(100)).ok()
    } else {
        None
    };
    lock(&stop.tree).take();
    if status.is_err() {
        let _ = child.kill();
        let until = Instant::now() + Duration::from_secs(1);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
    }
    let tail = early
        .or_else(|| rx.recv_timeout(Duration::from_millis(500)).ok())
        .unwrap_or_default();
    stop.check()?;
    Ok((status?, tail))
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
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
        const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
        limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            let raw = CreateJobObjectW(ptr::null(), ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            if SetInformationJobObject(
                raw,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &limits,
                size_of::<Extended>() as u32,
            ) == 0
                || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
                || windows_sys::Win32::System::Threading::SetPriorityClass(
                    child.as_raw_handle(),
                    windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS,
                ) == 0
                || ResumeThread(child.main_thread_handle().as_raw_handle()) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    fn fake(dir: &Path, role: &str) -> Command {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "ebook::process::tests::fake_converter",
            "--nocapture",
        ])
        .env("ASAKO_TEST_CHILD_ROLE", role)
        .current_dir(dir);
        cmd
    }
    #[test]
    fn fake_converter() {
        use std::io::Write;
        let Ok(role) = env::var("ASAKO_TEST_CHILD_ROLE") else {
            return;
        };
        if role == "leaf" {
            fs::write("leaf", std::process::id().to_string()).unwrap();
            thread::sleep(Duration::from_secs(30));
            return;
        }
        if role == "broken" {
            fs::write("book.pdf", "not pdf").unwrap();
            return;
        }
        let mut child = fake(Path::new("."), "leaf")
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !Path::new("leaf").exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        std::io::stderr().write_all(&vec![b'a'; TAIL * 4]).unwrap();
        eprintln!("tail-marker");
        if role == "hang" {
            let _ = child.wait();
        }
    }
    #[cfg(windows)]
    fn assert_dead(dir: &Path) {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        };
        let pid = fs::read_to_string(dir.join("leaf"))
            .unwrap()
            .parse()
            .unwrap();
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !process.is_null() {
                let rc = WaitForSingleObject(process, 2000);
                CloseHandle(process);
                assert_eq!(rc, 0, "子进程 {pid} 未退出");
            }
        }
    }
    #[test]
    fn root_exit_timeout_and_cancel_kill_inherited_writer() -> Result<()> {
        for mode in ["exit", "timeout", "cancel"] {
            let dir = tempfile::tempdir()?;
            let stop = Arc::new(Stop::default());
            let command = fake(dir.path(), if mode == "exit" { "exit" } else { "hang" });
            let start = Instant::now();
            let bg = stop.clone();
            let task = thread::spawn(move || {
                run(
                    command,
                    &bg,
                    Duration::from_secs(if mode == "timeout" { 3 } else { 9 }),
                )
            });
            if mode == "cancel" {
                while !dir.path().join("leaf").exists() && start.elapsed() < Duration::from_secs(5)
                {
                    thread::sleep(Duration::from_millis(20));
                }
                stop.cancel();
            }
            let result = task.join().unwrap();
            if mode == "exit" {
                let (status, bytes) = result?;
                assert!(status.success());
                assert_eq!(bytes.len(), TAIL);
                assert!(String::from_utf8_lossy(&bytes).contains("tail-marker"));
            } else {
                assert!(result.is_err());
            }
            assert!(start.elapsed() < Duration::from_secs(7));
            #[cfg(windows)]
            assert_dead(dir.path());
        }
        Ok(())
    }
    #[test]
    fn damaged_output_is_not_a_book() -> Result<()> {
        let stage = tempfile::tempdir()?;
        let (status, _) = run(
            fake(stage.path(), "broken"),
            &Stop::default(),
            Duration::from_secs(5),
        )?;
        assert!(status.success());
        assert!(validate(&stage.path().join("book.pdf")).is_err());
        Ok(())
    }
}
