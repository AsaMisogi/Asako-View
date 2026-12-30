//! 只把用户改过的组合转换成原有逻辑键，命令的能力检查、输入法、长按、
//! 编辑器历史和弹层优先级仍由原入口负责。逻辑键只在本进程传递，不向系统注入。
//! 配置用稳定 ID，而不是翻译后的按钮文本或目录顺序。
use super::*;
use gpui::{KeyDownEvent, Keystroke, Modifiers};
use std::cell::RefCell;
mod settings;
pub(crate) use settings::ShortcutUi;
#[cfg(all(test, windows))]
pub(crate) use settings::exercise;

#[derive(Clone, Copy)]
struct Binding {
    id: &'static str,
    label: &'static str,
    default: &'static str,
    scope: u8,
}
// 同一个物理键在互斥的场景允许有不同用途，例如 Delete 在批处理只移除队列项。
// 单元格保留文档级通用命令，但与文件重命名互斥。不能用 DOCUMENT | CELL
// 作为运行时域，否则解除任一 F2 都会误伤另一项。
const FILE_DOC: u8 = 1;
const CELL: u8 = 32;
const DOCUMENT: u8 = FILE_DOC | CELL;
const PHOTO: u8 = 2;
const BATCH: u8 = 4;
const LIGHTBOX: u8 = 8;
const EDITOR: u8 = 16;
const NORMAL: u8 = DOCUMENT | PHOTO | BATCH | EDITOR;
const FILE_SCOPE: u8 = NORMAL & !CELL;
const ALL: u8 = NORMAL | LIGHTBOX;

macro_rules! bindings {
    ($($scope:ident: $id:literal, $label:literal, $key:literal;)*) => {
        &[$(Binding { id: $id, label: $label, default: $key, scope: $scope },)*]
    };
}

const GROUPS: &[(&str, &[Binding])] = &[
    (
        "文件与窗口",
        bindings! {
            NORMAL: "open", "打开文件", "ctrl+o";
            NORMAL: "open_new", "在新窗口打开", "ctrl+shift+o";
            NORMAL: "new", "新建 Markdown 草稿", "ctrl+n";
            FILE_SCOPE: "rename_file", "重命名文件", "f2";
            NORMAL: "save", "保存", "ctrl+s";
            NORMAL: "save_as", "另存为…", "ctrl+shift+s";
            NORMAL: "print", "打印…", "ctrl+p";
            NORMAL: "close", "关闭标签页", "ctrl+w";
            NORMAL: "quit", "退出应用", "ctrl+q";
            NORMAL: "palette", "命令面板", "ctrl+k";
            NORMAL: "settings", "阅读设置", "ctrl+,";
            ALL: "cancel", "退出当前层或关闭标签页或窗口", "escape";
        },
    ),
    (
        "标签与布局",
        bindings! {
            NORMAL: "new_tab", "新建主页", "ctrl+t";
            NORMAL: "home", "切换主页", "alt+home";
            NORMAL: "next_tab", "下一个标签页", "ctrl+tab";
            NORMAL: "previous_tab", "上一个标签页", "ctrl+shift+tab";
            NORMAL: "vertical_tabs", "垂直标签页", "ctrl+shift+,";
            NORMAL: "split", "切换分栏", "ctrl+\\";
            NORMAL: "tree", "文件树", "ctrl+shift+e";
            NORMAL: "favorites", "收藏夹", "ctrl+d";
            NORMAL: "immersive_fullscreen", "沉浸全屏", "ctrl+shift+f11";
            NORMAL: "borderless", "切换无边框", "f10";
            NORMAL: "bars", "收起或展开工具栏与底栏", "f11";
            NORMAL: "bars_alt", "工具栏与底栏 · 备用 1", "ctrl+shift+b";
            NORMAL: "bars_alt2", "工具栏与底栏 · 备用 2", "ctrl+shift+f";
        },
    ),
    (
        "阅读与缩放",
        bindings! {
            NORMAL: "find", "查找", "ctrl+f";
            DOCUMENT: "find_next", "下一处", "f3";
            DOCUMENT: "find_previous", "上一处", "shift+f3";
            NORMAL: "go", "跳转页码", "ctrl+g";
            DOCUMENT: "back", "后退", "alt+left";
            DOCUMENT: "forward", "前进", "alt+right";
            NORMAL: "zoom_in", "放大", "ctrl+=";
            NORMAL: "zoom_out", "缩小", "ctrl+-";
            NORMAL: "actual", "实际大小", "ctrl+0";
            NORMAL: "fit_width", "适应宽度", "ctrl+1";
            NORMAL: "fit", "适应窗口", "ctrl+2";
            NORMAL: "page_up", "上一页", "pageup";
            NORMAL: "page_down", "下一页", "pagedown";
            NORMAL: "first", "首页", "home";
            NORMAL: "last", "末页", "end";
            DOCUMENT: "up", "向上", "up";
            DOCUMENT: "down", "向下", "down";
            DOCUMENT: "left", "向左", "left";
            DOCUMENT: "right", "向右", "right";
            DOCUMENT: "pan", "按住平移 / 轻按翻屏", "space";
        },
    ),
    (
        "编辑与标注",
        bindings! {
            NORMAL: "mode", "切换视图 / 编辑图片", "ctrl+e";
            ALL: "copy", "复制", "ctrl+c";
            NORMAL: "cut", "剪切", "ctrl+x";
            NORMAL: "paste", "粘贴", "ctrl+v";
            NORMAL: "select_all", "全选", "ctrl+a";
            NORMAL: "undo", "撤销", "ctrl+z";
            NORMAL: "redo", "重做", "ctrl+y";
            NORMAL: "redo_alt", "重做 · 备用", "ctrl+shift+z";
            DOCUMENT: "bold", "加粗", "ctrl+b";
            DOCUMENT: "italic", "斜体", "ctrl+i";
            DOCUMENT: "wrap", "切换源码自动换行", "alt+z";
            DOCUMENT: "font_up", "放大字号", "ctrl+alt+=";
            DOCUMENT: "font_down", "缩小字号", "ctrl+alt+-";
            DOCUMENT: "font_reset", "重置字号", "ctrl+alt+0";
            DOCUMENT: "margin_down", "减小左右留白", "ctrl+alt+[";
            DOCUMENT: "margin_up", "增大左右留白", "ctrl+alt+]";
            DOCUMENT: "select", "划词选择", "v";
            DOCUMENT: "hand", "抓手平移", "h";
            DOCUMENT: "pen", "手绘墨迹", "p";
            DOCUMENT: "accept_pdf", "确认 PDF 文字修改", "ctrl+enter";
            CELL: "edit_cell", "编辑单元格", "f2";
        },
    ),
    (
        "图片浏览",
        bindings! {
            PHOTO: "recycle", "移到回收站", "delete";
            PHOTO: "reload", "重新加载图片与文件夹", "f5";
            PHOTO: "play", "播放或暂停动图", "space";
            BATCH: "remove", "仅从列表移除", "delete";
            BATCH: "check", "勾选批量队列项", "space";
            BATCH: "check_range", "连续勾选批量队列项", "shift+space";
            BATCH: "queue_up", "上一项", "up";
            BATCH: "queue_down", "下一项", "down";
        },
    ),
    (
        "文内图片查看器",
        bindings! {
            LIGHTBOX: "media_prev", "上一张", "left";
            LIGHTBOX: "media_next", "下一张", "right";
            LIGHTBOX: "media_rotate", "顺时针旋转", "r";
            LIGHTBOX: "media_in", "放大", "=";
            LIGHTBOX: "media_out", "缩小", "-";
            LIGHTBOX: "media_fit", "适应窗口", "0";
            LIGHTBOX: "media_actual", "实际大小", "1";
        },
    ),
];
fn bindings() -> impl Iterator<Item = &'static Binding> {
    GROUPS.iter().flat_map(|(_, rows)| rows.iter())
}
impl Binding {
    fn value<'a>(&self, config: &'a AppConfig) -> &'a str {
        config
            .shortcuts
            .get(self.id)
            .map_or(self.default, String::as_str)
    }
}

/// GPUI 可能将 Shift+逗号上报为 <，中文输入法还会给全角标点；
/// 与 Windows 键盘桥、旧看图设置、键位录制和冲突检查共用一种表示。
pub(crate) fn chord(m: &Modifiers, key: &str) -> String {
    let mut shift = m.shift;
    let key = match key {
        "，" | "comma" => ",",
        "<" | "＜" => {
            shift = true;
            ","
        }
        "backslash" => "\\",
        "bracketleft" | "【" => "[",
        "bracketright" | "】" => "]",
        "plus" | "+" | "add" | "=" => {
            shift = false;
            "="
        }
        "minus" | "subtract" => "-",
        _ => key,
    };
    let mut s = String::with_capacity(20);
    if m.control {
        s.push_str("ctrl+");
    }
    if m.alt {
        s.push_str("alt+");
    }
    if shift {
        s.push_str("shift+");
    }
    s.push_str(key);
    s
}
fn stroke(value: &str) -> Keystroke {
    let mut k = Keystroke::default();
    let mut rest = value;
    while let Some((modifier, key)) = rest.split_once('+') {
        match modifier {
            "ctrl" => k.modifiers.control = true,
            "alt" => k.modifiers.alt = true,
            "shift" => k.modifiers.shift = true,
            _ => break,
        }
        rest = key;
    }
    k.key = rest.to_owned();
    k
}
fn display(value: &str) -> String {
    value
        .split('+')
        .map(|s| match s {
            "ctrl" => "Ctrl".into(),
            "shift" => "Shift".into(),
            "alt" => "Alt".into(),
            "escape" => "Esc".into(),
            "space" => "Space".into(),
            "enter" => "Enter".into(),
            "pageup" => "PageUp".into(),
            "pagedown" => "PageDown".into(),
            "delete" => "Delete".into(),
            "tab" => "Tab".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "left" => "←".into(),
            "right" => "→".into(),
            "up" => "↑".into(),
            "down" => "↓".into(),
            _ => s.to_uppercase(),
        })
        .collect::<Vec<String>>()
        .join("+")
}

// WebView2 的同步回调不能重入 App。只在配置载入、改键和恢复备份时更新同一
// UI 线程的稀疏表；默认设置下键盘事件不分配字符串，也不遍历整张目录。
thread_local! {
    static CHANGES: RefCell<Vec<(&'static Binding, String)>> = const { RefCell::new(Vec::new()) };
}
pub(crate) fn sync(config: &AppConfig) {
    CHANGES.with_borrow_mut(|rows| {
        rows.clear();
        rows.extend(
            bindings()
                .filter(|b| b.value(config) != b.default)
                .map(|b| (b, b.value(config).to_owned())),
        );
    });
}
fn lookup(raw: &str, scope: u8) -> Option<&str> {
    CHANGES.with_borrow(|rows| {
        let mut result = Some(raw);
        for (b, value) in rows {
            if b.scope & scope == 0 {
                continue;
            }
            if value == raw {
                return Some(b.default);
            }
            if b.default == raw {
                result = None;
            }
        }
        result
    })
}
#[cfg(windows)]
pub(crate) fn resolve_web(raw: &str) -> Option<&str> {
    lookup(raw, FILE_DOC)
}
pub(crate) fn picture_reserved(raw: &str) -> Option<&'static str> {
    let k = stroke(raw);
    let raw = chord(&k.modifiers, &k.key);
    let logical = lookup(&raw, PHOTO)?;
    bindings()
        .find(|b| b.scope & PHOTO != 0 && b.default == logical)
        .map(|b| tr(b.label))
}

/// 菜单、命令面板、右键和工具提示继续存静态默认键，只在展示时替换已修改项。
pub(crate) fn hint(key: &'static str) -> gpui::SharedString {
    if key.is_empty() || CHANGES.with_borrow(Vec::is_empty) {
        return key.into();
    }
    // Delete 作为提示仅出现在批处理的移除按钮；普通看图在确认框给出完整操作。
    let scope = if key == "Delete" { BATCH } else { FILE_SCOPE };
    CHANGES.with_borrow(|rows| {
        key.split(" / ")
            .filter_map(|part| {
                let changed = rows.iter().find(|(b, _)| {
                    b.scope & scope != 0
                        && (b.default.eq_ignore_ascii_case(part)
                            || (part == "Esc" && b.default == "escape")
                            || (part == "Ctrl++" && b.default == "ctrl+="))
                });
                match changed {
                    Some((_, value)) if value.is_empty() => None,
                    Some((_, value)) => Some(display(value)),
                    None => Some(part.to_owned()),
                }
            })
            .collect::<Vec<_>>()
            .join(" / ")
            .into()
    })
}

/// 嵌在说明里的按键不能直接消失，否则会出现“按  退出”一类残句。
pub(crate) fn inline(label: &'static str, key: &'static str) -> gpui::SharedString {
    let current = hint(key);
    if current.as_ref() == key {
        return label.into();
    }
    label
        .replace(
            key,
            if current.is_empty() {
                tr("未设置")
            } else {
                &current
            },
        )
        .into()
}

impl WorkspaceWindow {
    pub(crate) fn pan_key_up(&self, k: &Keystroke) -> bool {
        // 松开主键时修饰键可能已先松开，不能拿完整组合比较。
        k.key == "space"
            || CHANGES.with_borrow(|rows| {
                rows.iter()
                    .any(|(b, value)| b.id == "pan" && stroke(value).key == k.key)
            })
    }

    pub(crate) fn key_scope(&self, cx: &App) -> u8 {
        if self.modal == Modal::None
            && let Some(id) = self.nav.reading()
        {
            let entry = tab(cx, id);
            if let Some(p) = entry.picture() {
                return if p.editor.is_batch() {
                    BATCH
                } else if p.editor.active() {
                    EDITOR
                } else {
                    PHOTO
                };
            }
            if entry.text().is_some_and(|t| t.reading.viewing()) {
                return LIGHTBOX;
            }
        }
        if self.cell_focused(cx) {
            CELL
        } else {
            FILE_DOC
        }
    }

    pub(crate) fn cell_focused(&self, cx: &App) -> bool {
        self.modal == Modal::None
            && self.tree_focus.is_none()
            && self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|s| {
                    s.grid() && (s.structured.cell_focus || s.structured.draft.is_some())
                })
    }

    /// None 表示旧键已解除。编辑时把普通字符、方向键和 Delete 原样交还给
    /// 光标/输入法，禁止将输入正文误当成自定义的单键命令。
    pub(super) fn logical_key<'a>(
        &self,
        e: &'a KeyDownEvent,
        cx: &App,
    ) -> Option<std::borrow::Cow<'a, KeyDownEvent>> {
        use std::borrow::Cow;
        let k = &e.keystroke;
        if CHANGES.with_borrow(Vec::is_empty) || k.modifiers.platform || self.closing.is_some() {
            return Some(Cow::Borrowed(e));
        }
        let scope = self.key_scope(cx);
        let plain = !k.modifiers.control && !k.modifiers.alt;
        let typing = self.typing()
            || self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).picture())
                .is_some_and(|p| p.editor.typing())
            || self.pdf_input_active(cx)
            || self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|t| t.editable() || t.grid() || t.input_flow().marked.is_some());
        if scope != LIGHTBOX
            && typing
            && (e.prefer_character_input || (plain && k.key != "escape" && !function_key(&k.key)))
        {
            return Some(Cow::Borrowed(e));
        }
        let mut raw = chord(&k.modifiers, &k.key);
        // 灯箱原本同时接受 Ctrl+= 和 = 等组合，改键后也要一起停用旧别名。
        if scope == LIGHTBOX && matches!(raw.as_str(), "ctrl+=" | "ctrl+-" | "ctrl+0" | "ctrl+1") {
            raw.drain(..5);
        }
        let logical = lookup(&raw, scope)?;
        if raw == logical {
            return Some(Cow::Borrowed(e));
        }
        Some(Cow::Owned(KeyDownEvent {
            keystroke: stroke(logical),
            is_held: e.is_held,
            prefer_character_input: false,
        }))
    }
}
fn function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .is_some_and(|n| n.parse::<u8>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overrides_roundtrip_and_do_not_escape_their_context() -> anyhow::Result<()> {
        // 模拟从只含旧图片键的配置升级，保留原工作区和未识别的未来命令。
        let mut config: AppConfig = toml::from_str("[pictures]\nkeys = ['j','k','up','down']")?;
        assert!(config.shortcuts.is_empty());
        for (id, key) in [
            ("immersive_fullscreen", "ctrl+alt+i"),
            ("recycle", "ctrl+j"),
            ("print", "f9"),
            ("save_as", ""),
            ("vertical_tabs", "ctrl+alt+t"),
            ("future", "ctrl+8"),
        ] {
            config.shortcuts.insert(id.into(), key.into());
        }
        let restored: AppConfig = toml::from_str(&toml::to_string(&config)?)?;
        assert_eq!(restored.pictures.keys, ["j", "k", "up", "down"]);
        assert_eq!(restored.shortcuts, config.shortcuts);
        sync(&restored);
        for scope in [FILE_DOC, PHOTO, EDITOR, BATCH, CELL] {
            assert_eq!(lookup("ctrl+shift+f11", scope), None);
            assert_eq!(lookup("ctrl+alt+i", scope), Some("ctrl+shift+f11"));
            assert_eq!(lookup("f11", scope), Some("f11"));
        }
        assert_eq!(hint("Ctrl+Shift+F11").as_ref(), "Ctrl+Alt+I");
        assert_eq!(lookup("delete", PHOTO), None);
        assert_eq!(lookup("delete", BATCH), Some("delete"));
        assert_eq!(lookup("ctrl+j", PHOTO), Some("delete"));
        assert_eq!(lookup("ctrl+j", DOCUMENT), Some("ctrl+j"));
        assert_eq!(lookup("ctrl+p", DOCUMENT), None);
        assert_eq!(lookup("f9", DOCUMENT), Some("ctrl+p"));
        assert_eq!(lookup("ctrl+shift+s", DOCUMENT), None);
        assert_eq!(lookup("ctrl+s", DOCUMENT), Some("ctrl+s"));
        assert!(hint("Ctrl+Shift+S").is_empty());
        assert_eq!(hint("Ctrl+P").as_ref(), "F9");
        assert_eq!(picture_reserved("ctrl+shift+comma"), None);
        assert_eq!(picture_reserved("ctrl+alt+t"), Some(tr("垂直标签页")));
        sync(&AppConfig::default());
        Ok(())
    }

    #[test]
    fn ime_aliases_and_zoom_share_the_same_physical_chord() {
        for (raw, expected) in [
            ("ctrl+＜", "ctrl+shift+,"),
            ("ctrl+，", "ctrl+,"),
            ("ctrl++", "ctrl+="),
            ("ctrl+shift+=", "ctrl+="),
            ("ctrl+subtract", "ctrl+-"),
        ] {
            let k = stroke(raw);
            assert_eq!(chord(&k.modifiers, &k.key), expected);
        }
    }
}
