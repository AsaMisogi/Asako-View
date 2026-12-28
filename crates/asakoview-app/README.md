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

## 维护界面和系统集成

- 新界面文案在 `locales.tsv` 同一行提供简中、繁中、英文、日文，静态文本用 `tr("…")`，动态文本用 `trf!("…{name}", [name])`。构建脚本按四列生成映射并检查占位符。用户数据和外部插件清单不要拿来做翻译键。
- `instance.rs` 负责 Windows 启动交接，`routing.rs` 负责按独立工作区路径选窗。`components.rs` 和 `market.rs` 分别管理可选排版器和插件；市场安装的插件在首次明确启用前始终保留停用标识。
- 安装器与应用共用 `associations.rs` 的类型白名单和注册命令。制作有签名更新清单的便携版与安装版见 [发布说明](../../docs/UPDATE.md)。

## 常用开发检查

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```
