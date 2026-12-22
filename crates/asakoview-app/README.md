# asakoview-app

`asakoview-app` 是 AsakoView 的 Windows 原生桌面前端包（基于 Rust + GPUI），最终构建出 `asako-view.exe`。

- **面向普通用户的完整功能介绍与使用指南**：请直接查看仓库根目录 [README.md](../../README.md) 以及 [docs/](../../docs/) 下的各专题说明。
- **模块架构与核心实现**：请查看 [docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md)。

## 本地构建与运行（Windows）

在仓库根目录执行：

```powershell
# 1. 首次运行需下载预编译 pdfium.dll 到 runtime/pdfium.dll
.\scripts\fetch-pdfium.ps1

# 可选：需要打开流式电子书或复杂漫画时安装便携版 Calibre（已有系统版可跳过）
.\scripts\fetch-calibre.ps1

# 2. 编译 Release 版本
cargo build --release -p asakoview-app

# 3. 启动（可传入一个或多个文档路径，支持 --minimized 和 --safe-mode）
.\target\release\asako-view.exe
```

仓库根目录的 `启动AsakoView.bat` 可用于快速启动已编译好的本地 Release 构建，支持将文档直接拖到脚本图标上打开。

## 常用开发检查

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```
