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

include!(concat!(env!("OUT_DIR"), "/translations.rs"));

#[test]
fn chooses_display_language_and_honors_manual_choice() {
    for (id, col) in [
        (0x804, 0),
        (0x1004, 0),
        (0x404, 1),
        (0xc04, 1),
        (0x1404, 1),
        (0x411, 3),
        (0x409, 2),
        (0x40c, 2),
    ] {
        assert_eq!(resolve(Language::System, id), col);
        assert_eq!(resolve(Language::Ja, id), 3);
    }
}
