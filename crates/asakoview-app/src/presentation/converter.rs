//! 仅由用户主动点击触发。外部程序永远拿到新建的私有副本，避免命中用户已打开的同名文稿。
//! 不调用 Quit，不隐藏已有窗口，不更改桌面应用的全局可见性或 DisplayAlerts。
use super::*;
use anyhow::{Result, bail, ensure};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Native,
    PowerPoint,
    LibreOffice,
}
impl Mode {
    pub fn available(self) -> bool {
        match self {
            Self::Native => true,
            Self::PowerPoint => registered(),
            Self::LibreOffice => soffice().is_some(),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => tr("内置离线版式"),
            Self::PowerPoint => tr("用 PowerPoint 查看原版式"),
            Self::LibreOffice => tr("用 LibreOffice 查看原版式"),
        }
    }
}
#[cfg(windows)]
fn registered() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let key = "PowerPoint.Application\\CLSID\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    // SAFETY: 只检查注册信息，不激活 COM 服务器。注册表读取不需要可写句柄。
    unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            key.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
    }
}
#[cfg(not(windows))]
fn registered() -> bool {
    false
}
fn soffice() -> Option<PathBuf> {
    ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|p| PathBuf::from(p).join("LibreOffice/program/soffice.com"))
        .find(|p| p.is_absolute() && p.is_file())
}
pub(super) fn export(mode: Mode, src: &Path, stage: &Path, legacy: bool) -> Result<()> {
    ensure!(mode.available(), tr("未检测到所选转换器，请检查本机安装。"));
    let ext = if DocumentKind::from_path(src) == Some(DocumentKind::Presentation) {
        src.extension().unwrap().to_string_lossy().into_owned()
    } else if legacy {
        "ppt".into()
    } else {
        "pptx".into()
    };
    let input = stage.join(format!("slides.{ext}"));
    fs::copy(src, &input)?;
    let target = stage.join("slides.pdf");
    match mode {
        Mode::Native => unreachable!(),
        Mode::PowerPoint => {
            #[cfg(windows)]
            std::thread::Builder::new()
                .name("presentation-sta".into())
                .spawn(move || com::export(&input, &target))?
                .join()
                .map_err(|_| anyhow::anyhow!("STA"))??;
        }
        Mode::LibreOffice => libre(&input, stage)?,
    }
    Ok(())
}
fn libre(src: &Path, stage: &Path) -> Result<()> {
    let profile = stage.join("profile");
    fs::create_dir_all(profile.join("user"))?;
    fs::write(
        profile.join("user/registrymodifications.xcu"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting">
 <prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>
 <prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>
 <prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop>
</item></oor:items>"#,
    )?;
    let mut cmd = Command::new(soffice().context("soffice.com")?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let url = url::Url::from_directory_path(&profile).map_err(|_| Issue::Invalid)?;
        cmd.creation_flags(0x08000000)
            .arg(format!("-env:UserInstallation={url}"));
    }
    let filter = r#"pdf:impress_pdf_Export:{"ExportHiddenSlides":{"type":"boolean","value":"true"},"ExportNotesPages":{"type":"boolean","value":"false"}}"#;
    let mut child = cmd
        .current_dir(stage)
        .args([
            "--headless",
            "--norestore",
            "--nodefault",
            "--convert-to",
            filter,
            "--outdir",
        ])
        .arg(stage)
        .arg(src)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let now = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "LibreOffice: {status}");
            return Ok(());
        }
        if now.elapsed() > Duration::from_secs(180) {
            let _ = child.kill();
            let _ = child.wait();
            bail!(tr("转换超时，已保留当前页面。"))
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[cfg(windows)]
mod com {
    use super::*;
    use windows::{
        Win32::System::{Com::*, Variant::*},
        core::{GUID, HSTRING, PCWSTR},
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: 在 STA 的同一线程上，所有 IDispatch/VARIANT 已先释放。
            unsafe { CoUninitialize() }
        }
    }
    struct Dispatch(IDispatch);
    impl Dispatch {
        fn invoke(
            &self,
            key: &str,
            flags: DISPATCH_FLAGS,
            mut args: Vec<VARIANT>,
        ) -> Result<VARIANT> {
            let name = HSTRING::from(key);
            let mut id = 0;
            let mut result = VARIANT::default();
            let mut put = -3;
            // IDispatch 参数由右至左。PROPERTYPUT 必须指定 DISPID_PROPERTYPUT。
            args.reverse();
            let mut params = DISPPARAMS {
                rgvarg: args.as_mut_ptr(),
                cArgs: args.len() as u32,
                ..Default::default()
            };
            if flags == DISPATCH_PROPERTYPUT {
                params.cNamedArgs = 1;
                params.rgdispidNamedArgs = &mut put;
            }
            // SAFETY: 调用同步，名称、参数数组及输出槽都存活到返回；VARIANT 由 windows 自动清理。
            unsafe {
                self.0
                    .GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0x409, &mut id)?;
                self.0
                    .Invoke(
                        id,
                        &GUID::zeroed(),
                        0x409,
                        flags,
                        &params,
                        Some(&mut result),
                        None,
                        None,
                    )
                    .with_context(|| key.to_string())?;
            }
            Ok(result)
        }
        fn get(&self, name: &str) -> Result<VARIANT> {
            self.invoke(name, DISPATCH_PROPERTYGET, vec![])
        }
        fn set_security(&self, v: VARIANT) -> Result<()> {
            self.invoke("AutomationSecurity", DISPATCH_PROPERTYPUT, vec![v])?;
            Ok(())
        }
    }
    pub fn export(src: &Path, target: &Path) -> Result<()> {
        // PowerPoint 可能复用现有进程，全局安全设置的保存和恢复不能在两个任务间交错。
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _hold = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: 专用新线程；只有初始化成功后才创建对应的反初始化守卫。
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? }
        let _sta = Apartment;
        let clsid = GUID::from_u128(0x91493441_5a91_11cf_8700_00aa0060263b);
        // SAFETY: 只绑定本机 PowerPoint 的自动化接口，不从文件或关系读取 CLSID。
        let app = Dispatch(unsafe { CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER) }?);
        let docs = Dispatch(IDispatch::try_from(&app.get("Presentations")?)?);
        let previous = app.get("AutomationSecurity")?;
        app.set_security(3i32.into())?;
        let result = (|| -> Result<()> {
            ensure!(
                i32::try_from(&app.get("AutomationSecurity")?)? == 3,
                "AutomationSecurity"
            );
            let opened = docs.invoke(
                "Open",
                DISPATCH_METHOD,
                vec![
                    src.to_string_lossy().as_ref().into(),
                    (-1i32).into(),
                    0i32.into(),
                    0i32.into(),
                ],
            )?;
            let deck = Dispatch(IDispatch::try_from(&opened)?);
            // PrintRange 必须显式传 Nothing (VT_DISPATCH + 空指针)，不能把缺省参数误作一个范围。
            let mut nothing = VARIANT::default();
            // SAFETY: 默认 VARIANT 全零，因此 pdispVal 为 NULL；VariantClear 接受此值。
            unsafe { (*nothing.Anonymous.Anonymous).vt = VT_DISPATCH }
            let result = deck.invoke(
                "ExportAsFixedFormat",
                DISPATCH_METHOD,
                vec![
                    target.to_string_lossy().as_ref().into(),
                    2i32.into(),
                    1i32.into(),
                    0i32.into(),
                    1i32.into(),
                    1i32.into(),
                    (-1i32).into(),
                    nothing,
                    1i32.into(),
                ],
            );
            let closed = deck.invoke("Close", DISPATCH_METHOD, vec![]);
            result?;
            closed?;
            Ok(())
        })();
        app.set_security(previous)?;
        result
    }
}
