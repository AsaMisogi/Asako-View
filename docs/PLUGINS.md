# 插件与自定义主题指南

AsakoView 支持通过简单的文件夹插件来扩展界面配色、添加快捷命令或监听文档事件——无需编译代码，放入插件目录点击「重新扫描」即可生效。

> [!IMPORTANT]
> **安全与信任提醒**
> AsakoView 的脚本插件拥有与当前 Windows 用户相同的本机能力（可读写本地文件、执行系统命令与外部程序），不设封闭沙箱限制。**请仅安装并启用你信任的插件**，在导入他人的 `.asakoviewbak` 备份前也请确认其中是否包含插件。
> 若遇到插件引发异常，可用命令行运行 `asako-view.exe --safe-mode` 跳过全部插件启动并排查。

---

## 一、给普通用户：如何安装与管理插件

### 从插件市场安装（推荐）

按 **Ctrl+, → 插件与 Mod → 插件市场**。内置两款示例可离线安装。点 **探索发现** 读取 GitHub 社区插件，再按名称、简介、作者、ID 或仓库名筛选，多个词以空格分开。知道地址时可直接粘贴公开的 `https://github.com/作者/仓库` 或 `作者/仓库`，点 **识别仓库**，不必等主题收录。

确认仓库来源和插件类型，点击安装并再次确认。市场安装的插件**初始为停用**，请先核对源码，信任后回到 **本地插件** 手动启用。已有同名插件不会被覆盖。手动拷贝的插件仍使用原来的启用规则。

<p align="center">
  <img src="media/21-market.png" alt="插件市场、搜索框与开发指南" width="90%" />
</p>

### 1. 插件放在哪里
AsakoView 会自动扫描以下目录中的子文件夹（每个子文件夹包含一个 `plugin.toml` 清单文件）：

1. **个人插件目录**：`%APPDATA%\AsakoView\plugins\`（推荐存放位置，导出 `.asakoviewbak` 备份时会一并打包）
2. **程序同级目录**：主程序所在目录下的 `plugins\`

### 2. 安装与管理步骤
1. 按 `Ctrl+,` 打开 **设置 → 插件与 Mod**。
2. 点击 **打开插件目录**，将插件文件夹整个复制进去。
3. 回到设置页点击 **重新扫描**，即可看到新插件。
4. 在列表中可随时切换开关、查看主题预览色点、查看脚本输出日志（Console），或在脚本长时间运行时点击 **停止运行**。

仓库内附带了两款开箱可试的示例包（位于 [plugins/](../plugins/README.md)）：
- **抹茶宣纸（`matcha-paper-theme`）**：青绿纸感自定义主题包。
- **Markdown 摘录（`markdown-quote`）**：划词复制为 Markdown 引用与中文字数统计脚本。

<p align="center">
  <img src="media/18-settings-plugins.png" alt="设置中心插件与 Mod 管理界面" width="90%" />
</p>

---

## 二、给创作者：制作主题包或编写脚本插件

### 怎样让其他读者搜到我的插件？

1. 每个插件用一个公开 GitHub 仓库。将 `plugin.toml` 放在默认分支**根目录**，不要再套一层文件夹。填写稳定且唯一的 `id`、名称、版本、作者与有用的简介，提交所声明的主题或脚本入口。可从下方示例格式起步。
2. 在 GitHub 仓库首页右侧 **About → Topics** 添加 [asakoview-plugin](https://github.com/topics/asakoview-plugin)。不必提交名单，也不需要申请 API 密钥。先用仓库地址测试，再在主题页已收录后点「探索发现」检查。
3. 市场读取公开主题列表、默认分支的 Raw 清单和入口，安装时通过 codeload 获取当前默认分支并核对身份、版本和类型。更新代码请同步修改版本。压缩包和解压内容分别不超过 16 MiB，最多 512 项；仅允许 Windows 安全相对路径，不支持符号链接。不要提交 `.asakoview-pending`。
4. 搜索词只在本地过滤。未标主题、尚未进入 GitHub 主题页或索引暂不可用的项目无法靠关键字发现，仍可直接识别仓库。GitHub 网页也可能限流或改版；市场没有官方审核或信任背书。

同一个插件文件夹既可以只提供主题、只提供脚本，也可以**同时包含主题配色、多条命令、生命周期钩子以及多个 `.rhai` 子模块**：

```text
%APPDATA%\AsakoView\plugins\
└── my-plugin\
    ├── plugin.toml     # 必填：插件基本信息与入口声明
    ├── theme.toml      # 可选：自定义配色主题
    ├── main.rhai       # 可选：主脚本入口
    └── helpers.rhai    # 可选：供 main.rhai 通过 import 引入的子模块
```

### 1. 清单文件 `plugin.toml`

```toml
id = "my-helper"
name = "我的阅读助手"
version = "1.0.0"
author = "你的名字"
description = "提供自定义主题、划词命令与保存后处理。"
theme = "theme.toml"    # 可选：注册主题包
entry = "main.rhai"     # 可选：包含命令或钩子时默认读取 main.rhai

[[commands]]
id = "quote_selection"
title = "整理选中内容"
entry = "quote_selection"
placement = ["selection", "palette", "toolbar"]

[hooks]
on_open_document = "on_open"
on_save_document = "on_save"
on_selection = "on_select"
on_mode_change = "on_mode"
```

- **`placement` 命令挂载位置**：
  - `"selection"`：选中文字后的划词浮条与右键菜单
  - `"palette"`：`Ctrl+K` 命令面板
  - `"toolbar"`：支持插件命令的工具栏下拉菜单
- **`[hooks]` 生命周期钩子（全部可选）**：
  - `on_open_document`：成功打开文档后触发
  - `on_save_document`：文档保存或 PDF/副本写回成功后触发
  - `on_mode_change`：切换阅览 / 源码（或提取文字）模式时触发
  - `on_selection`：在文本/代码/Markdown 文档中通过鼠标拖选文字结束后触发（纸面 PDF 与纯键盘选区当前不自动触发）
  - *注：清单中也保留了 `on_load` 字段解析，但当前版本不会在启动或重新扫描时自动执行该钩子。*

### 2. 零代码制作主题包（`theme.toml`）

只需填写唯一的 `id`、展示名称 `name` 以及 9 个 `#RRGGBB` 颜色值，即可添加一套新主题（不会覆盖内置主题，在顶栏主题菜单和设置中均会带 `Mod` 标识显示）：

```toml
id = "matcha-paper"
name = "抹茶宣纸 Matcha Paper"
canvas = "#dfe6d6"    # 阅读画布背景
chrome = "#eaf0e2"    # 顶部标题与标签栏
surface = "#f7f9ef"   # 工具栏与侧边栏
elevated = "#fffff7"  # 弹窗与悬浮条
line = "#d4dfca"      # 细分隔线
ink = "#203b30"       # 主文字
muted = "#5c705e"     # 次要辅助文字
accent = "#34694d"    # 强调色
soft = "#deedda"      # 柔和强调浅底
```

### 3. Rhai 脚本运行环境与上下文 `ctx`

脚本在后台独立线程执行，不阻塞界面绘制，并支持同目录模块 `import`、闭包、`eval` 以及 `print(...)` / `debug(...)` 日志输出（显示在插件设置页的 Console 面板中）。

每个命令或钩子函数都会接收一个只读上下文对象 `ctx`：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `ctx.doc_title` | `String` | 当前文档标题或文件名 |
| `ctx.doc_path` | `String` | 文档完整路径（未保存草稿为空字符串） |
| `ctx.doc_kind` | `String` | 文档类型（`"pdf"` / `"ebook"` / `"image"` / `"markdown"` / `"code"` / `"text"` / `"word"` / `"excel"`） |
| `ctx.view_mode` | `String` | 当前视图模式（`"reading"` / `"source"`） |
| `ctx.page_number` | `i64` | 当前页码（从 1 开始；图片为当前目录中的序号；纯文本/Office 固定为 1） |
| `ctx.page_count` | `i64` | 总页数（图片为已发现的同目录图片总数；纯文本/Office 固定为 1） |
| `ctx.selected_text` | `String` | 当前选中的文字 |
| `ctx.document_text` | `String` | 文本/代码/Markdown 为全文；PDF/电子书为当前页文字；Word 为按段分行的正文；Excel 为可见工作表拼接缓冲；图片为空 |
| `ctx.zoom_percent` | `f64` | 当前缩放百分比（如 `100.0`） |
| `ctx.theme_id` | `String` | 当前生效主题的 ID |
| `ctx.plugin_dir` | `String` | 当前插件文件夹路径 |
| `ctx.data_dir` | `String` | 用户数据目录路径（`%APPDATA%\AsakoView`） |

### 4. 内置本机与辅助函数

| 分类 | 函数 | 说明 |
| :--- | :--- | :--- |
| **文件读写** | `fs_read(path)`、`fs_write(path, text)`、`fs_append(path, text)` | 读取、覆盖或追加文本文件 |
| **目录操作** | `fs_exists(path)`、`fs_list(dir)`、`fs_mkdir(dir)`、`fs_remove(path)`、`path_join(base, part)` | 路径检测、遍历、建目录、删除与拼接 |
| **外部命令** | `exec(program, args_array)`、`shell(command_line)` | 执行本机程序或命令，返回 `#{ success, code, stdout, stderr }` |
| **环境与时间** | `env_get(name)`、`now_unix()`、`now_iso()` | 读取环境变量、Unix 时间戳与 UTC ISO-8601 时间 |
| **结构化数据** | `json_parse(s)`、`json_stringify(v)`、`toml_parse(s)`、`toml_stringify(v)` | JSON 与 TOML 相互转换 |
| **中文计数** | `han_count(s)`、`non_blank_count(s)` | 统计汉字数与非空白字符数 |

### 5. 脚本可返回的宿主动作

命令或钩子可返回单个动作 Map、按顺序执行的动作数组，或 `()`（不执行额外动作）：

| `action` | 关键参数 | 作用 |
| :--- | :--- | :--- |
| `"copy"` | `text`（可选 `toast`） | 复制文字到系统剪贴板 |
| `"toast"` | `message` | 在界面弹出轻提示 |
| `"log"` | `message` | 写入该插件的 Console 日志 |
| `"goto_page"` | `page`（≥1，可选 `toast`） | PDF 跳转到指定页，文本跳转到指定行 |
| `"add_note"` | `note`（可选 `color`: `amber`/`sage`/`sky`/`rose`、`toast`） | 为当前 PDF/电子书划词选区添加高亮与批注（仅在有纸面选区时生效） |
| `"open_file"` | `path` | 在 AsakoView 中打开指定文件 |
| `"open_url"` | `url` | 调用系统默认浏览器打开网址 |
| `"replace_selection"` | `text` | 替换当前可编辑文本文档中的选区内容 |
| `"insert_text"` | `text` | 在当前文本光标处插入文字 |
| `"set_document_text"` | `text` | 替换当前可编辑文本文档全文（可撤销；Excel 按单元格区域处理，不支持跨表整换） |
| `"save_document"` | — | 保存当前文档 |
| `"set_theme"` | `theme_id`（或 `id`） | 切换全局主题 |
| `"set_view_mode"` | `mode`（`"reading"` / `"source"`） | 切换当前标签的阅览或源码模式 |
| `"set_config"` | `key`, `value` | 调整受支持的配置项 |
| `"run_command"` | `command`（或 `id`） | 触发内置命令 |
