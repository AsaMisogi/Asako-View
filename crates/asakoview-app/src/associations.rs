//! Windows 文件关联：程序只能注册“我能打开什么”，用户的默认选择由系统界面确认。
//! 不写 UserChoice，不替换其他软件的 ProgID，也不把脚本的默认执行方式改为阅读器。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
type Ext = &'static str;
const COMMON: &[&str] = &[
    "pdf", "epub", "txt", "md", "jpg", "jpeg", "png", "bmp", "gif", "webp", "tif", "tiff", "cbz",
];
fn all() -> impl Iterator<Item = Ext> {
    DocumentKind::EXTENSIONS
        .iter()
        .flat_map(|(_, list)| list.iter().copied())
}
fn group(kind: DocumentKind) -> &'static str {
    use DocumentKind::*;
    match kind {
        Pdf => "PDF",
        Image => tr("图片"),
        Epub | Comic => tr("电子书"),
        Word => "Word",
        Workbook => "Excel",
        Presentation => tr("演示文稿"),
        Markdown => "Markdown",
        PlainText => tr("文本"),
        Code => tr("代码与配置"),
    }
}
#[derive(Default)]
struct Current {
    app: String,
    ours: bool,
}
#[cfg(windows)]
mod explorer;
#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::{System::Registry::*, UI::Shell::*};
    mod file_icons {
        include!(concat!(env!("OUT_DIR"), "/file_icons.rs"));
    }
    const CAPS: &str = r"Software\AsakoView\Capabilities";

    /// Windows 的负数表示资源 ID（不是可能随链接顺序变化的下标）。
    /// 按文件用途分组，不改打开时的分流：SVG 仍可看源码，CSV/TSV 仍按文本编码保存。
    fn file_icon(exe: &str, ext: Ext) -> String {
        use file_icons::*;
        let id = match ext {
            "svg" => IMAGE,
            "csv" | "tsv" | "tab" | "psv" => SHEET,
            _ => match DocumentKind::from_path(Path::new(&format!("file.{ext}"))) {
                Some(DocumentKind::Pdf) => PDF,
                Some(DocumentKind::Image) => IMAGE,
                Some(DocumentKind::Comic | DocumentKind::Epub) => BOOK,
                Some(DocumentKind::Word) => WORD,
                Some(DocumentKind::Workbook) => SHEET,
                Some(DocumentKind::Presentation) => SLIDES,
                Some(DocumentKind::Markdown) => MARKDOWN,
                Some(DocumentKind::Code) => CODE,
                Some(DocumentKind::PlainText) | None => TEXT,
            },
        };
        format!(r#""{exe}",-{id}"#)
    }

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(Some(0)).collect()
    }
    fn query(ext: &[u16], field: ASSOCSTR) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: 扩展名为带终止符的宽字符串，输出以字符为单位；仅在完整成功时读取。
        let rc = unsafe {
            AssocQueryStringW(
                ASSOCF_NOTRUNCATE,
                field,
                ext.as_ptr(),
                null(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if rc != 0 || len < 2 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize - 1]))
    }
    pub(super) fn current(ext: Ext) -> Current {
        let key = wide(format!(".{ext}"));
        let prog = query(&key, ASSOCSTR_PROGID);
        let ours = prog.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case(&format!("AsakoView.{ext}"))
                || s.eq_ignore_ascii_case(r"Applications\asako-view.exe")
        });
        let app = if ours {
            "AsakoView".into()
        } else {
            query(&key, ASSOCSTR_FRIENDLYAPPNAME)
                .or(prog)
                .unwrap_or_else(|| tr("未指定").into())
        };
        Current { app, ours }
    }
    /// 先准备命令和图标，最后才向 RegisteredApplications 发布能力。多次点击只更新
    /// 自己的路径和选中的扩展名；“常用”绝不会删掉用户已注册过的其它格式。
    fn plan(exe: &Path, exts: &[Ext]) -> Vec<(String, String, String)> {
        let mut entries = Vec::new();
        let mut put = |key: &str, name: &str, value: &str| {
            entries.push((key.to_string(), name.to_string(), value.to_string()))
        };
        let exe = exe.display().to_string();
        let icon = format!(r#""{exe}",0"#);
        put(CAPS, "ApplicationName", "AsakoView");
        put(
            CAPS,
            "ApplicationDescription",
            tr("本地图片与多格式文档阅读器"),
        );
        put(CAPS, "ApplicationIcon", &icon);
        let command = format!(r#""{exe}" "%1""#);
        for ext in exts {
            let prog = format!("AsakoView.{ext}");
            let class = format!(r"Software\Classes\{prog}");
            put(
                &class,
                "",
                &trf!("AsakoView · {} 文件", ext.to_ascii_uppercase()),
            );
            put(&format!(r"{class}\DefaultIcon"), "", &file_icon(&exe, ext));
            put(&format!(r"{class}\shell\open\command"), "", &command);
            put(
                &format!(r"{CAPS}\FileAssociations"),
                &format!(".{ext}"),
                &prog,
            );
        }
        put(r"Software\RegisteredApplications", "AsakoView", CAPS);
        entries
    }
    /// 可重复撤销，白名单来自实际注册表；不写 .ext 默认值、不接触 UserChoice，
    /// 也不尝试猜测用户安装前用的程序。root 参数让回归测试能使用隔离的临时注册表。
    fn remove(root: HKEY) -> anyhow::Result<()> {
        use windows_sys::Win32::Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        };
        let check = |code: u32| match code {
            ERROR_SUCCESS | ERROR_PATH_NOT_FOUND | ERROR_FILE_NOT_FOUND => Ok(()),
            _ => Err(std::io::Error::from_raw_os_error(code as i32)),
        };
        unsafe {
            check(RegDeleteKeyValueW(
                root,
                wide(r"Software\RegisteredApplications").as_ptr(),
                wide("AsakoView").as_ptr(),
            ))?;
            for ext in all() {
                check(RegDeleteTreeW(
                    root,
                    wide(format!(r"Software\Classes\AsakoView.{ext}")).as_ptr(),
                ))?;
            }
            check(RegDeleteTreeW(
                root,
                wide(r"Software\AsakoView\Capabilities").as_ptr(),
            ))?;
        }
        Ok(())
    }
    pub(super) fn unregister() -> anyhow::Result<()> {
        let result = remove(HKEY_CURRENT_USER);
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        }
        result
    }
    #[test]
    fn unregister_preserves_user_defaults_and_other_apps() -> anyhow::Result<()> {
        use std::ptr::null_mut;
        let temp = wide(format!(r"Software\AsakoView-Test-{}", std::process::id()));
        let mut root = null_mut();
        unsafe {
            assert_eq!(
                RegCreateKeyW(HKEY_CURRENT_USER, temp.as_ptr(), &mut root),
                0
            );
            let shared = r"Software\RegisteredApplications";
            let protected = [
                (shared, "Other"),
                (r"Software\Classes\.jpg", ""),
                (r"Software\Classes\Other.jpg", ""),
                (r"Software\AsakoView", "Keep"),
            ];
            let set = |k: &str, n: &str| {
                assert_eq!(
                    RegSetKeyValueW(
                        root,
                        wide(k).as_ptr(),
                        wide(n).as_ptr(),
                        REG_SZ,
                        wide("x").as_ptr().cast(),
                        4
                    ),
                    0
                )
            };
            let exists = |k: &str, n: &str| {
                RegGetValueW(
                    root,
                    wide(k).as_ptr(),
                    wide(n).as_ptr(),
                    RRF_RT_REG_SZ,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) == 0
            };
            for (k, n) in protected {
                set(k, n);
            }
            let entries = plan(Path::new("app.exe"), &["jpg", "pdf"]);
            for (k, n, _) in &entries {
                set(k, n);
            }
            remove(root)?;
            remove(root)?;
            assert!(protected.iter().all(|(k, n)| exists(k, n)));
            assert!(entries.iter().all(|(k, n, _)| !exists(k, n)));
            RegCloseKey(root);
            RegDeleteTreeW(HKEY_CURRENT_USER, temp.as_ptr());
        }
        Ok(())
    }
    const MENU_STATE: &str = r"Software\AsakoView";
    fn image_keys() -> impl Iterator<Item = (String, &'static str, &'static str)> {
        DocumentKind::EXTENSIONS
            .iter()
            .flat_map(|(_, exts)| exts.iter())
            .filter(|ext| crate::picture::candidate(std::path::Path::new(&format!("image.{ext}"))))
            .flat_map(|ext| {
                [
                    ("Edit", "通过AsakoView编辑", "--edit-image"),
                    ("BatchEdit", "通过AsakoView批量编辑", "--batch-edit"),
                ]
                .into_iter()
                .map(move |(verb, label, flag)| {
                    (
                        format!(
                            r"Software\Classes\SystemFileAssociations\.{ext}\shell\AsakoView.{verb}"
                        ),
                        label,
                        flag,
                    )
                })
            })
    }
    fn string(root: HKEY, key: &str, name: &str) -> Option<String> {
        let mut buf = vec![0u16; 32768];
        let mut bytes = (buf.len() * 2) as u32;
        let result = unsafe {
            RegGetValueW(
                root,
                wide(key).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        (result == 0).then(|| {
            String::from_utf16_lossy(&buf[..bytes as usize / 2])
                .trim_end_matches('\0')
                .to_owned()
        })
    }
    fn set(root: HKEY, key: &str, name: &str, value: &str) -> anyhow::Result<()> {
        let data = wide(value);
        let rc = unsafe {
            RegSetKeyValueW(
                root,
                wide(key).as_ptr(),
                wide(name).as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32).into());
        }
        Ok(())
    }

    /// 便携版原位覆盖、应用内静默更新都不调用安装器的注册步骤。只升级本副本
    /// 已登记且仍指向旧主图标的格式；别的便携版、自定义图标和 Windows 默认值不动。
    /// 标记放在 Capabilities 下随撤销一起移除，之后启动不再遍历全部格式。
    fn migrate_icons(root: HKEY, exe: &str) -> anyhow::Result<bool> {
        let old = format!(r#""{exe}",0"#);
        let matches = |key: &str, name: &str, expected: &str| {
            string(root, key, name).is_some_and(|value| value.eq_ignore_ascii_case(expected))
        };
        if !matches(CAPS, "ApplicationIcon", &old) || matches(CAPS, "FileIconsV1", exe) {
            return Ok(false);
        }
        let command = format!(r#""{exe}" "%1""#);
        let mut changed = false;
        for ext in all() {
            let class = format!(r"Software\Classes\AsakoView.{ext}");
            let icon = format!(r"{class}\DefaultIcon");
            if matches(&icon, "", &old)
                && matches(&format!(r"{class}\shell\open\command"), "", &command)
                && matches(
                    &format!(r"{CAPS}\FileAssociations"),
                    &format!(".{ext}"),
                    &format!("AsakoView.{ext}"),
                )
            {
                set(root, &icon, "", &file_icon(exe, ext))?;
                changed = true;
            }
        }
        if matches(CAPS, "ApplicationIcon", &old) {
            set(root, CAPS, "FileIconsV1", exe)?;
        }
        Ok(changed)
    }

    pub(crate) fn upgrade_icons() -> anyhow::Result<()> {
        let exe = std::env::current_exe()?;
        if let Some(path) = exe.to_str()
            && migrate_icons(HKEY_CURRENT_USER, path)?
        {
            unsafe {
                SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
            }
        }
        Ok(())
    }
    fn group_key(key: &str) -> String {
        format!(r"{}\AsakoView.Images", key.rsplit_once('\\').unwrap().0)
    }
    fn target(key: &str, flag: &str, grouped: bool) -> String {
        if grouped {
            let id = if flag == "--edit-image" {
                "01Edit"
            } else {
                "02Batch"
            };
            format!(r"{}\shell\{id}", group_key(key))
        } else {
            key.to_owned()
        }
    }
    fn remove_key(root: HKEY, key: &str) -> anyhow::Result<()> {
        let rc = unsafe { RegDeleteTreeW(root, wide(key).as_ptr()) };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32).into());
        }
        Ok(())
    }
    // On Windows 11 packaged commands also appear in the classic menu. Never install
    // static verbs alongside them; remove the 0.13.0 entries on upgrade.
    fn verbs(root: HKEY, exe: &str, enabled: bool, grouped: bool) -> anyhow::Result<()> {
        let icon = format!(r#""{exe}",0"#);
        for (key, label, flag) in image_keys() {
            let command = format!(r#""{exe}" {flag} "%1""#);
            if (!enabled || grouped)
                && string(root, &format!(r"{key}\command"), "")
                    .is_some_and(|v| v.eq_ignore_ascii_case(&command))
            {
                remove_key(root, &key)?;
            }
            if flag == "--edit-image" {
                let parent = group_key(&key);
                if enabled && grouped {
                    set(root, &parent, "MUIVerb", "AsakoView")?;
                    set(root, &parent, "Icon", &icon)?;
                    set(root, &parent, "SubCommands", "")?;
                } else if string(root, &parent, "Icon")
                    .is_some_and(|v| v.eq_ignore_ascii_case(&icon))
                {
                    remove_key(root, &parent)?;
                }
            }
            if enabled {
                let path = target(&key, flag, grouped);
                let title = verb_title(label, flag, grouped);
                set(root, &format!(r"{path}\command"), "", &command)?;
                set(root, &path, "Icon", &icon)?;
                set(root, &path, "MultiSelectModel", "Document")?;
                set(root, &path, "", title)?;
            }
        }
        Ok(())
    }
    fn verb_title(label: &'static str, flag: &str, grouped: bool) -> &'static str {
        if !grouped {
            tr(label)
        } else if flag == "--edit-image" {
            tr("编辑")
        } else {
            tr("批量编辑")
        }
    }
    fn modern_titles(root: HKEY) -> anyhow::Result<()> {
        for (name, title) in [
            ("ImageEditTitle", tr("通过AsakoView编辑")),
            ("ImageBatchTitle", tr("通过AsakoView批量编辑")),
            ("ImageEditShort", tr("编辑")),
            ("ImageBatchShort", tr("批量编辑")),
        ] {
            set(root, MENU_STATE, name, title)?;
        }
        Ok(())
    }

    // 注册命令可能已被另一份便携版接管，逐项核对完整命令而不是只看全局开关。
    // 只改现有标题，不补齐缺项、不改样式、图标、命令或菜单提供者。
    fn classic_titles(root: HKEY, exe: &str, grouped: bool) -> anyhow::Result<bool> {
        let mut changed = false;
        for (key, label, flag) in image_keys() {
            let path = target(&key, flag, grouped);
            let command = format!(r#""{exe}" {flag} "%1""#);
            if string(root, &format!(r"{path}\command"), "")
                .is_some_and(|v| v.eq_ignore_ascii_case(&command))
                && string(root, &path, "").is_some()
            {
                set(root, &path, "", verb_title(label, flag, grouped))?;
                changed = true;
            }
        }
        Ok(changed)
    }

    pub(super) fn refresh_titles() -> anyhow::Result<()> {
        let root = HKEY_CURRENT_USER;
        if !preference("ImageContextMenu", "on") {
            return Ok(());
        }
        let exe = std::env::current_exe()?;
        if preference("ImageMenuProvider", "explorer") {
            // installed 核对两个包的 EffectiveExternalPath，绝不在切语言时调用 install。
            if !explorer::installed(exe.parent().unwrap())? {
                return Ok(());
            }
            modern_titles(root)?;
        } else if !classic_titles(
            root,
            &exe.to_string_lossy(),
            preference("ImageMenuStyle", "grouped"),
        )? {
            return Ok(());
        }
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        }
        Ok(())
    }

    fn preference(name: &str, value: &str) -> bool {
        string(HKEY_CURRENT_USER, MENU_STATE, name).as_deref() == Some(value)
    }
    pub(super) fn menu_status() -> ImageMenu {
        let mut status = ImageMenu {
            grouped: preference("ImageMenuStyle", "grouped"),
            ..Default::default()
        };
        let Ok(exe) = std::env::current_exe() else {
            return status;
        };
        status.modern = exe
            .parent()
            .is_some_and(|dir| explorer::installed(dir).unwrap_or(false));
        status.enabled = if status.modern && preference("ImageMenuProvider", "explorer") {
            preference("ImageContextMenu", "on")
        } else {
            image_keys().all(|(key, _, flag)| {
                let path = target(&key, flag, status.grouped);
                string(HKEY_CURRENT_USER, &format!(r"{path}\command"), "").is_some_and(|v| {
                    v.eq_ignore_ascii_case(&format!(r#""{}" {flag} "%1""#, exe.display()))
                })
            })
        };
        status
    }
    pub(super) fn menu(enabled: bool, grouped: bool, setup: bool) -> anyhow::Result<()> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().unwrap();
        let modern = enabled
            && explorer::available(dir)
            && ((!setup && explorer::installed(dir).unwrap_or(false))
                || match explorer::install(dir) {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("Explorer integration: {e:#}");
                        explorer::installed(dir).unwrap_or(false)
                    }
                });
        let root = HKEY_CURRENT_USER;
        verbs(
            root,
            exe.to_str()
                .ok_or_else(|| anyhow::anyhow!(tr("程序路径不能转换为 Windows 注册表字符串")))?,
            enabled && !modern,
            grouped,
        )?;
        if modern {
            modern_titles(root)?;
        }
        set(
            root,
            MENU_STATE,
            "ImageMenuStyle",
            if grouped { "grouped" } else { "direct" },
        )?;
        set(
            root,
            MENU_STATE,
            "ImageMenuProvider",
            if modern { "explorer" } else { "classic" },
        )?;
        set(
            root,
            MENU_STATE,
            "ImageContextMenu",
            if enabled { "on" } else { "off" },
        )?;
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        }
        Ok(())
    }
    #[test]
    fn shell_verbs_quote_paths_and_remove_only_our_copy() -> anyhow::Result<()> {
        let temp = wide(format!(
            r"Software\AsakoView-Menu-Test-{}",
            std::process::id()
        ));
        let mut root = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                RegCreateKeyW(HKEY_CURRENT_USER, temp.as_ptr(), &mut root),
                0
            );
        }
        let exe = r"C:\Program Files\AsakoView\asako-view.exe";
        verbs(root, exe, true, false)?;
        verbs(root, "other.exe", false, false)?;
        for (key, _, flag) in image_keys() {
            assert!(!key.contains(".pdf"));
            assert_eq!(
                string(root, &format!(r"{key}\command"), "").unwrap(),
                format!(r#""{exe}" {flag} "%1""#)
            );
        }
        let key = image_keys().next().unwrap().0;
        set(root, &key, "", "旧标题")?;
        assert!(!classic_titles(root, "other.exe", false)?);
        assert_eq!(string(root, &key, "").as_deref(), Some("旧标题"));
        assert!(classic_titles(root, exe, false)?);
        assert_eq!(
            string(root, &key, "").as_deref(),
            Some(tr("通过AsakoView编辑"))
        );
        verbs(root, exe, true, true)?;
        verbs(root, "other.exe", false, false)?;
        for (key, _, flag) in image_keys() {
            let path = target(&key, flag, true);
            assert_eq!(string(root, &key, ""), None);
            assert_eq!(
                string(root, &group_key(&key), "SubCommands").as_deref(),
                Some("")
            );
            assert_eq!(
                string(root, &format!(r"{path}\command"), "").unwrap(),
                format!(r#""{exe}" {flag} "%1""#)
            );
        }
        verbs(root, exe, true, false)?;
        assert!(image_keys().all(|(k, _, _)| string(root, &group_key(&k), "MUIVerb").is_none()));
        verbs(root, exe, false, false)?;
        assert!(image_keys().all(|(k, _, _)| string(root, &k, "").is_none()));
        unsafe {
            RegCloseKey(root);
            RegDeleteTreeW(HKEY_CURRENT_USER, temp.as_ptr());
        }
        Ok(())
    }
    /// 安装升级保留用户已注册的格式，只更新本程序的命令，不改变 Windows 的默认选择。
    pub(super) fn integration(selected: Option<&str>) -> anyhow::Result<()> {
        let read = |key: &str, name: &str| string(HKEY_CURRENT_USER, key, name);
        if let Some(value) = selected {
            let mut formats = HashSet::new();
            for ext in value.split(',').filter(|s| !s.is_empty()) {
                formats.insert(
                    all()
                        .find(|&e| e == ext)
                        .ok_or_else(|| anyhow::anyhow!("无效格式"))?,
                );
            }
            for ext in all() {
                if read(&format!(r"{CAPS}\FileAssociations"), &format!(".{ext}"))
                    == Some(format!("AsakoView.{ext}"))
                {
                    formats.insert(ext);
                }
            }
            if read(MENU_STATE, "ImageContextMenu").as_deref() != Some("off") {
                menu(true, preference("ImageMenuStyle", "grouped"), true)?;
            }
            if !formats.is_empty() {
                register(&formats.into_iter().collect::<Vec<_>>())?;
            }
        } else {
            // 同机可能还有另一份便携版。卸载旧安装时只撤销仍指向自身的集成。
            let exe = std::env::current_exe()?.display().to_string();
            if read(CAPS, "ApplicationIcon")
                .is_some_and(|s| s.eq_ignore_ascii_case(&format!(r#""{exe}",0"#)))
            {
                unregister()?;
            }
            verbs(HKEY_CURRENT_USER, &exe, false, false)?;
            explorer::remove(Path::new(&exe).parent().unwrap())?;
            autostart::remove_if_owned()?;
            // 清理本程序写入的右键菜单状态键值，避免卸载后残留孤立注册表项。
            if read(CAPS, "ApplicationIcon").is_none() {
                let _ = remove_key(HKEY_CURRENT_USER, MENU_STATE);
            }
        }
        Ok(())
    }
    pub(super) fn register(selected: &[Ext]) -> anyhow::Result<()> {
        let exe = std::env::current_exe()?;
        anyhow::ensure!(
            exe.to_str().is_some(),
            tr("程序路径不能转换为 Windows 注册表字符串")
        );
        for (key, name, data) in plan(&exe, selected) {
            set(HKEY_CURRENT_USER, &key, &name, &data)?;
        }
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        }
        Ok(())
    }
    #[test]
    fn upgrade_only_replaces_our_legacy_file_icons() -> anyhow::Result<()> {
        let temp = wide(format!(
            r"Software\AsakoView-Icons-Test-{}",
            std::process::id()
        ));
        let mut root = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                RegCreateKeyW(HKEY_CURRENT_USER, temp.as_ptr(), &mut root),
                0
            );
        }
        let exe = r"D:\我的 应用\asako-view.exe";
        let old = format!(r#""{exe}",0"#);
        let icon = |ext: &str| format!(r"Software\Classes\AsakoView.{ext}\DefaultIcon");
        for (key, name, value) in plan(Path::new(exe), &["pdf", "jpg", "txt"]) {
            let data = if key.ends_with(r"\DefaultIcon") {
                &old
            } else {
                &value
            };
            set(root, &key, &name, data)?;
        }
        set(root, &icon("jpg"), "", "custom.ico")?;
        set(
            root,
            r"Software\Classes\AsakoView.txt\shell\open\command",
            "",
            "other.exe",
        )?;
        assert!(!migrate_icons(root, "another.exe")?);
        assert!(migrate_icons(root, exe)?);
        assert!(!migrate_icons(root, exe)?);
        assert_eq!(string(root, &icon("pdf"), ""), Some(file_icon(exe, "pdf")));
        assert_eq!(
            string(root, &icon("jpg"), "").as_deref(),
            Some("custom.ico")
        );
        assert_eq!(string(root, &icon("txt"), ""), Some(old.clone()));
        assert_eq!(string(root, &icon("png"), ""), None);
        assert_eq!(string(root, CAPS, "ApplicationIcon"), Some(old));
        remove(root)?;
        assert_eq!(string(root, CAPS, "FileIconsV1"), None);
        unsafe {
            RegCloseKey(root);
            RegDeleteTreeW(HKEY_CURRENT_USER, temp.as_ptr());
        }
        Ok(())
    }

    #[test]
    fn registration_is_additive_and_quotes_both_paths() {
        let entries = plan(Path::new(r"D:\我的 应用\asako-view.exe"), &["pdf", "jpg"]);
        for (ext, id) in [("pdf", 101), ("jpg", 102)] {
            assert!(entries.contains(&(
                format!(r"Software\Classes\AsakoView.{ext}\DefaultIcon"),
                String::new(),
                format!(r#""D:\我的 应用\asako-view.exe",-{id}"#),
            )));
        }
        for ext in ["svg", "avif", "png", "dng", "exr"] {
            assert_eq!(file_icon("reader.exe", ext), file_icon("reader.exe", "jpg"));
        }
        for ext in ["csv", "tsv", "xls"] {
            assert_eq!(
                file_icon("reader.exe", ext),
                file_icon("reader.exe", "xlsx")
            );
        }
        assert_eq!(
            all()
                .map(|ext| file_icon("reader.exe", ext))
                .collect::<HashSet<_>>()
                .len(),
            9
        );
        assert!(entries.iter().all(
            |(key, _, _)| key.starts_with(r"Software\Classes\AsakoView.")
                || key.starts_with(r"Software\AsakoView\Capabilities")
                || key == r"Software\RegisteredApplications"
        ));
        assert_eq!(
            entries
                .iter()
                .filter(|(k, _, cmd)| k.ends_with(r"\shell\open\command")
                    && cmd == r#""D:\我的 应用\asako-view.exe" "%1""#)
                .count(),
            2
        );
        assert_eq!(
            entries
                .iter()
                .filter(|(k, _, _)| k.ends_with("FileAssociations"))
                .count(),
            2
        );
        assert_eq!(
            entries.last().unwrap().0,
            r"Software\RegisteredApplications"
        );
    }
}
#[cfg(windows)]
pub fn refresh_menu_titles() -> anyhow::Result<()> {
    windows::refresh_titles()
}

#[cfg(windows)]
pub(crate) use windows::upgrade_icons;

#[cfg(windows)]
pub fn setup() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    let Some(arg) = args.next() else {
        return Ok(false);
    };
    let value = arg.to_string_lossy();
    if let Some(formats) = value.strip_prefix("--register-formats=") {
        i18n::startup_language();
        // 老安装器不带第二参数；除非用户明确选择，保留已有自启设置。
        let startup = args.next();
        anyhow::ensure!(args.next().is_none(), "无效的安装参数");
        match startup.as_deref().and_then(|s| s.to_str()) {
            Some("--autostart=on") => autostart::setup(true)?,
            Some("--autostart=off") => autostart::setup(false)?,
            None if startup.is_none() => {}
            _ => anyhow::bail!("无效的自启动选项"),
        }
        windows::integration(Some(formats))?;
    } else if value == "--remove-integration" && args.next().is_none() {
        windows::integration(None)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

#[derive(Default, Clone, Copy)]
struct ImageMenu {
    enabled: bool,
    grouped: bool,
    modern: bool,
}

#[derive(Default)]
pub struct Page {
    image_menu: ImageMenu,
    current: HashMap<Ext, Current>,
    // 记录本次请求而非当前勾选项，用户在系统界面返回后可核对尚未生效的格式。
    requested: Vec<Ext>,
    selected: Option<HashSet<Ext>>,
    group: usize,
    loading: bool,
    confirm_remove: bool,
    message: String,
}
impl Page {
    fn selected(&self) -> HashSet<Ext> {
        self.selected
            .clone()
            .unwrap_or_else(|| COMMON.iter().copied().collect())
    }
}
fn button(live: bool, label: impl Into<String>, selected: bool, cx: &Cx) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    row()
        .id(gpui::SharedString::from(format!("assoc-{label}")))
        .px_2()
        .h(px(30.))
        .justify_center()
        .rounded_md()
        .text_size(ui_size(12.))
        .when(selected, |d| d.bg(t.soft).text_color(t.accent))
        .when(live, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(t.chrome).text_color(t.accent))
        })
        .child(label)
}
fn mark(selected: bool, t: Theme) -> Div {
    row()
        .size(px(15.))
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if selected { t.accent } else { t.muted })
        .when(selected, |d| {
            d.bg(t.accent)
                .child(icon("check", 12.).text_color(t.on_accent()))
        })
}
impl WorkspaceWindow {
    #[cfg(windows)]
    fn set_image_menu(&mut self, enable: bool, grouped: bool, cx: &mut Cx) {
        if self.associations.loading || app(cx).isolated() {
            return;
        }
        self.associations.loading = true;
        let job = cx.background_spawn(async move { windows::menu(enable, grouped, false) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.associations.loading = false;
                if let Err(e) = result {
                    this.notify(e.to_string(), cx);
                }
                this.refresh_associations(cx);
            });
        })
        .detach();
        cx.notify();
    }
    pub fn refresh_associations(&mut self, cx: &mut Cx) {
        if self.associations.loading || app(cx).isolated() {
            return;
        }
        self.associations.loading = true;
        #[cfg(windows)]
        {
            // 查询 shell 可能唤醒系统组件；全部扩展名不能在设置页绘制线程排队。
            let job = cx.background_spawn(async move {
                (
                    windows::menu_status(),
                    all()
                        .map(|e| (e, windows::current(e)))
                        .collect::<HashMap<_, _>>(),
                )
            });
            cx.spawn(async move |this, cx| {
                let (menu, current) = job.await;
                let _ = this.update(cx, |this, cx| {
                    this.associations.loading = false;
                    this.associations.image_menu = menu;
                    this.associations.current = current;
                    cx.notify();
                });
            })
            .detach();
        }
    }
    fn register_types(&mut self, exts: Vec<Ext>, cx: &mut Cx) {
        if app(cx).isolated() || exts.is_empty() || self.associations.loading {
            return;
        }
        self.associations.loading = true;
        self.associations.message = tr("正在注册…").into();
        #[cfg(windows)]
        {
            let n = exts.len();
            self.associations.requested.clear();
            let mut requested = exts.clone();
            requested.sort_unstable();
            let job = cx.background_spawn(async move { windows::register(&exts) });
            cx.spawn(async move |this, cx| {
                let result = job.await;
                let _ = this.update(cx, |this, cx| {
                    this.associations.loading = false;
                    this.associations.message = match result {
                        Ok(()) => {
                            this.associations.requested = requested;
                            this.refresh_associations(cx);
                            cx.open_url("ms-settings:defaultapps?registeredAppUser=AsakoView");
                            trf!("已注册 {n} 种格式，请在 Windows 中确认默认应用。", [n])
                        }
                        Err(e) => trf!("注册未完成：{e}", [e]),
                    };
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }
    #[cfg(windows)]
    fn unregister_types(&mut self, cx: &mut Cx) {
        if app(cx).isolated() || self.associations.loading {
            return;
        }
        self.associations.confirm_remove = false;
        self.associations.requested.clear();
        self.associations.loading = true;
        self.associations.message = tr("正在撤销注册…").into();
        let job = cx.background_spawn(async { windows::unregister() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.associations.loading = false;
                this.associations.message = match result {
                    Ok(()) => tr("已撤销 AsakoView 注册。请在系统默认应用中确认打开方式。").into(),
                    Err(e) => trf!("未能完全撤销：{e}", [e]),
                };
                this.refresh_associations(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn association_page(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let a = &self.associations;
        let selected = a.selected();
        let enabled = live && !a.loading;
        let n = all().count();
        let assigned = a.current.values().filter(|v| v.ours).count();
        let current = if a.loading {
            tr("正在读取…").into()
        } else {
            trf!("默认使用 AsakoView   {assigned} / {n}", [assigned, n])
        };
        let pending: Vec<_> = a
            .requested
            .iter()
            .copied()
            .filter(|&e| !a.current.get(e).is_some_and(|c| c.ours))
            .collect();
        let check_result = if a.loading || a.requested.is_empty() {
            None
        } else if pending.is_empty() {
            Some(tr("所选格式已全部默认使用 AsakoView").to_string())
        } else {
            let count = pending.len();
            let mut list = pending
                .iter()
                .take(10)
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join("  ");
            if count > 10 {
                list.push_str(" …");
            }
            Some(trf!(
                "仍需在 Windows 确认 {count} 种格式：{list}",
                [count, list]
            ))
        };
        let mut options = row().gap_1().flex_wrap().flex_none();
        let groups = std::iter::once((tr("常用"), COMMON)).chain(
            DocumentKind::EXTENSIONS.iter().map(|&(k, e)| {
                (
                    if e == DocumentKind::SYSTEM_IMAGES {
                        tr("系统图像")
                    } else {
                        group(k)
                    },
                    e,
                )
            }),
        );
        let mut extensions = COMMON;
        for (i, (title, list)) in groups.enumerate() {
            if i == a.group {
                extensions = list;
            }
            let label = format!("{title} {}", list.len());
            options = options.child(button(live, label, i == a.group, cx).when(live, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.associations.group = i;
                    cx.notify();
                }))
            }));
        }
        let mut shortcuts = row().gap_1().flex_wrap().flex_none();
        for (i, label) in [tr("常用格式"), tr("全选"), tr("清空")]
            .into_iter()
            .enumerate()
        {
            shortcuts = shortcuts.child(button(live, label, false, cx).when(live, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.associations.selected = Some(match i {
                        0 => COMMON.iter().copied().collect(),
                        1 => all().collect(),
                        _ => HashSet::new(),
                    });
                    cx.notify();
                }))
            }));
        }
        shortcuts = shortcuts.child(div().flex_1());
        for (all_types, label) in [
            (false, trf!("关联所选 ({})", selected.len())),
            (true, trf!("关联全部 ({n})", [n])),
        ] {
            let active = enabled && (all_types || !selected.is_empty());
            shortcuts = shortcuts.child(
                button(false, label, false, cx)
                    .border_1()
                    .border_color(t.line)
                    .when(!all_types, |d| d.bg(t.accent).text_color(t.on_accent()))
                    .when(!active, |d| d.opacity(0.55))
                    .when(active, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let exts = if all_types {
                                    all().collect()
                                } else {
                                    this.associations.selected().into_iter().collect()
                                };
                                this.register_types(exts, cx);
                            }))
                    }),
            );
        }
        let mut list = col()
            .flex_none()
            .rounded(px(12.))
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .p_2();
        let checked = extensions.iter().all(|e| selected.contains(e));
        list = list.child(
            row()
                .id("assoc-header")
                .h(px(32.))
                .px_2()
                .gap_2()
                .text_color(t.muted)
                .text_size(ui_size(12.))
                .child(mark(checked, t))
                .child(div().w(px(119.)).child(tr("本组扩展名")))
                .child(tr("当前默认应用"))
                .when(live, |r| {
                    r.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut new = this.associations.selected();
                            for &ext in extensions {
                                if checked {
                                    new.remove(ext);
                                } else {
                                    new.insert(ext);
                                }
                            }
                            this.associations.selected = Some(new);
                            cx.notify();
                        }))
                }),
        );
        for &ext in extensions {
            let c = a.current.get(ext);
            let checked = selected.contains(ext);
            let ours = c.is_some_and(|v| v.ours);
            let app = c.map_or_else(|| "…".into(), |v| v.app.clone());
            list = list.child(
                row()
                    .id(gpui::SharedString::from(format!("extension-{ext}")))
                    .h(px(32.))
                    .flex_none()
                    .px_2()
                    .gap_2()
                    .rounded_md()
                    .child(mark(checked, t))
                    .child(mono(cx).w(px(119.)).child(format!(".{ext}")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if ours { t.accent } else { t.ink })
                            .child(app),
                    )
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.bg(t.chrome))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut new = this.associations.selected();
                                if !new.remove(ext) {
                                    new.insert(ext);
                                }
                                this.associations.selected = Some(new);
                                cx.notify();
                            }))
                    }),
            );
        }
        // 分组来自统一格式表，提示不依赖分组排序。
        let hint = if extensions == DocumentKind::SYSTEM_IMAGES {
            Some(tr(
                "需要 Windows 安装对应解码器。建议先试开样片，再关联这些格式。",
            ))
        } else if extensions.contains(&"pptx") {
            Some(tr(
                "PPTX 离线阅读，旧版 PPT 提供基础预览。仅在主动选择时调用本机转换器。",
            ))
        } else if extensions.contains(&"epub") {
            Some(tr(
                "完整排版通常需要 Calibre。扫描版和图片漫画可能没有文字层。",
            ))
        } else {
            None
        };
        let label = if a.confirm_remove {
            tr("取消撤销")
        } else {
            tr("撤销注册")
        };
        let revoke = button(enabled, label, false, cx).when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| {
                this.associations.confirm_remove = !this.associations.confirm_remove;
                cx.notify();
            }))
        });
        let confirm = a.confirm_remove.then(|| {
            let action = button(enabled, tr("确认全部撤销"), true, cx).when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    #[cfg(windows)]
                    this.unregister_types(cx);
                }))
            });
            row().p_2().rounded_md().bg(t.soft).gap_2()
                .child(div().flex_1().child(tr("删除便携版前，请先在系统里为常用格式选好其他应用。撤销仅清理本程序的注册，不能恢复历史默认值。")))
                .child(action)
        });
        let menu = a.image_menu;
        let mut modes = row()
            .p(px(3.))
            .gap_1()
            .rounded_lg()
            .bg(t.elevated)
            .border_1()
            .border_color(t.line);
        for (grouped, label) in [(false, tr("直接显示")), (true, tr("收纳到子菜单"))] {
            let active = menu.grouped == grouped;
            let clickable = enabled && !active;
            modes = modes.child(
                button(clickable, label, active, cx)
                    .when(active, |b| b.font_weight(FontWeight::SEMIBOLD))
                    .when(clickable, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            #[cfg(windows)]
                            this.set_image_menu(true, grouped, cx);
                        }))
                    }),
            );
        }
        col()
            .p_4()
            .gap_3()
            .flex_none()
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tr("图片右键菜单"))
                                    .when(menu.enabled && !menu.modern, |d| {
                                        d.child(
                                            div()
                                                .ml_2()
                                                .text_size(ui_size(12.))
                                                .text_color(t.muted)
                                                .child(tr("仅经典菜单")),
                                        )
                                    }),
                            )
                            .child(div().text_size(ui_size(12.)).text_color(t.muted).child(
                                if menu.grouped {
                                    tr("AsakoView › 编辑 · 批量编辑")
                                } else {
                                    tr("通过AsakoView编辑 · 通过AsakoView批量编辑")
                                },
                            )),
                    )
                    .when(menu.enabled, |d| d.child(modes))
                    .child(
                        button(
                            enabled,
                            if menu.enabled {
                                tr("移除菜单")
                            } else {
                                tr("添加菜单")
                            },
                            !menu.enabled,
                            cx,
                        )
                        .when(enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                #[cfg(windows)]
                                this.set_image_menu(
                                    !this.associations.image_menu.enabled,
                                    this.associations.image_menu.grouped,
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
            .child(div().h(px(1.)).bg(t.line))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(current))
                    .child(div().flex_1())
                    .child(revoke)
                    .child(button(enabled, tr("刷新"), false, cx).when(enabled, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.refresh_associations(cx)))
                    }))
                    .child(
                        button(live, tr("系统默认应用 ↗"), true, cx).when(live, |b| {
                            b.on_click(|_, _, cx| {
                                cx.open_url("ms-settings:defaultapps?registeredAppUser=AsakoView")
                            })
                        }),
                    ),
            )
            .child(div().text_size(ui_size(12.)).text_color(t.muted).child(tr(
                "勾选要注册的格式，随后在 Windows 中确认默认应用。未勾选的格式保持不变。",
            )))
            .children(confirm)
            .child(shortcuts)
            .when_some(
                check_result.or_else(|| (!a.message.is_empty()).then(|| a.message.clone())),
                |d, msg| d.child(div().text_color(t.accent).child(msg)),
            )
            .child(options)
            .children(hint.map(|text| {
                div()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(text)
            }))
            .child(list)
    }
}
#[test]
fn registration_matches_file_dispatch() {
    let mut seen = HashSet::new();
    for &(kind, list) in DocumentKind::EXTENSIONS {
        for ext in list {
            assert!(seen.insert(*ext));
            assert_eq!(
                DocumentKind::from_path(Path::new(&format!("x.{ext}"))),
                Some(kind)
            );
        }
    }
    assert!(COMMON.iter().all(|e| seen.contains(e)));
}
