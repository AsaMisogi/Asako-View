//! Windows 11 File Explorer commands, hosted by the package COM surrogate.
//! No GPUI, file decoding or directory enumeration on Explorer's menu path.
#![cfg(windows)]
use asakoview_core::DocumentKind;
use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    process::Command,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, LibraryLoader::*, Registry::*, SystemServices::SFGAO_FOLDER},
        UI::Shell::*,
    },
    core::{
        BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement, w,
    },
};

const EDIT: GUID = GUID::from_u128(0x4a019fb3_53ec_4bcd_b036_b954b17767ad);
const BATCH: GUID = GUID::from_u128(0xc34dc277_ffb8_4818_9db8_eefb798b5179);
const GROUP: GUID = GUID::from_u128(0x07e00278_99e6_4a19_8ee1_6da0eeb7df68);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

/// 缺失注册表标题键时，按 Windows 用户界面语言回退，避免非中文系统出现简体中文菜单。
fn fallback_titles(lang: u16) -> (&'static str, &'static str, &'static str, &'static str) {
    let primary = lang & 0x3ff;
    if primary == 0x04 {
        if matches!(lang, 0x0404 | 0x0c04 | 0x1404 | 0x7c04) {
            (
                "編輯",
                "批次編輯",
                "透過 AsakoView 編輯",
                "透過 AsakoView 批次編輯",
            )
        } else {
            (
                "编辑",
                "批量编辑",
                "通过AsakoView编辑",
                "通过AsakoView批量编辑",
            )
        }
    } else if primary == 0x11 {
        (
            "編集",
            "一括編集",
            "AsakoView で編集",
            "AsakoView で一括編集",
        )
    } else {
        (
            "Edit",
            "Batch edit",
            "Edit with AsakoView",
            "Batch edit with AsakoView",
        )
    }
}

fn grouped() -> bool {
    setting(w!("ImageMenuStyle")).as_deref() == Some("grouped")
}

fn setting(name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut bytes = size_of_val(&buf) as u32;
    // SAFETY: bounded REG_SZ, RegGetValueW counts bytes including the terminator.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\AsakoView"),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    Some(String::from_utf16_lossy(
        &buf[..(bytes as usize / 2).saturating_sub(1)],
    ))
}

fn executable() -> Result<PathBuf> {
    let mut module = HMODULE::default();
    let mut buf = vec![0u16; 32768];
    // Identify this DLL, not the COM host. Never resolve the executable via PATH.
    let len = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(DllGetClassObject as *const () as _),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut buf) as usize
    };
    if len == 0 || len >= buf.len() {
        return Err(E_FAIL.into());
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])).with_file_name("asako-view.exe"))
}

fn is_supported_image(path: &std::path::Path) -> bool {
    path.is_absolute()
        && (DocumentKind::from_path(path) == Some(DocumentKind::Image)
            || path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg")))
}

/// 仅用于 GetState() 菜单可见性判定：流式校验且遇非图片立即短路，避免数千张图片右键时
/// 构造并丢弃完整 Vec<PathBuf>。
fn all_selected_images(items: &IShellItemArray) -> bool {
    let Ok(count) = (unsafe { items.GetCount() }) else {
        return false;
    };
    if count == 0 {
        return false;
    }
    for index in 0..count {
        let Ok(item) = (unsafe { items.GetItemAt(index) }) else {
            return false;
        };
        if unsafe { item.GetAttributes(SFGAO_FOLDER) }.is_ok_and(|a| a.0 != 0) {
            return false;
        }
        let Ok(s) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
            return false;
        };
        let path = unsafe {
            let p = PathBuf::from(OsString::from_wide(s.as_wide()));
            CoTaskMemFree(Some(s.0.cast()));
            p
        };
        if !is_supported_image(&path) {
            return false;
        }
    }
    true
}

fn selected(items: &IShellItemArray) -> Result<Vec<PathBuf>> {
    // The shell owns the selection. GetDisplayName allocates each returned string.
    let count = unsafe { items.GetCount()? };
    if count == 0 {
        return Err(E_INVALIDARG.into());
    }
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        let item = unsafe { items.GetItemAt(index)? };
        if unsafe { item.GetAttributes(SFGAO_FOLDER)? }.0 != 0 {
            return Err(E_INVALIDARG.into());
        }
        let path = unsafe {
            let s = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(OsString::from_wide(s.as_wide()));
            CoTaskMemFree(Some(s.0.cast()));
            path
        };
        if !is_supported_image(&path) {
            return Err(E_INVALIDARG.into());
        }
        paths.push(path);
    }
    Ok(paths)
}

static OBJECTS: AtomicUsize = AtomicUsize::new(0);
struct Lease;
impl Lease {
    fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Edit,
    Batch,
    Submenu,
}
#[implement(IExplorerCommand)]
struct Verb {
    action: Action,
    child: bool,
    _lease: Lease,
}
impl Verb {
    fn make(action: Action, child: bool) -> IExplorerCommand {
        Self {
            action,
            child,
            _lease: Lease::new(),
        }
        .into()
    }
}
impl IExplorerCommand_Impl for Verb_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let (edit_short, batch_short, edit_full, batch_full) =
            fallback_titles(unsafe { GetUserDefaultUILanguage() });
        let title = match self.action {
            Action::Submenu => "AsakoView".to_owned(),
            Action::Edit if self.child => {
                setting(w!("ImageEditShort")).unwrap_or_else(|| edit_short.into())
            }
            Action::Batch if self.child => {
                setting(w!("ImageBatchShort")).unwrap_or_else(|| batch_short.into())
            }
            Action::Edit => setting(w!("ImageEditTitle")).unwrap_or_else(|| edit_full.into()),
            Action::Batch => setting(w!("ImageBatchTitle")).unwrap_or_else(|| batch_full.into()),
        };
        unsafe { SHStrDupW(&HSTRING::from(title)) }
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let path = executable()?;
        unsafe { SHStrDupW(&HSTRING::from(format!("{},0", path.display()))) }
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(match self.action {
            Action::Edit => EDIT,
            Action::Batch => BATCH,
            Action::Submenu => GROUP,
        })
    }
    fn GetState(&self, items: Ref<IShellItemArray>, slow: BOOL) -> Result<u32> {
        // 属性和显示路径都可能需要访问网络。快速调用连第一项也不探测，
        // 让资源管理器在允许慢操作的线程重新请求完整判定。
        if !slow.as_bool() && items.as_ref().is_some() {
            return Err(HRESULT(0x8000000a_u32 as i32).into()); // E_PENDING
        }
        let visible = setting(w!("ImageContextMenu")).as_deref() == Some("on")
            && setting(w!("ImageMenuProvider")).as_deref() == Some("explorer")
            && (self.child || grouped() == (self.action == Action::Submenu))
            && items.as_ref().is_some_and(all_selected_images);
        Ok(if visible {
            ECS_ENABLED.0 as u32
        } else {
            ECS_HIDDEN.0 as u32
        })
    }
    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let flag = match self.action {
            Action::Edit => "--edit-image",
            Action::Batch => "--batch-edit",
            Action::Submenu => return Err(E_NOTIMPL.into()),
        };
        let files = selected(items.ok()?)?;
        let approx_chars: usize = files.iter().map(|p| p.as_os_str().len() + 3).sum();
        let mut cmd = Command::new(executable()?);
        let mut transfer = None;
        if self.action == Action::Batch && approx_chars > 16_384 {
            let list = asakoview_core::storage::batch_file(&files).map_err(|e| {
                windows_core::Error::from(HRESULT::from_win32(e.raw_os_error().unwrap_or(1) as u32))
            })?;
            cmd.arg("--batch-edit-list").arg(list.path());
            transfer = Some(list);
        } else {
            cmd.arg(flag).args(files);
        }
        cmd.spawn().map_err(|e| {
            windows_core::Error::from(HRESULT::from_win32(e.raw_os_error().unwrap_or(1) as u32))
        })?;
        if let Some(list) = transfer {
            list.handoff();
        }
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(if self.action == Action::Submenu {
            ECF_HASSUBCOMMANDS.0 as u32
        } else {
            0
        })
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        if self.action != Action::Submenu {
            return Err(E_NOTIMPL.into());
        }
        Ok(Children::at(0))
    }
}

#[implement(IEnumExplorerCommand)]
struct Children {
    cursor: AtomicUsize,
    _lease: Lease,
}
impl Children {
    const ITEMS: [Action; 2] = [Action::Edit, Action::Batch];
    fn at(index: usize) -> IEnumExplorerCommand {
        Self {
            cursor: AtomicUsize::new(index.min(Self::ITEMS.len())),
            _lease: Lease::new(),
        }
        .into()
    }
}
impl IEnumExplorerCommand_Impl for Children_Impl {
    fn Next(&self, count: u32, out: *mut Option<IExplorerCommand>, fetched: *mut u32) -> HRESULT {
        if out.is_null() || (fetched.is_null() && count != 1) {
            return E_POINTER;
        }
        let mut start = 0;
        let mut n = 0;
        let _ = self
            .cursor
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                start = cur.min(Children::ITEMS.len());
                n = (Children::ITEMS.len() - start).min(count as usize);
                Some(start + n)
            });
        // COM supplies space for count uninitialized interface pointers. Transfer one reference each.
        unsafe {
            for (i, &action) in Children::ITEMS[start..start + n].iter().enumerate() {
                out.add(i).write(Some(Verb::make(action, true)));
            }
            if !fetched.is_null() {
                fetched.write(n as u32);
            }
        }
        if n == count as usize { S_OK } else { S_FALSE }
    }
    fn Skip(&self, count: u32) -> Result<()> {
        let _ = self
            .cursor
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                Some(
                    cur.saturating_add(count as usize)
                        .min(Children::ITEMS.len()),
                )
            });
        Ok(())
    }
    fn Reset(&self) -> Result<()> {
        self.cursor.store(0, Ordering::Release);
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(Children::at(self.cursor.load(Ordering::Acquire)))
    }
}

#[implement(IClassFactory)]
struct Factory {
    action: Action,
    _lease: Lease,
}
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { out.write(ptr::null_mut()) };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        // Resolve at creation, keeping title, flags and children consistent for this menu.
        let action = if self.action == Action::Edit && grouped() {
            Action::Submenu
        } else {
            self.action
        };
        unsafe { Verb::make(action, false).query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            OBJECTS.fetch_add(1, Ordering::Relaxed);
        } else {
            let _ = OBJECTS.try_update(Ordering::Release, Ordering::Relaxed, |n| {
                Some(n.saturating_sub(1))
            });
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM provides valid GUIDs and an out pointer for QueryInterface.
    unsafe { out.write(ptr::null_mut()) };
    let action = match unsafe { *clsid } {
        EDIT => Action::Edit,
        BATCH => Action::Batch,
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    let factory: IClassFactory = Factory {
        action,
        _lease: Lease::new(),
    }
    .into();
    unsafe { factory.query(iid, out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenu_exposes_exactly_edit_then_batch() -> Result<()> {
        let root = Verb::make(Action::Submenu, false);
        unsafe {
            assert_eq!(root.GetFlags()?, ECF_HASSUBCOMMANDS.0 as u32);
            let children = root.EnumSubCommands()?;
            let mut commands = [None, None, None];
            let mut n = 0;
            assert_eq!(children.Next(&mut commands, Some(&mut n)), S_FALSE);
            assert_eq!(n, 2);
            for (entry, expected) in commands.into_iter().zip([EDIT, BATCH]) {
                let child = entry.unwrap();
                assert_eq!(child.GetCanonicalName()?, expected);
                assert_eq!(child.GetFlags()?, 0);
                assert!(child.EnumSubCommands().is_err());
            }
            children.Reset()?;
            children.Skip(1)?;
            let copy = children.Clone()?;
            let mut item = [None];
            assert_eq!(copy.Next(&mut item, None), S_OK);
            assert_eq!(item[0].as_ref().unwrap().GetCanonicalName()?, BATCH);
            assert_eq!(copy.Next(&mut [None], None), S_FALSE);
        }
        Ok(())
    }
    #[test]
    fn fast_state_defers_real_shell_selection() -> Result<()> {
        // 用当前测试程序组成真实选区：它不是图片，慢路径应隐藏，快速调用必须先返回 E_PENDING。
        // 不注册扩展，不改资源管理器配置。
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let path = HSTRING::from(std::env::current_exe().unwrap().as_os_str());
            let item: IShellItem = SHCreateItemFromParsingName(&path, None)?;
            let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
            let command = Verb::make(Action::Batch, true);
            assert_eq!(
                command.GetState(&items, false).unwrap_err().code(),
                HRESULT(0x8000000a_u32 as i32)
            );
            assert_eq!(command.GetState(&items, true)?, ECS_HIDDEN.0 as u32);
        }
        Ok(())
    }

    #[test]
    fn installer_uses_the_exported_classes() {
        let packaging = include_str!("../../../scripts/build-explorer.ps1");
        for id in [EDIT, BATCH] {
            assert!(packaging.contains(&format!("{id:?}")));
        }
    }
}

#[test]
fn neutral_traditional_langid_uses_traditional_titles() {
    assert_eq!(fallback_titles(0x7c04), fallback_titles(0x0404));
    assert_eq!(fallback_titles(0x7c04).0, "編輯");
    assert_eq!(fallback_titles(0x0804).0, "编辑");
}
