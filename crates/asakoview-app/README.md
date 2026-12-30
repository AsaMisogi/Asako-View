# asakoview-app

`asakoview-app` 是 AsakoView 的 Windows 原生桌面前端包（基于 Rust + GPUI），最终构建出 `asako-view.exe`。

- **面向普通用户的完整功能介绍与使用指南**：请直接查看仓库根目录 [README.md](../../README.md) 以及 [docs/](../../docs/) 下的各专题说明。
- **模块架构与核心实现**：请查看 [docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md)。

## 本地构建与运行（Windows）

在仓库根目录执行：

```powershell
# 1. 首次运行需下载预编译 pdfium.dll 到 runtime/pdfium.dll
.\scripts\fetch-pdfium.ps1

# 可选：需要电子书固定分页、手绘标注或复杂漫画转换时安装 Calibre（已有系统版可跳过）
.\scripts\fetch-calibre.ps1

# 2. 编译 Release 版本
cargo build --release -p asakoview-app

# 3. 启动（可传入一个或多个文档路径，支持 --minimized 和 --safe-mode）
.\target\release\asako-view.exe
```

仓库根目录的 `启动AsakoView.bat` 可用于快速启动已编译好的本地 Release 构建，支持将文档直接拖到脚本图标上打开。

EPUB / KEPUB、FB2 和未加密的 PalmDOC / MOBI / AZW / AZW3 / PRC 可直接用原生引擎阅读。默认在检测到 Calibre 后优先使用固定版面。在“设置 → 阅读与编辑”或“设置 → 组件”可修改新开书籍的偏好；书内工具栏只切换当前标签。两种引擎分别记忆流式位置和固定页码。HUFF/CDIC 压缩请用 Calibre，受 DRM 保护的书请使用授权阅读器。

## 另存为与导出

从左上角文件菜单或命令面板进入。**另存为…**（Ctrl+Shift+S）保留原格式或当前编辑成果；**导出…** 创建新文件，继续在原标签中阅读、编辑和撤销。导出不会把未保存的修改标为已保存。

- 编辑普通文本、代码、Markdown、Word 或 Excel 时，另存成功后继续编辑新路径。想完整保留工作簿的公式和样式，请使用另存为；导出表格以当前单元格值为准。
- 阅读图片、流式书和未修改的 PDF 时，另存按原字节复制。PDF 有批注变化时会写入副本；编辑器输出当前编辑结果。分页书、漫画和演示稿可以复制原件，也可以把当前版式与批注另存为 PDF。试读片段可在完整原件与当前片段 TXT 之间选择。
- 需要搜索和复制文字时选可编辑 PDF 或原版 PDF。纯图片 PDF 只保存外观；扫描页和照片不会自动识别文字。Word 和 PowerPoint 可以保留整页外观，或从已有文字重排出可编辑内容。
- 范围留空表示全部，也可输入 `1-3,5`。逐页图片和多表 CSV 会建立同名新目录；Markdown 可将本地图片放入同级 `.assets` 目录。请使用新名称，避免与已有文件或目录冲突。底部任务条可以取消导出、修改选项重试或打开结果。

## 维护界面和系统集成

- 新界面文案在 `locales.tsv` 同一行提供简中、繁中、英文、日文，静态文本用 `tr("…")`，动态文本用 `trf!("…{name}", [name])`。构建脚本按四列生成映射并检查占位符。用户数据和外部插件清单不要拿来做翻译键。
- `instance.rs` 负责 Windows 启动交接，`routing.rs` 负责按独立工作区路径选窗。`components.rs` 和 `market.rs` 分别管理可选排版器和插件；市场安装的插件在首次明确启用前始终保留停用标识。
- 安装器与应用共用 `associations.rs` 的类型白名单和注册命令。制作有签名更新清单的便携版与安装版见 [发布说明](../../docs/UPDATE.md)。

## 常用开发检查

```powershell
cargo test --workspace
# 单独启动隔离的 GPUI 窗口，验证文件菜单、输入法、快捷键拦截、后台导出与草稿状态
cargo test -p asakoview-app export_panel_native -- --ignored
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```
