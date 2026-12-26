# 软件更新、数据备份与版本迁移

AsakoView 把程序本体和你的个人设置、阅读进度、收藏夹、本地标注与插件完全分开存放，无论是日常升级还是换一台电脑使用，都非常省心安全。

---

## 一、在软件内检查与安装更新

打开 **设置 → 关于 → 软件更新**：

- **启动自动检查与一键提醒**：常规启动 2 秒后会在后台静默检查一次是否有新版本（可在设置中关闭「启动时检查更新」，随时手动点击「检查更新」；`--safe-mode` 安全模式下不自动检查；历史旧更新目录的本地清理与联网开关解耦，关闭自动检查仍会清理已完成或过期的本地暂存）。若发现新版本，**首页**与**窗口标题栏**会直接出现醒目的「查看更新」按钮，点击即可一键跳转到「设置 → 关于」更新界面；检查只拉取版本信息，**不会未经允许自动下载或替换程序**。
- **自由选择下载线路**：支持 **国内优先**（默认优先通过公开加速代理 `gh-proxy.org` 下载，连接或校验失败自动切回 GitHub）、**仅国内镜像** 和 **仅 GitHub** 三种策略。
- **签名增量更新**：对于使用同一更新签名公钥的安装版和便携版，如果新旧版本之间存在增量补丁，界面会优先提供体积极小的 **增量更新**（自动用本机旧文件重建新版，无需手动解压）；如果跨版本或原文件有过改动，则自动提供完整包。已下载包若被手动移走，点击操作时会自动恢复为可重新下载状态。
- **一键重启安装**：下载并校验签名与哈希通过后，点击 **重启安装**（若当前包不支持原地安装则显示 **打开目录**）。这里重启的是 AsakoView，不是电脑。程序会先走统一的未保存内容与本地标注落盘检查，随后原子进入「准备重启」状态并由更新助手安全替换同目录下的 `asako-view.exe` 和 `pdfium.dll` 再自动拉起新版（系统安装版在收到新版首窗回执后由维护助手安全清理同一安装目录下已完成的历史暂存；拒绝授权则解除锁定继续正常编辑）。你的设置、书签、收藏、电子书副本、插件以及可选 Calibre 都不会受影响。
- **系统安装版的权限**：下载、重建文件和校验在 `%LOCALAPPDATA%\AsakoView\updates` 中完成。重启安装时，Windows 可能要求确认权限。取消授权时原阅读器继续运行。系统安装助手只替换程序和 PDF 引擎；需要更新助手本身或安装选项时请重新运行安装包。
- **更新失败恢复**：更新助手替换前会自动把旧程序备份到同目录临时更新文件夹的 `previous` 中；如果替换异常，助手会自动尝试恢复旧版并记录 `update-error.txt`；若新版已拉起但 60 秒内未收到首窗回执，助手会保留 `previous` 目录且不强制结束进程，方便人工核查或从 `previous` 手动恢复旧程序。

> 源码自行编译的开发版默认不覆盖工作区目录：点击下载后可通过 **打开目录** 查看已下载文件（位于 `%LOCALAPPDATA%\AsakoView\updates`），手动解压到独立可写目录即可运行。

---

## 二、用户数据存放与 `.asakoviewbak` 一键备份

你的所有个人数据默认统一存放在系统用户目录 **`%APPDATA%\AsakoView\`**，与程序解压目录完全隔离：

| 文件 / 目录 | 保存内容 |
| :--- | :--- |
| `settings.toml` | 主题、字体、快捷键、外部图片编辑器、阅读偏好、独立工作区、窗口会话、收藏夹、最近打开与阅读位置 |
| `annotations.toml` | 本地标注笔记库 |
| `plugins\` | 你手动安装的个人插件与主题包 |
| `plugin-data\`、`view-data\` | 扩展脚本和页面各自的数据，卸载时保留，换机需另行备份 |
| `books\` | 电子书分页阅读副本 |
| `presentations\` | 演示文稿（PPT / PPTX）分页阅读副本与缓存 |
| `backups\` | 导入备份前自动留存的回滚快照 |

### 导出与导入备份
打开 **文件菜单** 或 **设置 → 系统与数据**：

- **导出备份（`.asakoviewbak`）**：一键打包你的设置、本地标注与个人插件为标准 ZIP 备份文件（不包含你的文档原件、电子书副本与未保存草稿）。
- **导入备份**：支持 `.asakoviewbak`，也直接兼容早期版本的 `.asakobak` 文件。导入前会校验压缩包完整性并展示内含标注书本数与插件数，确认后会自动把当前数据先快照一份到 `backups\` 目录再替换并全窗热重载；如果不满意随时可从 `backups\` 导回。
- **扩展授权**：导入后需重新启用 API 2 扩展并选择扩展主页和文件接管规则。独立存放的脚本数据和 WebView2 本地数据不随备份迁移。
- **外部图片编辑器**：导入保留本机选择的程序和看图时的 `Ctrl+E` 偏好。换电脑后，请到 **设置 → 系统与数据** 重新选择本机的 `.exe`。
- *注意：备份中可能包含插件脚本，请仅导入你信任来源的备份文件。开机自启开关保留本机独立设置，不随跨机备份强制覆盖。*

---

## 三、从旧版升级

**推荐安装版**：保存文档后运行新版安装程序（例如 `AsakoView-v1.3.3-Setup-x64.exe`），无需重启电脑。默认安装到 `C:\Program Files\AsakoView`（随系统盘调整），需要 Windows 管理员确认。程序和开始菜单入口供本机所有用户使用；阅读进度、文件注册和自启动是个人设置。

- **从 0.18.0 或更早版本升级**：按 `Ctrl+Q`，或右击系统托盘图标选择「退出 AsakoView」。只点窗口的 × 可能仍在后台运行。若向导已经提示文件占用，退出后直接点「重试」即可。
- **从 0.18.1 及以后版本升级**：安装器能识别目标目录的托盘时，会询问是否请求正常退出。若有未保存的修改，先回阅读器处理。向导停在占用提示时，处理完再点「重试」。不会强制结束进程，也不会退出其他目录的便携版。
- **文件仍在使用**：根据提示的完整路径，确认其他登录用户是否也打开了这个版本。右键组件被占用时先关闭相关菜单，稍后再试。若文件不可写，请检查安装目录权限。不要忽略错误继续覆盖。
- **首次安装**：可选桌面快捷方式、开机自启动和文件格式。开机自启动默认不勾选；已存在的启动项会回显，可在「设置 → 系统与数据」中改为启动后最小化到托盘。
- **从 0.12.0 每用户安装版切换**：先记下已选的自启、快捷方式和格式，退出后从 Windows「已安装的应用」卸载旧安装，再运行新安装包重新勾选。安装器变更了安装范围，只更新主程序不能迁移卸载信息或部署系统更新助手。卸载不移除个人设置、标注和收藏。
- **文件关联**：安装器会迁移原有的 AsakoView 注册。原来已经选用同一 AsakoView 格式标识的文件可继续双击打开。若要把其他应用的默认格式改给 AsakoView，在应用内注册后会直接前往系统确认；交互安装的完成页也提供此入口。静默更新不会弹出确认页。卸载从 Windows 的「已安装的应用」进入，保留个人数据。

**从便携版迁移**：先复制旧程序目录中另放的个人插件、可选组件或文档。确认新程序工作后再移除旧目录，不要用旧版「撤销注册」删除刚更新的关联。以前自行创建的快捷方式和开机启动命令请检查是否仍指向旧路径。

**继续用便携版或从更早版本升级**：

1. 新版 Windows 主程序文件名已统一为 **`asako-view.exe`**。请先完整退出旧版本（包括系统托盘），将新版便携包解压到新的干净文件夹后启动。
2. 你的个人设置、阅读进度、收藏夹、本地标注与 `%APPDATA%\AsakoView\plugins\` 下的用户插件都会自动沿用；如果你以前把插件放在旧程序同级 `plugins\` 目录下，将其手动复制过来即可。
3. 桌面快捷方式、**文件关联**（设置 → 文件关联）与**开机自动启动**（设置 → 系统与数据）指向的是程序路径，换到新目录后请重新操作一次确认生效。
4. 备份格式改为 `.asakoviewbak`，旧 `.asakobak` 文件无需改名即可直接导入。自定义环境变量优先识别 `ASAKOVIEW_PDFIUM_PATH` 和 `ASAKOVIEW_EBOOK_CONVERT`（未设置时仍兼容旧的 `ASAKO_*` 变量）。

---

<details>
<summary><strong>维护者参考：安装包、便携包与签名发布流程</strong></summary>

### 仅本机使用的便携包
在仓库根目录运行 `cargo build --locked --release -p asakoview-app`，将 `target/release/asako-view.exe` 与 `runtime/pdfium.dll`（连同对应版本 PDFium 许可证声明）放入独立目录即可便携运行。个人配置与可选 Calibre 不打入便携包。

### 私密开发，公开发布

可以在私密仓库阶段完成打包、签名、验签和本地更新演练（`.\scripts\test-update.ps1` 验证便携版，`.\scripts\test-update.ps1 -Installed` 验证系统安装版，后者可能触发 UAC）。正式客户端不带账户、令牌或私钥，默认读取 [最新 Release 的 update.json](https://github.com/AsaMisogi/Asako-View/releases/latest/download/update.json)。未公开、没有正式 Release 或缺少清单时，匿名客户端拿不到更新。不要把私有仓库令牌嵌进程序。

**0.12.0 是本签名序列的首个完整基线**，旧的无签名版本需手动换一次。仓库公开后，发布新版本 `vX.Y.Z` 正式 Release 时上传下列附件并设为 Latest（不要用草稿或预发布，不要改文件名）：

- `AsakoView-vX.Y.Z-Setup-x64.exe`：含系统更新助手的安装版。
- `AsakoView-vX.Y.Z-win64.zip`：便携版，也是更新器的完整包。
- `update.json`：签名清单，须与上述 ZIP 来自同一次构建。
- `AsakoView-v<Base>-to-vX.Y.Z-win64.zip`（如提供 `-BaseRelease`）：从上一同钥签名基线生成的增量包。以后每次发版也请将同一构建生成的补丁一并上传。

发布后，用无登录状态访问上面的链接；在安装版中选「仅 GitHub」检查更新。同版应提示已是最新。下次升版本时，沿用同一证书和仓库，把这一版附件目录作为 `-BaseRelease`。在本地保留历次签名产物；如有生成增量附件，将它与新版本的上述三件一起上传，再用上一版实际检查更新。

### 正式签名发布（Windows x64 / PowerShell 7.2+）
1. 首次在发布机当前用户「个人」证书库准备独立的 RSA 3072 签名证书（用于校验 `update.json` 清单，不同于 Windows Authenticode），并离线妥善备份导出的 PFX 私钥：
   ```powershell
   $cert = New-SelfSignedCertificate -Type Custom -Subject 'CN=AsakoView Update Signing v1' `
     -CertStoreLocation Cert:\CurrentUser\My -KeyAlgorithm RSA -KeyLength 3072 `
     -KeyUsage DigitalSignature -KeyExportPolicy Exportable -NotAfter (Get-Date).AddYears(10)
   $cert.Thumbprint
   ```
2. 执行 `.\scripts\fetch-pdfium.ps1` 确保 `runtime/pdfium.dll` 和 `runtime/PDFium` 许可证齐备。需要 EXE 安装版时使用 Inno Setup 7（含简中、繁中和日文语言文件），按实际位置指定 ISCC.exe；省略 `-Iscc` 则只打便携和更新包。
   ```powershell
   $repo = 'AsaMisogi/Asako-View'
   $iscc = 'C:\Program Files\Inno Setup 7\ISCC.exe'
   $thumb = '证书40位指纹'
   # 首次基线完整包
   .\scripts\build-release.ps1 -Repository $repo -Thumbprint $thumb -Iscc $iscc
   # 后续版本（生成完整包 + 与上一版基线的 BSDIFF 增量补丁 + 签名 update.json）
   .\scripts\build-release.ps1 -Repository $repo -Thumbprint $thumb -Iscc $iscc -BaseRelease 'target/packages/1.0.0'
   ```
   **Windows 11 新右键菜单**：正式安装包另传 `-ShellCertificate <代码签名证书指纹>`。构建机需要 Windows 10/11 SDK，证书位于 `Cert:\CurrentUser\My`，应受目标 Windows 信任。脚本用 MakeAppx 和 SignTool 制作并验证 Edit / Batch 两个稀疏包，共用安装目录中的 `asakoview_shell-X.Y.Z.dll`。不同版本保留各自的 DLL，不抢写旧的 COM 宿主正在使用的文件。应用内增量更新不会更换它，阅读器按已安装的清单定位组件。应用更新清单的签名密钥不用于此用途。

   不传此参数时，仅附带开发用清单，适用于已开启开发者模式的本机。安装程序不会启用开发者模式或安装证书。若注册不可用，自动保留经典菜单。首次添加或更新扩展请运行完整安装包；便携 ZIP 和增量更新不包含扩展。

   **安装器回归**：使用 Inno Setup 7 和已完成 `build-explorer.ps1` 的安装暂存目录（含主程序、维护助手、PDFium、版本化 DLL 和两个清单）执行：

   ```powershell
   .\scripts\test-installer.ps1 -Iscc $Iscc -Source $staging -Version $version
   ```

   回归脚本使用隔离目录，不写入系统安装信息或关联。覆盖首次安装、锁定主程序/维护助手/PDFium、释放后重试，以及 Windows 11 右键组件的新旧版本并存、复用与修复。静默部署前应先退出目标版本；`/VERYSILENT /SUPPRESSMSGBOXES` 遇到占用会在写入前返回退出码 7。测试同时检查重启退出码和安装日志。

3. 产物位于 `target/packages/X.Y.Z/`（含 `AsakoView-vX.Y.Z-win64.zip`、可选安装包、可选差分包及 `update.json`），核验后上传至对应 `vX.Y.Z` GitHub Release。

</details>
