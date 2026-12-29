//! 资源管理器会为每次双击启动 EXE。先选出一个接收者，再初始化 GPUI、配置写入器和托盘。
//! 消息窗口不依附托盘图标或任何阅读窗口；即使 Explorer 重启或图标注册失败也能转交。
use super::*;
use std::{
    ffi::OsString,
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::ffi::{OsStrExt, OsStringExt},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND},
        System::{DataExchange::COPYDATASTRUCT, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    w,
};

pub(crate) static RESTARTING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
const REFUSED: usize = 2;
const OPEN: usize = 0x41564f31; // AVO1，载荷仅允许绝对路径列表，不解释命令行开关。

use routing::Intent;
const EDIT: usize = 0x41564531;
const BATCH: usize = 0x41564231;
type Sender = async_channel::Sender<(Intent, Vec<PathBuf>)>;

pub struct Instance {
    lock: HANDLE,
    hwnd: HWND,
    tx: Box<Sender>,
}
impl Drop for Instance {
    fn drop(&mut self) {
        // 与创建同线程；先停止消息，再释放回调数据和名称占用。
        unsafe {
            if !self.hwnd.is_null() {
                RemoveWindowSubclass(self.hwnd, Some(dispatch), OPEN);
                DestroyWindow(self.hwnd);
            }
            CloseHandle(self.lock);
        }
    }
}

fn decode(words: &[u16]) -> Option<Vec<PathBuf>> {
    if words == [0] {
        return Some(vec![]);
    }
    words
        .strip_suffix(&[0])?
        .split(|&v| v == 0)
        .map(|p| {
            let path = PathBuf::from(OsString::from_wide(p));
            path.is_absolute().then_some(path)
        })
        .collect()
}

unsafe extern "system" fn dispatch(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    _: usize,
    data: usize,
) -> isize {
    if msg == WM_CLOSE {
        return 0;
    }
    if msg != WM_COPYDATA {
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }
    // WM_COPYDATA 由系统跨进程复制，仅在这次同步回调中有效。不能在嵌套消息泵中借用 App。
    if RESTARTING.load(std::sync::atomic::Ordering::Acquire) {
        return REFUSED as isize;
    }
    let Some(body) = (unsafe { (lp as *const COPYDATASTRUCT).as_ref() }) else {
        return 0;
    };
    let n = body.cbData as usize;
    let intent = match body.dwData {
        OPEN => Intent::Open,
        EDIT => Intent::Edit,
        BATCH => Intent::Batch,
        _ => return 0,
    };
    if n < 2
        || !n.is_multiple_of(2)
        || body.lpData.is_null()
        || !body.lpData.cast::<u16>().is_aligned()
    {
        return 0;
    }
    let words = unsafe { std::slice::from_raw_parts(body.lpData.cast::<u16>(), n / 2) };
    let tx = unsafe { &*(data as *const Sender) };
    decode(words)
        .filter(|paths| {
            intent == Intent::Open
                || (!paths.is_empty() && paths.iter().all(|p| picture::candidate(p)))
        })
        .is_some_and(|paths| tx.try_send((intent, paths)).is_ok()) as isize
}

fn peer(hwnd: HWND, exe: &Path) -> Option<u32> {
    let mut pid = 0;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        (ok != 0
            && file_key(Path::new(&OsString::from_wide(&buf[..len as usize]))) == file_key(exe))
        .then_some(pid)
    }
}

pub fn acquire(
    paths: &[PathBuf],
    intent: Intent,
    minimized: bool,
    safe: bool,
    tx: Sender,
) -> anyhow::Result<Option<Instance>> {
    // 不同便携副本、测试配置及 Windows 登录会话互不冒充。锁覆盖首帧前的并发启动窗口。
    let exe = std::env::current_exe()?;
    let mut hash = DefaultHasher::new();
    file_key(&exe).hash(&mut hash);
    storage::data_dir().ok().hash(&mut hash);
    let name: Vec<_> = format!("Local\\AsakoView-{:016x}\0", hash.finish())
        .encode_utf16()
        .collect();
    let start = Instant::now();
    loop {
        unsafe {
            let lock = CreateMutexW(null(), 0, name.as_ptr());
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            anyhow::ensure!(!lock.is_null(), i18n::startup_tr("无法创建启动锁"));
            if !exists {
                let mut owner = Instance {
                    lock,
                    hwnd: null_mut(),
                    tx: Box::new(tx),
                };
                owner.hwnd = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                anyhow::ensure!(
                    !owner.hwnd.is_null()
                        && SetWindowSubclass(
                            owner.hwnd,
                            Some(dispatch),
                            OPEN,
                            std::ptr::from_ref(owner.tx.as_ref()) as usize
                        ) != 0,
                    i18n::startup_tr("无法接收打开请求")
                );
                return Ok(Some(owner));
            }
            CloseHandle(lock);
            // 安全模式必须在没有任何插件的进程中启动，绝不能把文档交给已有的普通实例。
            anyhow::ensure!(
                !safe,
                i18n::startup_tr("启动安全模式前，请先退出正在运行的阅读器（包括托盘）。")
            );
            if minimized && paths.is_empty() {
                return Ok(None);
            }
            let hwnd = FindWindowExW(HWND_MESSAGE, null_mut(), w!("STATIC"), name.as_ptr());
            if !hwnd.is_null()
                && let Some(pid) = peer(hwnd, &exe)
            {
                let mut words = vec![];
                for p in paths {
                    words.extend(std::path::absolute(p)?.as_os_str().encode_wide());
                    words.push(0);
                }
                if words.is_empty() {
                    words.push(0);
                }
                anyhow::ensure!(
                    words.len() <= u32::MAX as usize / 2,
                    i18n::startup_tr("文件列表过长")
                );
                AllowSetForegroundWindow(pid);
                let body = COPYDATASTRUCT {
                    dwData: match intent {
                        Intent::Open | Intent::Settings(_) => OPEN,
                        Intent::Edit => EDIT,
                        Intent::Batch => BATCH,
                    },
                    cbData: (words.len() * 2) as u32,
                    lpData: words.as_mut_ptr().cast(),
                };
                let mut accepted = 0;
                let ok = SendMessageTimeoutW(
                    hwnd,
                    WM_COPYDATA,
                    0,
                    std::ptr::from_ref(&body) as isize,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                    5000,
                    &mut accepted,
                );
                anyhow::ensure!(
                    accepted != REFUSED,
                    i18n::startup_tr("正在准备更新，请稍后重新打开文件")
                );
                if accepted != 0 {
                    return Ok(None);
                }
                anyhow::ensure!(
                    ok != 0 || IsWindow(hwnd) == 0,
                    i18n::startup_tr("阅读器暂时没有响应")
                );
            }
        }
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(6),
            i18n::startup_tr("无法连接正在运行的阅读器")
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn alert(error: &anyhow::Error) {
    let text: Vec<_> = trf!("{error}\n请检查已打开的 AsakoView 窗口后再试。\0", [error])
        .encode_utf16()
        .collect();
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("AsakoView"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

#[test]
fn forwards_absolute_unicode_paths_without_parsing_flags() {
    let list: Vec<_> = "C:\\书 架\\一.pdf\0D:\\--safe-mode\0"
        .encode_utf16()
        .collect();
    assert_eq!(decode(&list).unwrap().len(), 2);
    assert!(decode(&list[..list.len() - 1]).is_none());
    assert!(decode(&[42, 0]).is_none());
    assert!(decode(&[0]).unwrap().is_empty());
}

#[test]
fn restart_refuses_ipc_before_ack_then_accepts_full_large_list() {
    let mut a = AppState::new(true);
    let (tx, rx) = async_channel::unbounded();
    let tx: Sender = tx;
    let mut words: Vec<u16> = Vec::new();
    words.extend("C:\\照片\\image-0.SvG\0".encode_utf16());
    for n in 1..36_000 {
        words.extend(format!("C:\\照片\\image-{n}.png\0").encode_utf16());
    }
    assert!(words.len() * 2 > 1024 * 1024);
    let body = COPYDATASTRUCT {
        dwData: BATCH,
        cbData: (words.len() * 2) as u32,
        lpData: words.as_mut_ptr().cast(),
    };
    let send = || unsafe {
        dispatch(
            null_mut(),
            WM_COPYDATA,
            0,
            std::ptr::from_ref(&body) as isize,
            0,
            std::ptr::from_ref(&tx) as usize,
        )
    };
    a.restart_gate(true);
    assert!(a.blocked());
    assert_eq!(send(), REFUSED as isize);
    assert!(rx.is_empty());
    let s = test_session();
    let add = |a: &mut AppState| a.notes.commit(&s, annotations::Annotate::Undo, None, None);
    assert!(add(&mut a).is_err());
    // 模拟用户拒绝授权，原会话可以继续编辑和接收转交。
    a.restart_gate(false);
    assert!(!a.blocked() && add(&mut a).is_ok());
    assert_eq!(send(), 1);
    let (_, paths) = rx.try_recv().unwrap();
    assert_eq!(paths.len(), 36_000);
    assert!(paths[0].ends_with("image-0.SvG"));
    assert_eq!(paths.last().unwrap(), Path::new(r"C:\照片\image-35999.png"));
    // 测试程序有独立 EXE 路径，不会把样本转交给用户实际使用的阅读器。
    let owner = acquire(&paths, Intent::Batch, false, false, tx).unwrap();
    assert!(owner.is_some(), "冷启动不应预先套用 IPC 包长条件");
}
