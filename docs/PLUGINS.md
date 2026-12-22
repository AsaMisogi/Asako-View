# AsakoView 插件 / Mod 开放开发指南（v0.5.0）

AsakoView 是完全开放的纯开源本地阅读与编辑工作台，将插件设计为「**像给游戏打 Mod 一样简单，同时不设人工上限**」：无需编译 Rust，也无需重启软件，只要把包含 `plugin.toml` 的文件夹放入插件目录，点击「重新扫描」即可立刻生效。

> [!NOTE]
> **完全开放与用户自担责任声明**：从 v0.5.0 起，AsakoView 移除了人为的脚本操作数、文件大小与本机能力封锁。已启用的脚本插件享有与当前操作系统用户相同的本地读写和命令执行权限，请仅安装并启用你信任的插件，并自行承担对应风险。若某个插件导致启动异常，可使用 `--safe-mode` 参数跳过全部插件启动并排查。

---

## 一、插件存放目录

AsakoView 启动及重新扫描时自动遍历以下目录（同 `id` 时优先保留已注册项，单插件出错仅独立隔离展示）：

1. **内置 / 便携目录**：程序所在目录或仓库根目录下的 `plugins\`
2. **用户个人目录**：`%APPDATA%\AsakoView\plugins\`（可在设置 →「插件与 Mod」中点击「打开插件目录」一键打开；同时纳入 `.asakoviewbak` 用户备份）

同一个插件可以**同时包含主题包、多条命令、多个生命周期钩子以及多个 `.rhai` 模块文件**，不再强制互斥：

```text
%APPDATA%\AsakoView\plugins\
└── my-power-mod\
    ├── plugin.toml
    ├── theme.toml      # 可选：自定义配色主题
    ├── main.rhai       # 可选：主脚本入口
    └── helpers.rhai    # 可选：供 main.rhai 通过 import 引入的子模块
```

---

## 二、清单文件 `plugin.toml`

```toml
id = "my-power-mod"
name = "全能写作助手"
version = "1.0.0"
author = "你的名字"
description = "同时提供自定义护眼主题、划词命令、文档改写与打开/保存自动钩子。"
theme = "theme.toml"    # 可选：同时注册主题
entry = "main.rhai"     # 可选：省略时若有命令或钩子默认读取 main.rhai

[[commands]]
id = "format_selection"
title = "整理选中段落"
entry = "format_selection"
placement = ["selection", "palette", "toolbar"]

[hooks]
on_load = "on_load"
on_open_document = "on_open"
on_save_document = "on_save"
on_selection = "on_select"
on_mode_change = "on_mode"
```

- **`placement` 挂载点**：`"selection"`（划词悬浮条）、`"palette"`（`Ctrl+K` 命令面板）、`"toolbar"`（工具栏插件菜单）。
- **`[hooks]` 生命周期钩子**（全部可选）：
  - `on_load`：插件加载时
  - `on_open_document`：打开文档后
  - `on_save_document`：保存文档成功后
  - `on_selection`：形成划词选区时
  - `on_mode_change`：切换阅览 / 源码模式时

---

## 三、Rhai 脚本运行环境与本机 API

### 1. 开放运行时特性
- 启用 Rhai 完整标准语言特性：支持 `import` 引入同目录模块、闭包、自定义语法、`eval`、`print`、`debug` 与时间能力。
- **取消人工步数、字符串/数组/Map 大小与返回动作数量硬上限**。
- 所有脚本在独立后台线程运行，绝不阻塞前端高刷绘制；通过协作式进度检查支持在设置 →「插件与 Mod」点击**「停止运行」**中止长循环脚本。
- 脚本中的 `print(...)` / `debug(...)` 以及返回的 `"log"` 动作均会采集到该插件专属的 **Console 日志面板** 中，方便开发调试。

### 2. 上下文快照 `ctx`

每个命令或钩子函数均接收 `ctx` 参数：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `ctx.doc_title` | `String` | 当前文档标题或文件名 |
| `ctx.doc_path` | `String` | 当前文档完整路径（未保存草稿为空） |
| `ctx.doc_kind` | `String` | 文档类型（`"pdf"` / `"ebook"` / `"image"` / `"markdown"` / `"code"` / `"text"` / `"word"` / `"excel"`） |
| `ctx.view_mode` | `String` | 当前视图模式（`"reading"` / `"source"`） |
| `ctx.page_number` | `i64` | 当前页码；图片为当前排序中的序号，均从 1 开始 |
| `ctx.page_count` | `i64` | 总页数；图片为当前已发现的同目录图片数 |
| `ctx.selected_text` | `String` | 当前选中文本 |
| `ctx.document_text` | `String` | 图片为空字符串；文本为原始全文；PDF / 电子书为当前页文字；Word 为按段落分行的正文；Excel 为可见工作表依次拼接的缓冲（Tab 分列、LF 分行，含空白格） |
| `ctx.zoom_percent` | `f64` | 当前缩放百分比 |
| `ctx.theme_id` | `String` | 当前生效的主题 ID |
| `ctx.plugin_dir` | `String` | 当前插件所在目录 |
| `ctx.data_dir` | `String` | AsakoView 系统用户数据目录（`%APPDATA%\AsakoView`） |

### 3. 内置本机与数据处理函数

| 分类 | 函数签名 | 说明 |
| :--- | :--- | :--- |
| **文件系统** | `fs_read(path)` / `fs_write(path, text)` / `fs_append(path, text)` | 读写与追加本地文本文件 |
| **目录操作** | `fs_exists(path)` / `fs_list(dir)` / `fs_mkdir(dir)` / `fs_remove(path)` / `path_join(base, part)` | 目录探测、遍历、创建、删除与路径拼接 |
| **进程与 Shell** | `exec(program, args_array)` / `shell(command_line)` | 执行本机程序或系统命令，返回 `#{ success, code, stdout, stderr }`（Windows 自动隐藏额外黑框） |
| **环境与时间** | `env_get(name)` / `now_unix()` / `now_iso()` | 读取环境变量、获取 Unix 时间戳与 UTC ISO-8601 时间 |
| **数据格式** | `json_parse(s)` / `json_stringify(v)` / `toml_parse(s)` / `toml_stringify(v)` | JSON 与 TOML 双向序列化 |
| **中文统计** | `han_count(s)` / `non_blank_count(s)` | 统计汉字数与非空白字符数 |

### 4. 支持返回的宿主动作（单个 Map、动作数组或 `()`）

| `action` | 关键字段 | 效果 |
| :--- | :--- | :--- |
| `"copy"` | `text`（可选 `toast`） | 写入系统剪贴板 |
| `"toast"` | `message` | 弹出顶部轻提示 |
| `"log"` | `message` | 写入插件 Console 日志 |
| `"goto_page"` | `page`（≥1，可选 `toast`） | PDF 跳转到指定页 |
| `"add_note"` | `note`（可选 `color`: `amber`/`sage`/`sky`/`rose`、`toast`） | 为当前 PDF 划词创建标注与便签 |
| `"open_file"` | `path` | 在阅读器中打开指定文件 |
| `"open_url"` | `url` | 用系统默认浏览器打开链接 |
| `"replace_selection"` | `text` | 替换当前文本文档选区内容 |
| `"insert_text"` | `text` | 在当前文本光标位置插入内容 |
| `"set_document_text"` | `text` | 替换当前文本文档全文（进入撤销栈）。Excel 按单元格区域处理，不支持跨表替换 |
| `"save_document"` | — | 触发当前文档原子保存 |
| `"set_theme"` | `theme_id`（或 `id`） | 切换全局界面主题 |
| `"set_view_mode"` | `mode`（`"reading"` / `"source"`） | 切换当前标签的阅览/源码模式 |
| `"set_config"` | `key`, `value` | 动态调整受支持的应用配置项 |
| `"run_command"` | `command`（或 `id`） | 触发内置应用命令 |

---

## 四、零代码主题包（`theme.toml`）

只需提供 `plugin.toml` 与 9 个 `#RRGGBB` 颜色令牌的 `theme.toml` 即可注册新主题（亦可与脚本共存）：

```toml
id = "matcha-paper"
name = "抹茶宣纸 Matcha Paper"
canvas = "#dfe6d6"    # 阅读画布背景
chrome = "#eaf0e2"    # 顶部标题与标签栏
surface = "#f7f9ef"   # 工具栏与侧边栏
elevated = "#fffff7"  # 弹窗与悬浮胶囊
line = "#d4dfca"      # 细分隔线
ink = "#203b30"       # 主文字
muted = "#5c705e"     # 次要辅助文字
accent = "#34694d"    # 强调色
soft = "#deedda"      # 柔和强调浅底
```

仓库内置开箱示例：
- [plugins/markdown-quote](../plugins/markdown-quote)
- [plugins/matcha-paper-theme](../plugins/matcha-paper-theme)
