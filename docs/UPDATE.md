# 在 AsakoView 内更新

打开 **设置 → 关于 → 软件更新**。默认在普通启动后等 5 秒再后台检查，让首屏先显示。关闭「启动时检查更新」后仍可手动检查。检查只取版本信息，**不自动下载或安装**。安全模式不做启动检查。

1. 选「国内优先」「仅国内镜像」或「仅 GitHub」，点「检查更新」。镜像还没同步时可切换到 GitHub 再查。
2. 有可用补丁时，优先点「增量更新」。它只传变化的二进制数据，再用本机旧文件还原出完整新版。**不用手动解压补丁**。如果跳过版本、原文件被改过、差分不比完整包小，或没有对应基线，则显示完整包。下载可以取消；失败不会擅自改下更大的完整包。
3. **正式便携版**：点「重启安装」，按提示处理未保存的内容。旧程序退出后助手替换程序，自动打开新版。只改同目录的 `asako-view.exe` 和 `pdfium.dll`，不改书库、插件、选装的 Calibre 或用户设置。
4. **开发版**：用「打开目录」查看下载的程序。将两份程序文件放进独立、可写的文件夹，再启动新版。开发版不自动替换源码工作区或 Cargo 的产物。下载目录在 `%LOCALAPPDATA%\AsakoView\updates` 下。

提示「暂未找到公开发行包」表示没有查到可供匿名下载的正式版本。**提交到 GitHub 不等于发布更新**。第一次使用增量更新前，发布者需要先发布一个带签名清单的基线完整版，用户需要先启动这份便携版。旧版没有内置的更新器，不能直接应用增量补丁。

## 下载线路与校验

- 正式版使用构建时固定的公开仓和 RSA 公钥。清单地址是 GitHub [最新正式版附件](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases) `/releases/latest/download/update.json`。下载程序时锁定清单中的确切版本，避免检查与下载之间发生换版。
- 「国内优先」在公开下载 URL 前加 [https://gh-proxy.org/](https://gh-proxy.org/)，连接、传输或验证失败再试 GitHub。固定线路不自动换源。该服务是第三方代理，不需要额外上传，也不依赖自建服务器。代理可能滞后，签名可验证内容但不能保证代理一定返回最新版本。
- 不信任镜像给出的下载地址或公钥。程序按固定规则拼接附件名，校验清单签名、仓库名和版本，再检查 ZIP 大小、SHA-256 和最终两个文件的大小与 SHA-256。只接受正式三段版本号且不降级；不执行下载包里的脚本。
- 普通源码构建没有内置发布公钥，先**直连 GitHub 官方公开 API** 取得[附件摘要](https://github.blog/changelog/2025-06-03-releases-now-expose-digests-for-release-assets/)，再通过所选线路取清单、核对摘要。官方元数据不可用时不信任镜像。开发版默认查 `AsaMisogi/Asako-View`，可在编译前设 `ASAKOVIEW_UPDATE_REPO=所有者/公开下载仓`。请求不附带 GitHub 令牌或本机文件信息。

## 从旧版换到 v0.11.0

这一版改用了 `asako-view.exe`。请退出旧程序（包括托盘），把完整包解压到新目录，再启动新程序。设置、书签、收藏和个人插件继续从 `%APPDATA%\AsakoView` 读取。放在旧程序旁的自装插件可单独复制。备份改用 `.asakoviewbak`，旧 `.asakobak` 仍可直接导入。

- 自定 PDFium 和 Calibre 路径优先读取 `ASAKOVIEW_PDFIUM_PATH`、`ASAKOVIEW_EBOOK_CONVERT`，未设置时仍识别旧 `ASAKO_PDFIUM_PATH`、`ASAKO_EBOOK_CONVERT`。构建、测试与发布脚本统一使用 `ASAKOVIEW_` 前缀。

- 重新创建指向新文件的快捷方式。用过文件关联的，在新版「设置 → 文件关联」重新注册需要的格式，再到「系统默认应用」确认。
- 用过开机启动的，在「设置 → 系统与数据」重新打开「开机自动启动 AsakoView」（已开启则先关闭）。启动程序本身不会改写这些系统选项。
- 本地包手动更新。发布脚本只以使用新文件名的签名完整包作为增量基线，旧文件名的包不要用作基线。

## 更新失败与恢复

助手在程序旁的 `.asakoview-update-随机名` 目录工作。先等旧进程退出，重新验签并核对待装文件，备份为 `previous`，再逐个原子替换 DLL、EXE。替换失败或新版创建首窗前退出，助手尝试恢复并启动旧版。遇到长时间无回执的进程不会强制结束它。

两个文件并非一次磁盘事务。断电或恢复失败时，先关闭这个目录下的程序和助手，查看对应目录里的 `update-error.txt`。可把完整的 `previous` 中的两份文件复制到空目录启动，也可以在新目录解压正式完整包。新版运行稳定后再清理旧的更新目录。不要删除 `%APPDATA%\AsakoView`。只读目录请先把便携版移到有写入权限的位置。

## 仅供本机使用的便携包

没有更新签名证书时，使用 `cargo build --locked --release -p asakoview-app` 的产物。把 `target/release/asako-view.exe`、`runtime/pdfium.dll` 放在同一个空目录，附上该版 PDFium 的许可证和第三方声明，再压缩整个目录的内容。解压后从该目录启动程序验证。可选 Calibre、个人配置、收藏与样书都不打入包。

本地包放在 `target/local-packages/`，不占用下方正式发布目录，不生成 `update.json`，不作为补丁基线。更新时退出程序，解压新版手动替换；如选择新目录，重新注册需要的打开方式。

## 发布者：准备一份可被客户端发现的新版

Windows x64，PowerShell 7.2+。不在私库上开公开下载代理；若源码仓不公开，单独指定**公开下载仓**，只上传发行附件。后续版本沿用同一公开仓、同一签名身份。发布脚本只在本机打包，不上传。

### 首次准备

1. 准备公开 GitHub Releases 仓库，确认未登录也能访问。给 AsakoView 准备独立 RSA 签名证书，放在当前用户「个人」证书库。若没有可用身份，由所有者在发布机上**仅首次**创建，例如：

   ```powershell
   $cert = New-SelfSignedCertificate -Type Custom -Subject 'CN=AsakoView Update Signing v1' -CertStoreLocation Cert:\CurrentUser\My -KeyAlgorithm RSA -KeyLength 3072 -KeyUsage DigitalSignature -KeyExportPolicy Exportable -NotAfter (Get-Date).AddYears(10)
   $cert.Thumbprint
   ```

   通过 `certmgr.msc` 将证书及私钥导出为有密码的 PFX，离线备份，不提交、不上传。签名只使用 Windows 证书提供的签名操作，程序内仅存公钥。这里签的是更新清单，不是 Windows Authenticode。丢失私钥不能通过临时换证给旧安装发补丁。
2. 运行 [fetch-pdfium.ps1](../scripts/fetch-pdfium.ps1) 准备 DLL。首次打包前确认工作区版本和 Windows 版本资源一致、构建与回归检查通过。归档所用 PDFium 版本和所需第三方声明。

### 打包、核验与上传

在仓库根目录执行。下面的仓库名、指纹和版本号是示例，请换成实际值。

```powershell
$repo = '自己的账户/公开下载仓'
$thumb = '当前用户证书的40位指纹'
# 第一次：生成基线完整版及签名清单
.\scripts\build-release.ps1 -Repository $repo -Thumbprint $thumb
# 之后：先递增项目版本，再指定上一版正式发行目录（含原始完整 ZIP 和 update.json）
.\scripts\build-release.ps1 -Repository $repo -Thumbprint $thumb -BaseRelease 'target/packages/0.9.0'
```

[构建脚本](../scripts/build-release.ps1) 在 `target/publish-build` 编译，使用已签名的旧版 ZIP 建立基线，按文件做 BSDIFF 差分，未变化的 DLL 不进入补丁。脚本用客户端同一套逻辑还原完整包与补丁，核对结果后签名并复核。不要用重编的“同版本”代替基线。

输出位于 `target/packages/X.Y.Z/`：

- `AsakoView-vX.Y.Z-win64.zip`：完整便携包；
- `AsakoView-v旧版本-to-vX.Y.Z-win64.zip`：有收益时才生成的补丁；
- `update.json`：绑定仓库、起止版本、完整包、补丁和最终文件的签名清单。

先在隔离目录验收整包。将本次输出作为同一个 GitHub Release 草稿的附件，标签必须是 `vX.Y.Z`。核对附件及说明后，设为最新正式发行，勿标为预发布。不要混用两次打包的附件或覆盖已公开版本。公开后从旧版隔离副本分别用「仅 GitHub」和「仅国内镜像」实际检查、下载、重启，核对新版与 `previous`。镜像未同步时保留官方线路，不视为已经通过双线验收。

## 开发验证

```powershell
cargo test -p asakoview-update
# 可选：用本机配置的发行仓检查在线元数据，不安装
cargo test -p asakoview-update public_metadata -- --ignored --nocapture
# Windows 隔离端到端：需要 runtime/pdfium.dll，无需正式证书、GitHub 登录或上架
.\scripts\test-update.ps1
```

[隔离验证](../scripts/test-update.ps1) 在 `target/update-qa-*` 内创建两份可执行探针，使用仅在内存存在的临时 RSA 身份签名。附件读取来自本机目录，验签、差分还原、等待进程退出、替换、启动回执与备份走正式路径；不打开真实用户程序。单元测试另覆盖取消、损坏、错误基线、换源顺序、部分替换和启动失败回滚。
