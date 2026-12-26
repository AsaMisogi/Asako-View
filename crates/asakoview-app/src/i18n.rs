//! 只翻译开发者明确标记的界面文案。路径、书名、用户分组名和第三方插件数据永不查表。
//! 语言切换是单个原子写入；后台任务生成错误时也可读取，不依赖 GPUI 线程。
use asakoview_core::config::Language;
use std::sync::atomic::{AtomicUsize, Ordering};
static COLUMN: AtomicUsize = AtomicUsize::new(0);

pub fn column() -> usize {
    COLUMN.load(Ordering::Relaxed)
}

fn resolve(pref: Language, lang: u16) -> usize {
    match pref {
        Language::ZhHans => 0,
        Language::ZhHant => 1,
        Language::En => 2,
        Language::Ja => 3,
        // LANGID 低 10 位为主语言。台湾、香港、澳门使用繁体，其余中文使用简体。
        Language::System => match lang {
            0x0404 | 0x0c04 | 0x1404 | 0x7c04 => 1,
            id if id & 0x3ff == 4 => 0,
            id if id & 0x3ff == 0x11 => 3,
            _ => 2,
        },
    }
}
pub fn apply(pref: Language) {
    #[cfg(windows)]
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    #[cfg(not(windows))]
    let lang = 0x409;
    COLUMN.store(resolve(pref, lang), Ordering::Relaxed);
}

/// 只供在建立 AppState 前便会退出的分支调用。serde 跳过书签、工作区等集合，
/// 不启动写者，也不会把“只读语言成功”当作整份设置有效。
pub fn startup_language() {
    #[derive(serde::Deserialize)]
    struct Preference {
        language: Language,
    }
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if let Ok(path) = asakoview_core::storage::settings_path()
            && let Ok(raw) = std::fs::read_to_string(path)
            && let Ok(pref) = toml::from_str::<Preference>(&raw)
        {
            apply(pref.language);
        }
    });
}
pub fn startup_tr(key: &'static str) -> &'static str {
    startup_language();
    tr(key)
}

include!(concat!(env!("OUT_DIR"), "/translations.rs"));

#[test]
fn chooses_display_language_and_honors_manual_choice() {
    for (id, col) in [
        (0x804, 0),
        (0x1004, 0),
        (0x404, 1),
        (0xc04, 1),
        (0x1404, 1),
        (0x7c04, 1),
        (0x411, 3),
        (0x409, 2),
        (0x40c, 2),
    ] {
        assert_eq!(resolve(Language::System, id), col);
        assert_eq!(resolve(Language::Ja, id), 3);
    }
}
