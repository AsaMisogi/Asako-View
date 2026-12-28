//! Windows 回收站。FOF_ALLOWUNDO 本身只是尽量支持撤销，不等于禁止永久删除；
//! 在 Shell 即将处理单项文件时再次检查回收标志，不满足条件则用 E_ABORT 否决。
use super::SourceStamp;
use std::path::{Component, Path, PathBuf, Prefix};
use windows::{
    Win32::{Foundation::E_ABORT, System::Com::*, UI::Shell::*},
    core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // 仅在 CoInitializeEx 成功后构造；先释放所有 COM 对象，最后退出 STA。
        unsafe { CoUninitialize() }
    }
}

pub(super) fn recycle(path: &Path, stamp: SourceStamp) -> Result<()> {
    let absolute = std::path::absolute(path).map_err(|_| E_ABORT)?;
    let Some(Component::Prefix(prefix)) = absolute.components().next() else {
        return Err(E_ABORT.into());
    };
    // 排除 UNC、设备和映射网络驱动器，不把远端的“删除”委托给 Shell。
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(E_ABORT.into());
    };
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    let guard = RecycleOnly {
        path: absolute,
        stamp,
    };
    if unsafe { PathIsNetworkPathW(PCWSTR(root.as_ptr())) }.as_bool() || !guard.unchanged() {
        return Err(E_ABORT.into());
    }
    let name = HSTRING::from(guard.path.as_os_str());
    // SAFETY: 在当前专用线程完成初始化、单项操作和释放，字符串持续存活至调用结束。
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _sta = Apartment;
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOFX_ADDUNDORECORD
                | FOF_NO_CONNECTED_ELEMENTS
                | FOF_NORECURSION
                | FOF_NO_UI
                | FOFX_EARLYFAILURE,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
        let sink: IFileOperationProgressSink = guard.into();
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() || path.try_exists().unwrap_or(true) {
            return Err(E_ABORT.into());
        }
    }
    Ok(())
}

#[implement(IFileOperationProgressSink)]
struct RecycleOnly {
    path: PathBuf,
    stamp: SourceStamp,
}

impl RecycleOnly {
    fn unchanged(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_file())
            && SourceStamp::read(&self.path).ok() == Some(self.stamp)
    }
}

type Item<'a> = Ref<'a, IShellItem>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for RecycleOnly_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Item) -> Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 || !self.unchanged() {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Item, result: HRESULT, _: Item) -> Result<()> {
        result.ok()
    }

    // 系统接口还要求实现其它文件操作和计时通知。本实例只传给上面的 DeleteItem，
    // 不全局订阅资源管理器的事件；这些回调不接触文件、应用状态或窗口。
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, result: HRESULT) -> Result<()> {
        result.ok()
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Item,
        _: Item,
        _: &PCWSTR,
        _: HRESULT,
        _: Item,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Item,
        _: Item,
        _: &PCWSTR,
        _: HRESULT,
        _: Item,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Item,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Item,
    ) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn veto_permanent_delete_and_changed_file() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("test.png");
        std::fs::write(&path, b"original")?;
        let stamp = SourceStamp::read(&path)?;
        let sink: IFileOperationProgressSink = RecycleOnly {
            path: path.clone(),
            stamp,
        }
        .into();
        // 只调本地回调，不触发任何真实的文件操作。
        let flags = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
        unsafe {
            assert!(sink.PreDeleteItem(0, None).is_err());
            sink.PreDeleteItem(flags, None)?;
            std::fs::write(&path, b"replacement")?;
            assert!(sink.PreDeleteItem(flags, None).is_err());
        }
        assert_eq!(std::fs::read(path)?, b"replacement");
        Ok(())
    }

    #[test]
    #[ignore = "调用 Windows Shell，将一个自动生成的临时样本移入本机回收站"]
    fn native_recycle_sample() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("AsakoView 回收测试.png");
        image::RgbaImage::new(2, 2).save(&path)?;
        recycle(&path, SourceStamp::read(&path)?)?;
        assert!(!path.try_exists()?);
        Ok(())
    }
}
