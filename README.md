# AsakoView

> 极速、丝滑、现代化的本地原生多格式阅读器 —— 起步于超越 Xodo 体验的 PDF 阅读引擎，迈向统一的全能本地文档工作台。

## 项目定位

AsakoView 诞生于一个简单而克制的愿望：**把阅读本身的纯粹、极速与丝滑还给读者**。

- **Honeyview 级别的冷启动速度与克制感**：秒开窗口、不预加载整本大书、不内嵌浏览器、极低内存与磁盘占用。
- **Xodo 级别的自由缩放与无缝滚动**：10% 至 6400%+ 连续焦点锚定缩放（哪怕把单个汉字放大到占满整个屏幕也丝滑锐利、零卡顿），每页无缝拼接与惯性拖动。
- **Zed 级别的原生 GPU 现代界面**：基于 Rust + GPUI 原生 DirectX/DirectWrite 渲染，120 FPS 丝滑动画与精致克制的视觉设计。
- **可扩展的统一架构与 Mod 式插件体系**：底层以统一 `DocumentBackend` 抽象解耦具体格式；支持像打 Mod 一样放入 `plugins/` 目录即可加载脚本与主题扩展。

## 当前阶段（V1 — PDF 核心阅读器）

- **极致阅读性能**：针对从 1MB 到 200MB+ 扫描/文本 PDF 深度优化，双层 LOD 瓦片金字塔渲染 + 严格显存 LRU 回收。
- **无缝拼接与自由缩放**：支持 0px 无缝拼接 / 卡片分页模式，默认 `Ctrl + 滚轮` 焦点自由缩放、`滚轮` 丝滑滚动，设置中一键互换。
- **多标签页与独立拆窗**：原生多标签页管理，支持拖拽排序与直接将标签页拖出成为独立窗口，保留阅读进度与缓存零重载。
- **划词复制与基础标注**：高精度划词选区、悬浮快捷栏、高亮 / 下划线 / 删除线 / 手绘墨迹 / 批注便签，支持撤销重做与安全写回 PDF。
- **现代高频辅助**：目录大纲、缩略图、标注列表侧边栏、全文检索高亮跳转（`Ctrl+F`）、命令面板（`Ctrl+K`）、纸感亮色 / 护眼米黄 / 曜石暗色 / 深夜 OLED 主题。
- **插件 / Mod 体系**：基于 `plugin.toml` + Rhai 脚本运行时，支持用户自定义命令、划词处理动作与配色主题。

## 快速开始（Windows）

### 前置依赖
- Rust 1.100.1+（已通过根目录 `rust-toolchain.toml` 自动固定，不影响系统全局默认工具链）
- Visual Studio 2022 C++ 生成工具与 Windows 10/11 SDK
- 预编译 `pdfium.dll`（可通过 `scripts/fetch-pdfium.ps1` 一键自动下载到 `runtime/pdfium.dll`，非 V8 轻量版约 7.5 MiB）

### 构建与运行
```powershell
# 1. 下载预编译 pdfium.dll（首次执行）
.\scripts\fetch-pdfium.ps1

# 2. 编译并启动（推荐 release 模式体验完整丝滑帧率）
cargo run --release -p asako-app

# 3. 也可以直接传入 PDF 文件路径打开
cargo run --release -p asako-app -- "E:\学习\小书柜\马工程管理学（课本）.pdf"
```

## 文档导航

- [产品愿景与长期路线图](docs/VISION.md)
- [系统架构与核心性能设计](docs/ARCHITECTURE.md)
- [前端视觉与交互设计规范](docs/DESIGN_SYSTEM.md)
- [插件 / Mod 开发指南](docs/PLUGINS.md)（随插件模块落地补全）
