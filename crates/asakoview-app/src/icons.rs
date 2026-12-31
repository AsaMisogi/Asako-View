//! 24×24 光学网格。一个零件只有一个资源名，线、底色是独立的 alpha 蒙版。
//! 内置图标走静态表；扩展自带路径由扩展模块缓存 SVG 蒙版。
//! 新增图标时先画静息构件，再在 compose 中编排局部铰链、颜色和笔画。
use super::*;
use anim::Pose;
use gpui::{AssetSource, Rgba, Transformation};
use std::borrow::Cow;
pub struct Assets;
macro_rules! mask {
    (line,$d:literal) => {concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" d=""#,$d,r#""/></svg>"#).as_bytes()};
    (fill,$d:literal) => {concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d=""#,$d,r#""/></svg>"#).as_bytes()};
}
macro_rules! parts {
    ($($name:ident $kind:ident $d:literal;)*)=>{
        $(const $name:&str=concat!("icons/",stringify!($name),".svg");)*
        const MASKS:&[(&str,&[u8])]=&[$(($name,mask!($kind,$d)),)*];
    }
}
impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == "icon.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../../../assets/icon.png"
            ))));
        }
        if path == "icon-small.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../../../assets/icon-small.png"
            ))));
        }
        if path == "wechat-appreciation.png" {
            // 保持用户提供的可扫码原件，不依赖网络，也不以主题色重绘码点。
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../../../assets/wechat-appreciation.png"
            ))));
        }
        Ok(MASKS
            .iter()
            .find(|(key, _)| *key == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }
    fn list(&self, prefix: &str) -> anyhow::Result<Vec<gpui::SharedString>> {
        Ok(MASKS
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, _)| (*k).into())
            .collect())
    }
}
parts! {
    // 格式栏沿用 24px 圆角描边。主体与语义细节分层，缩放时无需切换符号字体。
    MD_ITALIC line "M15 4L9 20";
    MD_ITALIC_DETAIL line "M10 4H20M4 20H14";
    MD_LINK line "M10 13a4 4 0 0 0 6 0l4-4a4 4 0 0 0-6-6l-2 2";
    MD_LINK_DETAIL line "M14 11a4 4 0 0 0-6 0l-4 4a4 4 0 0 0 6 6l2-2";
    MD_BULLET line "M9 6H21M9 12H21M9 18H21";
    MD_BULLET_DETAIL line "M3 6H4M3 12H4M3 18H4";
    MD_ORDERED line "M10 6H21M10 12H21M10 18H21";
    MD_ORDERED_DETAIL line "M3 5L5 4V10M3 10H7M3 15C3 12 8 13 6 16L3 20H7";
    MD_TASK line "M10 4H5Q3 4 3 6V18Q3 20 5 20H17Q19 20 19 18V12";
    MD_TASK_DETAIL line "M8 11L12 15L21 5";
    MD_QUOTE line "M5 5V19M8 5V19";
    MD_QUOTE_DETAIL line "M12 7H21M12 12H21M12 17H18";
    MD_FENCE line "M7 4H5Q3 4 3 6V18Q3 20 5 20H7M17 4H19Q21 4 21 6V18Q21 20 19 20H17";
    MD_FENCE_DETAIL line "M10 9L7 12L10 15M14 9L17 12L14 15";
    MD_TABLE line "M3 6Q3 4 5 4H19Q21 4 21 6V18Q21 20 19 20H5Q3 20 3 18Z";
    MD_TABLE_DETAIL line "M3 9H21M3 14H21M10 9V20";
    MD_FOOTNOTE line "M3 10H10M3 15H20M3 20H15";
    MD_FOOTNOTE_DETAIL line "M13 3H12V11H13M21 3H22V11H21M16 5L17 4V10";
    // 分件是为了独立缓存和运动；静息时也必须画出所有笔画，只有指针底色是装饰。
    EDIT_SWAPAXES line "M3.5 7.5h17M17 4l3.5 3.5L17 11";
    EDIT_SWAPAXES_DETAIL line "M20.5 16.5h-17M7 13l-3.5 3.5L7 20";
    EDIT_ALIGNRIGHT line "M3.5 4.5h17M10.5 9.5h10";
    EDIT_ALIGNRIGHT_DETAIL line "M3.5 14.5h17M10.5 19.5h10";
    EDIT_ALIGNMIDDLE line "M3.5 4.5h17M7 9.5h10";
    EDIT_ALIGNMIDDLE_DETAIL line "M3.5 14.5h17M7 19.5h10";
    EDIT_ALIGNLEFT line "M3.5 4.5h17M3.5 9.5h10";
    EDIT_ALIGNLEFT_DETAIL line "M3.5 14.5h17M3.5 19.5h10";
    EDIT_COMPAREEDIT line "M12 2v20M12 5H4.5Q3 5 3 6.5v11Q3 19 4.5 19h15q1.5 0 1.5-1.5v-11Q21 5 19.5 5Z";
    EDIT_COMPAREEDIT_DETAIL line "M12 11l6-6M12 17l9-9M16 19l5-5";
    EDIT_EDITREDO line "M20.5 9h-11a5.5 5.5 0 0 0 0 11h5";
    EDIT_EDITREDO_DETAIL line "M15.5 4l5 5-5 5";
    EDIT_EDITUNDO line "M3.5 9h11a5.5 5.5 0 0 1 0 11h-5";
    EDIT_EDITUNDO_DETAIL line "M8.5 4l-5 5 5 5";
    EDIT_ADJUSTMENTS line "M3 5h18M3 12h18M3 19h18";
    EDIT_ADJUSTMENTS_OUTER fill "M10.75 5a2.75 2.75 0 1 1-5.5 0 2.75 2.75 0 1 1 5.5 0ZM12.75 19a2.75 2.75 0 1 1-5.5 0 2.75 2.75 0 1 1 5.5 0Z";
    EDIT_ADJUSTMENTS_MIDDLE fill "M18.75 12a2.75 2.75 0 1 1-5.5 0 2.75 2.75 0 1 1 5.5 0Z";
    EDIT_DROPPER line "M13 6 5 14q-1 1-1 3v1l-1 3 3-1h1q2 0 3-1l8-8Z";
    EDIT_DROPPER_DETAIL line "M11.5 4.5l8 8M13.5 6.5l3-3a2.83 2.83 0 0 1 4 4l-3 3";
    EDIT_TYPETOOL line "M4 8V4h16v4";
    EDIT_TYPETOOL_DETAIL line "M12 4v16M8 20h8";
    EDIT_SHAPEBOX line "M3 10h11v11H3Z";
    EDIT_SHAPEBOX_DETAIL line "M21 8.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 1 1 11 0Z";
    EDIT_MOSAIC line "M3 3h18v18H3Z";
    EDIT_MOSAIC_TILES fill "M3 3h6v6H3ZM15 3h6v6h-6ZM9 9h6v6H9ZM3 15h6v6H3ZM15 15h6v6h-6Z";
    EDIT_CROPFRAME line "M6 2v16h16";
    EDIT_CROPFRAME_DETAIL line "M2 6h16v16M9 15l6-6";
    EDIT_MARQUEE line "M3.5 7V3.5H7M17 3.5h3.5V7M20.5 17v3.5H17M7 20.5H3.5V17";
    EDIT_MARQUEE_DETAIL line "M10.5 3.5h3M20.5 10.5v3M10.5 20.5h3M3.5 10.5v3";
    EDIT_MOVEOBJECT line "M5 3.5l13.5 8-5.8 1.7-2.6 5.8Z";
    EDIT_MOVEOBJECT_BG fill "M5 3.5l13.5 8-5.8 1.7-2.6 5.8Z";
    FILM_FRAME line "M2 5h20v14H2ZM2 8h20M2 16h20M12 8v8";
    FILM_HOLES line "M6 5v3m6-3v3m6-3v3M6 16v3m6-3v3m6-3v3";
    DIAL line "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 3v3M3 12h2m14 0h2M12 19v2";
    NEEDLE line "M14 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0m-.5-1.5 4-4";
    SAMPLES line "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3z";
    SAMPLE fill "M14 14h7v7h-7z";
    STACK line "M2 7l10-5 10 5-10 5ZM2 12l10 5 10-5";
    STACK_BOTTOM line "M2 17l10 5 10-5";
    EYE_SLASH line "M3 3l18 18";
    ERASER line "M8 20 3.4 15.4a2 2 0 0 1 0-2.8l9.2-9.2a2 2 0 0 1 2.8 0l5.2 5.2a2 2 0 0 1 0 2.8L12 20H8Zm-.9-11.1 8 8M12 20h9";
    ERASER_TIP fill "M8 20 3.4 15.4a2 2 0 0 1 0-2.8l3.7-3.7 8 8L12 20Z";
    MORE_DOT line "M11.5 12h1";
    PROJECTOR line "M2 4h20M4 4v12h16V4M12 16v3m-4 2 4-2 4 2";
    PROJECTOR_CHART line "M7 12l3-3 3 2 4-4";
    GLYPH_TURNLEFT line "M3.8 10A8.4 8.4 0 1 1 6 18";
    GLYPH_TURNLEFT_MARK line "M3.8 4.5V10h5.5";
    GLYPH_DETAILS line "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0Z";
    GLYPH_DETAILS_MARK line "M12 11v5m0-9v.5";
    GLYPH_GROUND line "M4 4h16v16H4zM4 12h16M12 4v16";
    GLYPH_GROUND_MARK line "M5 5l6 6m2 2 6 6";
    PADLOCK line "M6 10h12q2 0 2 2v7q0 2-2 2H6q-2 0-2-2v-7q0-2 2-2ZM12 14v3";
    SHACKLE_CLOSED line "M7.5 10V7a4.5 4.5 0 0 1 9 0v3";
    SHACKLE_OPEN line "M7.5 10V7a4.5 4.5 0 0 1 9 0";
    MIRROR_AXIS line "M12 2v3m0 3v3m0 3v3m0 3v2";
    MIRROR_SIDES line "M8 5 2 18h6ZM16 5l6 13h-6Z";
    PRINTER line "M6 8V3h12v5M6 17H3v-7q0-2 2-2h14q2 0 2 2v7h-3M17 11h1";
    PRINT_SHEET line "M6 14h12v7H6zM9 17.5h6";
    GLYPH_PANLOCK line "M4 9V4h5m6 0h5v5m0 6v5h-5M9 20H4v-5";
    GLYPH_PANLOCK_MARK line "M9 12h6m-3-3v6";
    GLYPH_SLIDES line "M3 5h18v14H3z";
    GLYPH_SLIDES_MARK line "M10 9l5 3-5 3z";
    GLYPH_PAUSE line "M8 5v14";
    GLYPH_PAUSE_MARK line "M16 5v14";
    GLYPH_SYNCSCROLL line "M10 14a4 4 0 0 0 6 0l4-4a4.24 4.24 0 0 0-6-6l-2 2";
    GLYPH_SYNCSCROLL_MARK line "M14 10a4 4 0 0 0-6 0l-4 4a4.24 4.24 0 0 0 6 6l2-2";
    GLYPH_ROWS line "M3 4h18v16H3z";
    GLYPH_ROWS_MARK line "M3 12h18";
    GLYPH_EYE line "M2 12q10-15 20 0Q12 27 2 12Z";
    GLYPH_EYE_MARK line "M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z";
    GLYPH_SORTASC line "M3 6h4M3 12h7M3 18h10";
    GLYPH_SORTASC_MARK line "M17 19V5m-4 4 4-4 4 4";
    GLYPH_SORTDESC line "M3 6h10M3 12h7M3 18h4";
    GLYPH_SORTDESC_MARK line "M17 5v14m-4-4 4 4 4-4";
    FULLSCREEN_TOP line "M9 3H3V9M15 3H21V9";
    FULLSCREEN_BOTTOM line "M21 15V21H15M9 21H3V15";
    EXIT_FULLSCREEN_TOP line "M3 9H9V3M15 3V9H21";
    EXIT_FULLSCREEN_BOTTOM line "M21 15H15V21M9 21V15H3";
    BARE line "M3 5H21V19H3Z";
    BARE_R line "M8 15L16 9M11 9H16V13M13 15H8V11";
    PIN line "M8 3H16M9 3L8 11L5 15H19L16 11L15 3";
    PIN_STEM line "M12 15V22";
    TOP line "M4 4H20";
    TOP_ARROW line "M12 21V8M6 14L12 8L18 14";
    PARENT_STEM line "M12 20V4";
    PARENT_HEAD line "M5 11l7-7 7 7";
    WEB line "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0Z";
    MERIDIAN line "M3 12h18M12 3C6 8 6 16 12 21C18 16 18 8 12 3Z";
    WORKSPACE line "M3 10 12 5l9 5-9 5z";
    WORKSPACE_BASE line "M3 15l9 5 9-5";
    PAIR line "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2Z";
    PAIR_DIVIDER line "M12 4V20";
    FAVORITE_BG fill "M12 4l2.5 5 5.5 1-4 4 1 5-5-2.7L7 19l1-5-4-4 5.5-1Z";
    FAVORITE line "M12 2.5l3 6 6.6 1-4.8 4.7 1.1 6.6-5.9-3.1-5.9 3.1 1.1-6.6-4.8-4.7 6.6-1Z";
    TREE line "M5 8v10q0 1 1 1h3M5 12h4M3 3h6v5H3Z";
    TREE_LEAVES line "M12 9h9v5h-9ZM12 17h9v5h-9Z";
    PICTURE line "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2ZM3 16l5-5 4 4 3-3 6 6";
    PICTURE_SUN fill "M17.7 8.4a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 1 1 3.4 0Z";
    PDF_MARK line "M5 17q4 1 7-9c1-4-3-4-2 0q3 8 8 7c2-2-2-3-6-2q-7 1-7 4Z";
    MD_MARK line "M5.6 15V9l3.2 3.4L12 9v6m4.5-6v6m-2-2 2 2 2-2";
    BRACKETS line "M7 6 1.8 12 7 18m10-12 5.2 6-5.2 6";
    SLASH line "M14 4 10 20";
    TV line "M5 6h14q3 0 3 3v9q0 3-3 3H5q-3 0-3-3V9q0-3 3-3Z M7 2l4 4m6-4-4 4";
    TV_EYES fill "M7 11h2.5v5H7zM14.5 11H17v5h-2.5Z";
    CAT fill "M12 1a11 11 0 0 0-3.5 21.4c.6.1.8-.2.8-.6v-2c-3.2.7-3.8-1.4-3.8-1.4-.6-1.4-1.5-1.8-1.5-1.8-1-.7.1-.7.1-.7 1.2.1 1.9 1.2 1.9 1.2 1 1.8 2.8 1.3 3.4 1 .1-.8.4-1.3.8-1.6-2.6-.3-5.2-1.3-5.2-5.6 0-1.2.4-2.2 1.2-3-.1-.3-.5-1.6.1-3.2 0 0 1-.3 3.3 1.2a11 11 0 0 1 5.9 0C17.7 4.4 18.7 4.7 18.7 4.7c.7 1.6.3 2.9.2 3.2.7.8 1.1 1.8 1.1 3 0 4.3-2.6 5.3-5.1 5.6.4.4.8 1.1.8 2.1v3.2c0 .4.2.7.8.6A11 11 0 0 0 12 1Z";
    BARS line "M3 8h18M3 16h18";
    EXPAND line "M9 10l3-3 3 3M9 14l3 3 3-3";
    GEAR line "M10.8 2.1h2.4q.8 0 1 1l.35 1.47 2.05 1.18 1.52-.45q.9-.29 1.37.53l1.28 2.21q.45.8-.21 1.46l-1.12 1.14v2.72l1.12 1.14q.66.66.21 1.46l-1.28 2.21q-.47.82-1.37.53l-1.52-.45-2.05 1.18-.35 1.47q-.2 1-1 1h-2.4q-.8 0-1-1l-.35-1.47-2.05-1.18-1.52.45q-.9.29-1.37-.53l-1.28-2.21q-.45-.8.21-1.46l1.12-1.14v-2.72L3.44 9.5q-.66-.66-.21-1.46l1.28-2.21q.47-.82 1.37-.53l1.52.45 2.05-1.18.35-1.47q.2-1 1-1Z";
    HUB line "M15.25 12a3.25 3.25 0 1 1-6.5 0 3.25 3.25 0 1 1 6.5 0Z";
    RING fill "M17.6 12a5.6 5.6 0 1 1-11.2 0 5.6 5.6 0 1 1 11.2 0 M14.9 12a2.9 2.9 0 1 0-5.8 0 2.9 2.9 0 1 0 5.8 0";
    FRAME line "M5.6 3.8h12.8q2.8 0 2.8 2.8v10.8q0 2.8-2.8 2.8H5.6q-2.8 0-2.8-2.8V6.6q0-2.8 2.8-2.8Z";
    SPINE line "M7 4v16";
    SPINE_BG fill "M3 7Q3 4 6 4h1v16H6q-3 0-3-3Z";
    RULER line "M17 4v16";
    TRACK fill "M17 4h1q3 0 3 3v10q0 3-3 3h-1Z";
    THUMBS line "M17.3 8h.9m-.9 4h.9m-.9 4h.9";
    HOUSE line "M5 10v8q0 2.5 2.4 2.5h2.35v-5q0-1.3 1.3-1.3h1.9q1.3 0 1.3 1.3v5h2.35Q19 20.5 19 18v-8";
    ROOF line "M2.4 11.1 10.5 4q1.5-1.35 3 0l8.1 7.1";
    ROOF_BG fill "M3.4 10.8 12 3l8.6 7.8Z";
    FOLDER line "M2.75 17V6.8q0-2.3 2.3-2.3h4l3.1 3H18q2 0 2 2";
    PAPER line "M7.5 11.4V10q0-1.2 1.2-1.2h7.6q1.2 0 1.2 1.2v1.4";
    FLAP line "M2.75 17.5 5.2 12q.45-1 1.7-1h13.4q1.9 0 1.25 1.8l-2.05 5.5q-.45 1.2-2 1.2H4.3q-2.1 0-1.55-2Z";
    FLAP_BG fill "M2.8 18.5 5.8 11h16l-3 8.5H4Z";
    DISK line "M8.5 3h7.3L21 8.2V18q0 3-3 3H6q-3 0-3-3V6q0-3 3-3ZM8 17h8";
    DROP line "M12 6v7m-3-3 3 3 3-3";
    TICK line "m7.8 10 3 3 5.5-6";
    BOX line "M11 4H6q-2 0-2 2v12q0 2 2 2h12q2 0 2-2v-6";
    LAUNCH line "m11 13 8-8m-6 0h6v6";
    LENS line "M17 10.2a6.8 6.8 0 1 1-13.6 0 6.8 6.8 0 1 1 13.6 0Z";
    LENS_BG fill "M17 10.2a6.8 6.8 0 1 1-13.6 0 6.8 6.8 0 1 1 13.6 0Z";
    HANDLE line "m15.3 15.3 5.3 5.3";
    CORNER line "M4 9V6q0-2 2-2h3";
    CENTER fill "M9 9h6v6H9Z";
    PAGE_A line "M5 10.4V5q0-1.6 1.6-1.6h10.8Q19 3.4 19 5v5.4Z";
    PAGE_B line "M5 13.6h14V19q0 1.6-1.6 1.6H6.6Q5 20.6 5 19Z";
    JOIN fill "M5 9h14v6H5Z";
    SELECT line "M8.5 4Q12 4 12 7q0-3 3.5-3M12 7v10q0 3-3.5 3M12 17q0 3 3.5 3M9 12h6";
    RANGE fill "M4 6h16v12H4Z";
    PALM line "M7 12V6.4a1.65 1.65 0 0 1 3.3 0V11 4.1a1.65 1.65 0 0 1 3.3 0V11 5.4a1.65 1.65 0 0 1 3.3 0V12 8.3a1.65 1.65 0 0 1 3.3 0v6q0 7-7 7.2-4.2.15-6.7-3.4L3 12.8q-.85-1.4.55-2.05 1.2-.6 3.45 1.25Z";
    GRIP fill "M7.2 12.2 20 10v5q0 6.3-7 6.3-4.2 0-6.4-3.5L3 12.4Z";
    NIB line "M3.2 18.5 5.6 8.4 14 6l4 4-2.4 8.1-12.4.4ZM3.8 18l5.1-5.1m5.1-7L17.5 2.5l4 4L18 10M11 12a1 1 0 1 1-2 0 1 1 0 1 1 2 0Z";
    NIB_BG fill "M3.5 18.5 14 6l4 4-2.5 8Z";
    MARKER line "m5.7 13 10-10 5.2 5.2-10 10-5.2-5.2Zm1 1-3.3 4h7M13 6l5 5";
    BAND fill "M3 18h18v4H3Z";
    U line "M6.4 4v7.4a5.6 5.6 0 1 0 11.2 0V4";
    S line "M17.4 6.3Q15.9 3.5 12 3.5q-5.5 0-5.5 4 0 1.6 2.3 2.7m6.4 3.6q2.6 1 2.6 3.1 0 3.6-5.8 3.6-4.4 0-6.1-3.2";
    FOLD_DOWN line "M5.5 6.5 12 13l6.5-6.5";
    FOOT line "M4.5 18.5h15";
    RULE line "M3.5 12h17";
    BUBBLE line "M5.5 4H18.5Q21 4 21 6.5v9q0 2.5-2.5 2.5h-8l-5 3.4V18Q3 18 3 15.5v-9Q3 4 5.5 4Z";
    TEXT line "M7.5 9h9";
    BASE line "M5 16v5m14-5v5M5 18.5h14";
    FLOAT line "M5 4h14q2 0 2 2v4q0 2-2 2H5q-2 0-2-2V6q0-2 2-2ZM7 8h.1m4.85 0h.1m4.85 0h.1";
    FLOAT_BG fill "M3 4h18v8H3Z";
    BACK line "M5.1 16.5q-2 0-2-2V5.2q0-2 2-2h9.3q2 0 2 2";
    FRONT line "M10 8h8q2 0 2 2v8q0 2-2 2h-8q-2 0-2-2v-8q0-2 2-2Z";
    FRONT_BG fill "M8 8h12v12H8Z";
    BIN line "m5.6 6 .9 12.3Q6.7 21 9 21h6q2.3 0 2.5-2.7L18.4 6M10 10v7m4-7v7";
    LID line "M3.5 6h17M9 6V4q0-1.5 1.5-1.5h3Q15 2.5 15 4v2";
    MOON line "M20.6 14.2A8.8 8.8 0 0 1 9.8 3.4 8.8 8.8 0 1 0 20.6 14.2Z";
    STAR line "M17 2.9q.4 3.2 3.6 3.6Q17.4 7 17 10.1 16.5 7 13.4 6.5 16.5 6 17 2.9Z";
    STAR_BG fill "M17 2.9 20.6 6.5 17 10.1 13.4 6.5Z";
    SUN line "M12 2v2m0 16v2M2 12h2m16 0h2M4.9 4.9l1.4 1.4m11.4 11.4 1.4 1.4M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0Z";
    SUN_BG fill "M12 7a5 5 0 0 1 0 10Z";
    TURN line "M20.2 10A8.4 8.4 0 1 0 18 18";
    TIP line "M20.2 4.5V10h-5.5";
    ARC line "M3.5 10A8.6 8.6 0 0 1 19 7.2L21 10m0-5v5h-5";
    BOUNDS line "M3 5v14M21 5v14";
    ARROW line "m9 9-3 3 3 3M6 12h6";
    FIT line "M7 3h10q1.5 0 1.5 1.5v15Q18.5 21 17 21H7q-1.5 0-1.5-1.5v-15Q5.5 3 7 3Z";
    ONE line "m3.5 10 3-2.5V17M16 10l3-2.5V17";
    DOTS line "M11.5 10v.15m0 4.2v.15";
    CHEVRON line "m15 5.5-6.5 6.5 6.5 6.5";
    DASH line "M5 12h14";
    CROSS line "M5.5 5.5l13 13";
    PUZZLE line "M4 5h5a3 3 0 1 1 6 0h5v5a3 3 0 1 0 0 6v4q0 1-1 1h-4a3 3 0 1 0-6 0H5q-1 0-1-1v-4a3 3 0 1 0 0-6Z";
    KEYS line "M7 10h.15m4.8 0h.15m4.8 0h.15M8.5 14.3h7";
    LEFT line "M12 6Q8 3.6 3 5v14q5-1.4 9 1Z";
    RIGHT line "M12 6q4-2.4 9-1v14q-5-1.4-9 1";
    LEAF fill "M12 6q4-2.4 9-1v14q-5-1.4-9 1Z";
    PAGE line "M5 5q0-2 2-2h7l5 5v11q0 2-2 2H7q-2 0-2-2ZM14 3v5h5";
    LINES line "M9 12h6m-6 4h4";
    CHECK line "m4.5 12 5 5";
    SWEEP line "M9.5 17 20 6.5";
    TAIL line "M9 12h10";
    SHORT line "M5 12h7";
    MAX line "M6 4h12q2 0 2 2v12q0 2-2 2H6q-2 0-2-2V6q0-2 2-2Z";
    OVER line "M8 5.2q0-1.7 2-1.7h8.5q2 0 2 2V14q0 2-1.7 2";
}
pub fn logo(n: f32) -> Div {
    // 托盘与标题栏使用简化稿，主页使用完整稿；两份都来自 assets 下的朝子矢量图。
    let path = if n <= 32. {
        "icon-small.png"
    } else {
        "icon.png"
    };
    div()
        .flex_none()
        .size(px(n))
        .child(gpui::img(path).size_full())
}

/// 局部姿态均以 24 格计量。GPUI 的中心为整个 SVG 的中心，不是路径重心。
#[derive(Clone, Copy)]
struct Part {
    mask: &'static str,
    dx: f32,
    dy: f32,
    angle: f32,
    sx: f32,
    sy: f32,
    pivot: (f32, f32),
    color: Option<Rgba>,
    alpha: f32,
}
fn part(mask: &'static str) -> Part {
    Part {
        mask,
        dx: 0.,
        dy: 0.,
        angle: 0.,
        sx: 1.,
        sy: 1.,
        pivot: (12., 12.),
        color: None,
        alpha: 1.,
    }
}
impl Part {
    fn shift(mut self, x: f32, y: f32) -> Self {
        self.dx = x;
        self.dy = y;
        self
    }
    fn about(mut self, x: f32, y: f32) -> Self {
        self.pivot = (x, y);
        self
    }
    fn turn(mut self, angle: f32) -> Self {
        self.angle = angle;
        self
    }
    fn stretch(mut self, x: f32, y: f32) -> Self {
        self.sx = x;
        self.sy = y;
        self
    }
    fn wash(mut self, color: Rgba, alpha: f32) -> Self {
        self.color = Some(color);
        self.alpha = alpha;
        self
    }
    fn fade(mut self, alpha: f32) -> Self {
        self.alpha = alpha;
        self
    }
    fn transform(&self, n: f32, press: f32) -> Transformation {
        let scale = 1. - 0.06 * press;
        let r = self.angle.to_radians();
        let (s, c) = r.sin_cos();
        let (x, y) = (self.pivot.0 - 12., self.pivot.1 - 12.);
        // translation = (I - R·S)(p - c)，再叠加部件位移和整枚按压。
        let tx = x - (c * self.sx * x - s * self.sy * y) + self.dx;
        let ty = y - (s * self.sx * x + c * self.sy * y) + self.dy;
        Transformation::scale(size(self.sx * scale, self.sy * scale))
            .with_rotation(gpui::radians(r))
            .with_translation(point(px(tx * n * scale / 24.), px(ty * n * scale / 24.)))
            .with_alpha(self.alpha.clamp(0., 1.))
    }
}
/// 从单一清单生成名字和枚举。新增了键却没有编排时，Rust 的穷尽匹配会直接报错。
macro_rules! catalog {
    ($($id:ident => $name:literal),* $(,)?)=>{
        enum Glyph { $($id),* }
        impl Glyph {
            fn lookup(name:&str)->Self {
                match name { $($name=>Self::$id,)* _=>unreachable!("未注册的图标 {name}") }
            }
        }
        // 外部名字必须先查表；不能把任意字符串传给要求穷尽的 lookup 或泄漏为静态字符串。
        pub(crate) fn builtin(name: &str) -> Option<&'static str> {
            match name { $($name=>Some($name),)* _=>None }
        }
        #[cfg(test)]
        const NAMES:&[&str]=&[$($name),*];
    };
}
catalog! {
        MdItalic => "md-italic",
        MdLink => "md-link",
        MdBullet => "md-bullet",
        MdOrdered => "md-ordered",
        MdTask => "md-task",
        MdQuote => "md-quote",
        MdFence => "md-fence",
        MdTable => "md-table",
        MdFootnote => "md-footnote",
        SwapAxes => "swapaxes",
        AlignRight => "alignright",
        AlignMiddle => "alignmiddle",
        AlignLeft => "alignleft",
        CompareEdit => "compareedit",
        EditRedo => "editredo",
        EditUndo => "editundo",
        Adjustments => "adjustments",
        Dropper => "dropper",
        TypeTool => "typetool",
        ShapeBox => "shapebox",
        Mosaic => "mosaic",
        CropFrame => "cropframe",
        Marquee => "marquee",
        MoveObject => "moveobject",
        Filmstrip => "filmstrip",
        Layers => "layers",
        Sampling => "sampling",
        FreeRotate => "free-rotate",
        EyeOff => "eye-off",
        TurnLeft => "turn-left",
        Details => "details",
        Ground => "ground",
        Padlock => "padlock",
        Unlocked => "unlocked",
        MirrorX => "mirror-x",
        MirrorY => "mirror-y",
        PanLock => "pan-lock",
        Slides => "slides",
        Pause => "pause",
        SyncScroll => "sync-scroll",
        Rows => "rows",
        Eye => "eye",
        SortAsc => "sort-asc",
        SortDesc => "sort-desc",
        Settings => "settings",
        Side => "side",
        Minimap => "minimap",
        Home => "home",
        Open => "open",
        Print => "print",
        Save => "save",
        Tear => "tear",
        Search => "search",
        Focus => "focus",
        Seam => "seam",
        Select => "select",
        Hand => "hand",
        Ink => "ink",
        Eraser => "eraser",
        Highlight => "highlight",
        Underline => "underline",
        Strike => "strike",
        Note => "note",
        Selbar => "selbar",
        Copy => "copy",
        Delete => "delete",
        Night => "night",
        Theme => "theme",
        Rotate => "rotate",
        Refresh => "refresh",
        Width => "width",
        Fit => "fit",
        Actual => "actual",
        Prev => "prev",
        Next => "next",
        Up => "up",
        Parent => "parent",
        Down => "down",
    Collapse => "collapse",
        Plus => "plus",
        Minus => "minus",
        Close => "close",
        Puzzle => "puzzle",
        Keys => "keys",
        More => "more",
        Book => "book",
        Projector => "presentation",
        File => "file",
        Picture => "picture",
        Fullscreen => "fullscreen", ExitFullscreen => "exit-fullscreen", Bare => "bare", Pin => "pin", Top => "top", Web => "web", Workspace => "workspace", Pair => "pair",Star => "star",
        Tree => "tree",
    Pdf => "pdf", Markdown => "markdown", Code => "code", Bili => "bilibili", Github => "github", Bars => "bars", Expand => "expand",
        Check => "check",
        Max => "max",
        Restore => "restore"
}
fn compose(name: &str, p: Pose, system: bool, accent: Rgba, mut draw: impl FnMut(Part)) {
    let (h, a, k) = (p.hover, p.active, p.kick);
    let v = a + (1. - a) * h;
    let light = 0.19 * h + 0.29 * a;
    let spin = anim::ease_out_back(k);
    let glow = |mask| part(mask).wash(accent, light);
    let direction = |angle: f32| {
        let (s, c) = angle.to_radians().sin_cos();
        let head = part(CHEVRON).turn(angle).shift(-1.8 * h * c, -1.8 * h * s);
        let tail = part(TAIL).stretch(h, 1.).turn(angle).wash(accent, 0.7 * h);
        [tail, head]
    };
    let ruler = |angle: f32| {
        let (s, c) = angle.to_radians().sin_cos();
        part(ARROW).turn(angle).shift(-v * c, -v * s)
    };
    match Glyph::lookup(name) {
        Glyph::MdItalic => {
            draw(part(MD_ITALIC));
            draw(part(MD_ITALIC_DETAIL));
        }
        Glyph::MdLink => {
            draw(part(MD_LINK));
            draw(part(MD_LINK_DETAIL).shift(0., -h));
        }
        Glyph::MdBullet => {
            draw(part(MD_BULLET));
            draw(part(MD_BULLET_DETAIL).shift(0., -h));
        }
        Glyph::MdOrdered => {
            draw(part(MD_ORDERED));
            draw(part(MD_ORDERED_DETAIL).shift(0., -h));
        }
        Glyph::MdTask => {
            draw(part(MD_TASK));
            draw(part(MD_TASK_DETAIL).shift(0., -h));
        }
        Glyph::MdQuote => {
            draw(part(MD_QUOTE));
            draw(part(MD_QUOTE_DETAIL).shift(0., -h));
        }
        Glyph::MdFence => {
            draw(part(MD_FENCE));
            draw(part(MD_FENCE_DETAIL).shift(0., -h));
        }
        Glyph::MdTable => {
            draw(part(MD_TABLE));
            draw(part(MD_TABLE_DETAIL).shift(0., -h));
        }
        Glyph::MdFootnote => {
            draw(part(MD_FOOTNOTE));
            draw(part(MD_FOOTNOTE_DETAIL).shift(0., -h));
        }
        Glyph::SwapAxes => {
            draw(part(EDIT_SWAPAXES).shift(h, 0.));
            draw(part(EDIT_SWAPAXES_DETAIL).shift(-h, 0.));
        }
        Glyph::AlignRight => {
            draw(part(EDIT_ALIGNRIGHT));
            draw(part(EDIT_ALIGNRIGHT_DETAIL));
        }
        Glyph::AlignMiddle => {
            draw(part(EDIT_ALIGNMIDDLE));
            draw(part(EDIT_ALIGNMIDDLE_DETAIL));
        }
        Glyph::AlignLeft => {
            draw(part(EDIT_ALIGNLEFT));
            draw(part(EDIT_ALIGNLEFT_DETAIL));
        }
        Glyph::CompareEdit => {
            draw(part(EDIT_COMPAREEDIT));
            draw(part(EDIT_COMPAREEDIT_DETAIL));
        }
        Glyph::EditRedo => {
            draw(part(EDIT_EDITREDO));
            draw(part(EDIT_EDITREDO_DETAIL));
        }
        Glyph::EditUndo => {
            draw(part(EDIT_EDITUNDO));
            draw(part(EDIT_EDITUNDO_DETAIL));
        }
        Glyph::Adjustments => {
            draw(part(EDIT_ADJUSTMENTS));
            draw(part(EDIT_ADJUSTMENTS_OUTER).shift(h, 0.));
            draw(part(EDIT_ADJUSTMENTS_MIDDLE).shift(-h, 0.));
        }
        Glyph::Dropper => {
            draw(part(EDIT_DROPPER));
            draw(part(EDIT_DROPPER_DETAIL));
        }
        Glyph::TypeTool => {
            draw(part(EDIT_TYPETOOL));
            draw(part(EDIT_TYPETOOL_DETAIL));
        }
        Glyph::ShapeBox => {
            draw(part(EDIT_SHAPEBOX));
            draw(part(EDIT_SHAPEBOX_DETAIL));
        }
        Glyph::Mosaic => {
            draw(part(EDIT_MOSAIC));
            draw(part(EDIT_MOSAIC_TILES));
        }
        Glyph::CropFrame => {
            draw(part(EDIT_CROPFRAME));
            draw(part(EDIT_CROPFRAME_DETAIL));
        }
        Glyph::Marquee => {
            let scale = 1. + 0.06 * h;
            draw(part(EDIT_MARQUEE).stretch(scale, scale));
            draw(part(EDIT_MARQUEE_DETAIL).stretch(scale, scale));
        }
        Glyph::MoveObject => {
            draw(glow(EDIT_MOVEOBJECT_BG));
            draw(part(EDIT_MOVEOBJECT));
        }
        Glyph::Filmstrip => {
            draw(part(FILM_FRAME));
            draw(part(FILM_HOLES).wash(accent, light));
        }
        Glyph::Layers => {
            draw(part(STACK));
            draw(part(STACK_BOTTOM).shift(0., v));
        }
        Glyph::Sampling => {
            draw(part(SAMPLES));
            draw(part(SAMPLE).wash(accent, light));
        }
        Glyph::FreeRotate => {
            draw(part(DIAL));
            draw(part(NEEDLE).turn(45. * h));
        }
        Glyph::EyeOff => {
            draw(part(GLYPH_EYE));
            draw(part(EYE_SLASH).wash(accent, light));
        }
        Glyph::TurnLeft => {
            // 与顺时针 Rotate 对称：悬停轻转，点击时沿逆时针完整旋回。
            let angle = -30. * h - 360. * spin;
            draw(part(GLYPH_TURNLEFT).turn(angle));
            draw(part(GLYPH_TURNLEFT_MARK).turn(angle));
        }
        Glyph::Details => {
            draw(part(GLYPH_DETAILS));
            draw(part(GLYPH_DETAILS_MARK).shift(0., -v));
        }
        Glyph::Ground => {
            draw(part(GLYPH_GROUND));
            draw(part(GLYPH_GROUND_MARK).wash(accent, light));
        }
        Glyph::Padlock | Glyph::Unlocked => {
            draw(part(PADLOCK));
            draw(
                part(if name == "padlock" {
                    SHACKLE_CLOSED
                } else {
                    SHACKLE_OPEN
                })
                .shift(0., -v),
            );
        }
        Glyph::MirrorX | Glyph::MirrorY => {
            let angle = if name == "mirror-x" { 0. } else { 90. };
            draw(part(MIRROR_AXIS).turn(angle));
            draw(part(MIRROR_SIDES).turn(angle).shift(0., -v));
        }
        Glyph::PanLock => {
            draw(part(GLYPH_PANLOCK));
            draw(part(GLYPH_PANLOCK_MARK).turn(90. * h));
        }
        Glyph::Slides => {
            draw(part(GLYPH_SLIDES));
            draw(part(GLYPH_SLIDES_MARK).shift(v, 0.));
        }
        Glyph::Pause => {
            draw(part(GLYPH_PAUSE));
            draw(part(GLYPH_PAUSE_MARK).shift(v, 0.));
        }
        Glyph::SyncScroll => {
            draw(part(GLYPH_SYNCSCROLL));
            draw(part(GLYPH_SYNCSCROLL_MARK).shift(-v, v));
        }
        Glyph::Rows => {
            draw(part(GLYPH_ROWS));
            draw(part(GLYPH_ROWS_MARK).shift(0., v));
        }
        Glyph::Eye => {
            draw(part(GLYPH_EYE));
            draw(part(GLYPH_EYE_MARK).shift(v, 0.));
        }
        Glyph::SortAsc => {
            draw(part(GLYPH_SORTASC));
            draw(part(GLYPH_SORTASC_MARK).shift(0., -v));
        }
        Glyph::SortDesc => {
            draw(part(GLYPH_SORTDESC));
            draw(part(GLYPH_SORTDESC_MARK).shift(0., v));
        }
        Glyph::Fullscreen => {
            draw(part(FULLSCREEN_TOP).shift(0., -0.7 * h));
            draw(part(FULLSCREEN_BOTTOM).shift(0., 0.7 * h));
        }
        Glyph::ExitFullscreen => {
            draw(part(EXIT_FULLSCREEN_TOP).shift(0., 0.7 * h));
            draw(part(EXIT_FULLSCREEN_BOTTOM).shift(0., -0.7 * h));
        }
        Glyph::Bare => {
            draw(part(BARE));
            draw(part(BARE_R).stretch(1. + 0.2 * v, 1. + 0.2 * v));
        }
        Glyph::Top => {
            draw(part(TOP));
            draw(part(TOP_ARROW).shift(0., -v));
        }
        Glyph::Pin => {
            draw(part(PIN).turn(20. * v));
            draw(part(PIN_STEM).turn(20. * v));
        }
        Glyph::Web => {
            draw(part(WEB));
            draw(part(MERIDIAN).turn(25. * v));
        }
        Glyph::Workspace => {
            draw(part(WORKSPACE).shift(0., -v));
            draw(part(WORKSPACE_BASE).shift(0., v));
        }
        Glyph::Pair => {
            draw(part(PAIR));
            draw(part(PAIR_DIVIDER).shift(2. * h, 0.));
        }
        Glyph::Star => {
            draw(glow(FAVORITE_BG).turn(10. * v));
            draw(part(FAVORITE).turn(10. * v));
        }
        Glyph::Tree => {
            draw(part(TREE));
            draw(part(TREE_LEAVES).shift(1.1 * v, 0.));
        }
        Glyph::Picture => {
            draw(part(PICTURE));
            draw(glow(PICTURE_SUN).shift(0., -1.1 * v));
        }
        Glyph::Settings => {
            draw(glow(RING));
            draw(part(GEAR).turn(24. * h * (1. - a) + 60. * a));
            draw(part(HUB));
        }
        Glyph::Side => {
            let x = 2.6 * a + 0.9 * h;
            draw(glow(SPINE_BG).about(3., 12.).stretch(1. + x / 4., 1.));
            draw(part(FRAME));
            draw(part(SPINE).shift(x, 0.));
        }
        Glyph::Minimap => {
            let x = 2.4 * a + h;
            draw(glow(TRACK).about(21., 12.).stretch(1. + x / 4., 1.));
            draw(part(FRAME));
            draw(part(RULER).shift(-x, 0.));
            draw(part(THUMBS).fade(v).shift(1.5 - 0.52 * x, 0.6 * (1. - v)));
        }
        Glyph::Home => {
            draw(part(HOUSE));
            draw(part(ROOF_BG).wash(rgb(0xe6a44c), light).shift(0., -h));
            draw(part(ROOF).shift(0., -h));
        }
        Glyph::Open => {
            draw(part(FOLDER));
            draw(part(PAPER).shift(0., -2.7 * v));
            for layer in [glow(FLAP_BG), part(FLAP)] {
                draw(layer.about(12., 19.5).stretch(1., 1. - 0.24 * v));
            }
        }
        Glyph::Print => {
            draw(part(PRINTER));
            draw(part(PRINT_SHEET).shift(0., 1.2 * v));
        }
        Glyph::Save => {
            // 只由成功写回触发；对勾停留片刻，再把箭头交还给常态。
            let done = (k * 5.).min((1. - k) * 5.).clamp(0., 1.);
            let pop = 0.6 + 0.4 * anim::ease_out_back((k * 3.6).min(1.));
            draw(part(DISK));
            draw(part(DROP).shift(0., h).fade(1. - done));
            draw(part(TICK).wash(accent, done).stretch(pop, pop));
        }
        Glyph::Tear => {
            draw(part(BOX));
            draw(part(LAUNCH).shift(2. * v, -2. * v));
        }
        Glyph::Search => {
            for layer in [glow(LENS_BG), part(LENS), part(HANDLE)] {
                draw(
                    layer
                        .about(10.2, 10.2)
                        .turn(-7. * v)
                        .stretch(1. + 0.06 * v, 1. + 0.06 * v),
                );
            }
        }
        Glyph::Focus => {
            let d = 2. * a - 1.2 * h * (1. - a);
            draw(glow(CENTER));
            for (i, (x, y)) in [(d, d), (-d, d), (-d, -d), (d, -d)].into_iter().enumerate() {
                draw(part(CORNER).turn(90. * i as f32).shift(x, y));
            }
        }
        Glyph::Seam => {
            draw(glow(JOIN).stretch(1., v));
            draw(part(PAGE_A).shift(0., 1.6 * a + 0.35 * h * (1. - a)));
            draw(part(PAGE_B).shift(0., -1.6 * a - 0.35 * h * (1. - a)));
        }
        Glyph::Select => {
            draw(glow(RANGE).stretch(0.55 + 0.45 * v, 1.));
            draw(part(SELECT));
        }
        Glyph::Hand => {
            for layer in [glow(GRIP), part(PALM)] {
                draw(layer.about(13., 20.).turn(-8. * h - 3. * a + 5. * p.press));
            }
        }
        Glyph::Eraser => {
            for layer in [glow(ERASER_TIP), part(ERASER)] {
                draw(layer.shift(-1.2 * h, 0.).about(9., 19.).turn(-5. * v));
            }
        }
        Glyph::Ink => {
            for layer in [glow(NIB_BG), part(NIB)] {
                draw(layer.about(16., 7.).turn(-6. * h + 3. * a));
            }
        }
        Glyph::Highlight => {
            draw(
                part(BAND)
                    .wash(rgb(0xefbb36), 0.32 + 0.58 * v)
                    .about(3., 18.)
                    .stretch(0.37 + 0.63 * v, 1.),
            );
            draw(part(MARKER).about(6., 17.).turn(-7. * v));
        }
        Glyph::Underline => {
            draw(part(U).shift(0., -v));
            draw(part(RULE).stretch(0.79 + 0.21 * v, 1.).shift(0., 8.5));
        }
        Glyph::Strike => {
            draw(part(S));
            draw(
                part(RULE)
                    .stretch(0.77 + 0.23 * v, 1.)
                    .shift(-1.6 * (1. - v), 0.),
            );
        }
        Glyph::Note => {
            draw(part(BUBBLE).shift(0., -1.4 * v));
            draw(part(TEXT).shift(0., -1.4 * v).fade(0.75 + 0.25 * v));
            draw(
                part(TEXT)
                    .about(7.5, 9.)
                    .stretch(0.44 + 0.22 * v * v, 1.)
                    .shift(0., 4. - 1.4 * v)
                    .fade(0.6 + 0.4 * v),
            );
        }
        Glyph::Selbar => {
            draw(part(BASE));
            draw(glow(FLOAT_BG).shift(0., -h));
            draw(part(FLOAT).shift(0., -h).fade(0.65 + 0.35 * v));
            // 以左上端为枢轴展开，保持末端扫过最后一条文字基线。
            draw(
                part(CROSS)
                    .about(5.5, 5.5)
                    .stretch(1.38 * (1. - a), 1.38 * (1. - a))
                    .shift(-2.5, -2.5)
                    .fade(1. - a),
            );
        }
        Glyph::Copy => {
            draw(part(BACK));
            draw(glow(FRONT_BG).shift(v, v));
            draw(part(FRONT).shift(v, v));
        }
        Glyph::Delete => {
            draw(part(BIN));
            draw(part(LID).about(19., 6.).turn(18. * v));
        }
        Glyph::Night => {
            draw(part(MOON).turn(-6. * v).shift(-v, 0.45 * v));
            for layer in [part(STAR_BG).wash(accent, a), part(STAR)] {
                draw(
                    layer
                        .about(17., 6.5)
                        .turn(90. * v)
                        .stretch(0.76 + 0.24 * v, 0.76 + 0.24 * v),
                );
            }
        }
        Glyph::Theme => {
            let angle = 36. * h + 180. * spin;
            // 半盘翻面后用互补蒙版交接，避免回到静态造型时闪一下。
            draw(part(SUN_BG).wash(accent, 0.75 * (1. - k)).turn(angle));
            draw(part(SUN_BG).wash(accent, 0.75 * k).turn(angle + 180.));
            draw(part(SUN).turn(angle));
        }
        Glyph::Rotate => {
            let angle = 30. * h + 360. * spin;
            draw(part(TURN).turn(angle));
            draw(part(TIP).turn(angle));
        }
        Glyph::Refresh => {
            for extra in [0., 180.] {
                draw(part(ARC).turn(extra + 30. * h + 360. * spin));
            }
        }
        Glyph::Width => {
            draw(part(BOUNDS));
            draw(ruler(0.));
            draw(ruler(180.));
            draw(part(DASH).stretch(0.25, 1.));
        }
        Glyph::Fit => {
            draw(part(FIT));
            draw(ruler(90.).shift(0., 0.85 - v));
            draw(ruler(270.).shift(0., v - 0.85));
        }
        Glyph::Actual => {
            draw(part(ONE).stretch(1. - 0.1 * v, 1. + 0.12 * v));
            draw(part(DOTS).stretch(1., 1. + 0.26 * v));
        }
        Glyph::Prev => {
            direction(0.).into_iter().for_each(draw);
        }
        Glyph::Next => {
            direction(180.).into_iter().for_each(draw);
        }
        Glyph::Parent => {
            draw(part(PARENT_STEM).shift(0., -h));
            draw(part(PARENT_HEAD).shift(0., -h));
        }
        Glyph::Up => {
            direction(90.).into_iter().for_each(draw);
        }
        Glyph::Collapse => {
            // 底线钉在原位，只有箭头向下轻沉；两片蒙版在整个动效中复用。
            draw(part(FOOT));
            draw(part(FOLD_DOWN).shift(0., 1.8 * h));
        }
        Glyph::Down => {
            direction(270.).into_iter().for_each(draw);
        }
        Glyph::Plus => {
            for base in [0., 90.] {
                draw(part(DASH).turn(base + 10. * h).stretch(1. + 0.09 * h, 1.));
            }
        }
        Glyph::Minus => {
            let extension = if system { 0.04 } else { 0.17 };
            for angle in [0., 180.] {
                draw(part(SHORT).turn(angle).stretch(1. + extension * h, 1.));
            }
        }
        Glyph::Close => {
            for base in [0., 90.] {
                draw(part(CROSS).turn(base + if system { 0. } else { 90. * h }));
            }
        }
        Glyph::Puzzle => {
            draw(glow(CENTER).turn(45.));
            let pulse = (k * std::f32::consts::TAU).sin() * (1. - k);
            draw(
                part(PUZZLE)
                    .turn(8. * v + 26. * pulse)
                    .shift(0., -0.7 * h - 2. * pulse),
            );
        }
        Glyph::More => {
            for x in [-6., 0., 6.] {
                draw(part(MORE_DOT).shift(x * (1. + 0.12 * h), 0.));
            }
        }
        Glyph::Keys => {
            draw(glow(RANGE));
            draw(part(FRAME));
            draw(part(KEYS).shift(0., v - 1.4 * p.press));
        }
        Glyph::Projector => {
            draw(part(PROJECTOR));
            draw(glow(PROJECTOR_CHART).shift(0., -0.6 * v));
        }
        Glyph::Book => {
            draw(part(LEFT));
            for layer in [glow(LEAF), part(RIGHT)] {
                draw(layer.about(12., 18.).turn(-6. * v));
            }
        }
        Glyph::Pdf => {
            draw(part(PAGE));
            draw(part(PDF_MARK).shift(0., 1. - h));
        }
        Glyph::Markdown => {
            draw(part(FRAME));
            draw(part(MD_MARK).shift(0., -h));
        }
        Glyph::Code => {
            draw(part(BRACKETS));
            draw(part(SLASH).turn(-8. * h));
        }
        Glyph::Bili => {
            draw(part(TV));
            draw(part(TV_EYES));
        }
        Glyph::Github => draw(part(CAT)),
        Glyph::Bars => {
            draw(part(FRAME));
            let spring = anim::ease_out_back(a);
            draw(
                part(BARS)
                    .stretch(1., 1. - 0.22 * h + 0.55 * spring)
                    .fade(1. - a),
            );
            draw(
                part(EXPAND)
                    .turn(90. * (1. - spring))
                    .stretch(1., 0.76 + 0.24 * spring + 0.12 * h)
                    .fade(a),
            );
        }
        Glyph::Expand => {
            draw(part(FRAME));
            draw(part(EXPAND).stretch(1., 1. + 0.18 * h));
        }
        Glyph::File => {
            draw(glow(RANGE).stretch(0.8, 0.64).shift(0., 2.));
            draw(part(PAGE));
            draw(part(LINES).shift(0., -v));
        }
        Glyph::Check => {
            draw(part(CHECK).about(9.5, 17.).turn(5. * h));
            draw(
                part(SWEEP)
                    .about(9.5, 17.)
                    .turn(-6. * h)
                    .stretch(1. + 0.09 * h, 1.),
            );
        }
        Glyph::Max => {
            draw(glow(RANGE));
            draw(part(MAX).stretch(1. + 0.05 * h, 1. + 0.05 * h));
        }
        Glyph::Restore => {
            draw(part(OVER).shift(0.6 * h, -0.6 * h));
            draw(glow(FRONT_BG).shift(-4., 0.));
            draw(part(FRONT).shift(-4. - 0.6 * h, 0.6 * h));
        }
    }
}

/// 静态装饰与动态图标共用同一套零件。Svg 的 paint 只读取自身
/// style.text.color，并不继承父 div 的文字色，因此必须显式下发到每层。
#[derive(gpui::IntoElement)]
pub struct StaticIcon(&'static str, f32);
pub fn icon(name: &'static str, n: f32) -> StaticIcon {
    StaticIcon(name, n)
}
impl StaticIcon {
    pub fn text_color(self, color: Rgba) -> Div {
        paint(self.0, self.1, Pose::default(), false, color, color, color)
    }
}
impl gpui::RenderOnce for StaticIcon {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let prefs = window_prefs(w, cx);
        let t = colors(cx, prefs);
        if !matches!(
            self.0,
            "moveobject" | "marquee" | "adjustments" | "swapaxes"
        ) {
            return self.text_color(t.ink).into_any_element();
        }
        // 编辑工具按钮直接嵌入 icon，未经过窗口的 icon_events。按父按钮隔离悬停，
        // 只让图形运动，固定命中范围；显式 text_color 的图层列表装饰仍保持静止。
        let mut frame = anim::Frame::new(Instant::now(), prefs.reduce_motion || cx.reduce_motion());
        let state = w.use_keyed_state(self.0, cx, |_, _| (false, anim::Tween::default()));
        let hover = state.update(cx, |(inside, tween), _| {
            tween.to(f32::from(*inside), 115, &mut frame)
        });
        frame.finish(w);
        let pose = Pose {
            hover,
            ..Pose::default()
        };
        paint(self.0, self.1, pose, false, t.ink, t.accent, t.ink)
            .id(self.0)
            .on_hover(move |inside, _, cx| {
                state.update(cx, |(hovered, _), cx| {
                    *hovered = *inside;
                    cx.notify();
                });
            })
            .into_any_element()
    }
}
pub fn paint(
    name: &str,
    n: f32,
    p: Pose,
    system: bool,
    color: Rgba,
    accent: Rgba,
    ink: Rgba,
) -> Div {
    let mut root = div().relative().flex_none().size(px(n));
    compose(name, p, system, accent, |layer| {
        if layer.alpha <= 0. {
            return;
        }
        let svg = gpui::svg()
            .path(layer.mask)
            .absolute()
            .inset_0()
            .size(px(n))
            .with_transformation(layer.transform(n, p.press))
            .text_color(layer.color.unwrap_or(color));
        root.extend([svg.into_any_element()]);
    });
    let progress = p.active + 0.43 * p.hover * (1. - p.active);
    if name == "ink" && progress > 0. {
        // 只改变墨迹端点，不缩放笔画宽度；与 SVG 共用中心、按压比例与裁剪。
        root = root.child(
            gpui::canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    use gpui::{LineCap, PathBuilder, PathStyle, StrokeOptions};
                    let unit = n * (1. - 0.06 * p.press) / 24.;
                    let style = StrokeOptions {
                        line_width: 1.9 * unit,
                        line_cap: LineCap::Round,
                        ..Default::default()
                    };
                    let mut pen = PathBuilder::stroke(px(style.line_width))
                        .with_style(PathStyle::Stroke(style));
                    let at = |t: f32| {
                        b.center()
                            + point(
                                px((-8. + 17. * t) * unit),
                                px((9.5 - 0.45 * (t * 5.).sin()) * unit),
                            )
                    };
                    pen.move_to(at(0.));
                    for i in 1..=8 {
                        pen.line_to(at(progress * i as f32 / 8.));
                    }
                    if let Ok(path) = pen.build() {
                        w.paint_path(path, ink);
                    }
                },
            )
            .absolute()
            .inset_0()
            .size(px(n)),
        );
    }
    root
}

/// 文档类型只在这里映射一次。未保存的草稿也按实际格式取图标。
pub fn format(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Pdf => "pdf",
        DocumentKind::Image => "picture",
        DocumentKind::Epub => "book",
        DocumentKind::Presentation => "presentation",
        DocumentKind::Markdown => "markdown",
        DocumentKind::Code => "code",
        _ => "file",
    }
}
pub fn path_icon(path: &Path) -> &'static str {
    format(DocumentKind::from_path(path).unwrap_or(DocumentKind::PlainText))
}
impl WorkspaceWindow {
    /// 所有标签投影（含分栏、拖拽、搜索）按同一窗口、同一 TabId 查找样式。
    pub(crate) fn tab_look(&self, id: TabId, cx: &App) -> extensions::TabLook {
        let entry = tab(cx, id);
        let name = match &entry.content {
            TabContent::Home if entry.tree.is_some() => "open",
            TabContent::Home => "home",
            TabContent::Extension(page) => {
                return self.extensions.tab_look(id, &page.key, &app(cx).mods);
            }
            TabContent::Picture(_) => "picture",
            TabContent::Pdf(s) => format(s.meta.kind),
            TabContent::Text(s) => format(s.file.borrow().kind),
        };
        extensions::TabLook::named(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const EDITOR_ICONS: &[&str] = &[
        "swapaxes",
        "alignright",
        "alignmiddle",
        "alignleft",
        "compareedit",
        "editredo",
        "editundo",
        "adjustments",
        "dropper",
        "typetool",
        "shapebox",
        "mosaic",
        "cropframe",
        "marquee",
        "moveobject",
    ];

    #[test]
    fn editor_strokes_are_opaque_at_rest() {
        for &name in EDITOR_ICONS {
            let mut strokes = HashSet::new();
            compose(name, Pose::default(), false, rgb(0), |layer| {
                if layer.mask != EDIT_MOVEOBJECT_BG {
                    assert!(
                        layer.alpha >= 0.99,
                        "{name}: {} 静息透明度 {}",
                        layer.mask,
                        layer.alpha
                    );
                    strokes.insert(layer.mask);
                }
            });
            let expected = match name {
                "moveobject" => 1,
                "adjustments" => 3,
                _ => 2,
            };
            assert!(strokes.len() >= expected, "{name} 缺少静息笔画");
        }
    }

    #[test]
    fn every_part_rasterizes_to_visible_pixels() {
        let renderer = gpui::SvgRenderer::new(Arc::new(Assets));
        for &(key, bytes) in MASKS {
            let tree = renderer.parse_svg(bytes).unwrap();
            let raster = renderer
                .render_parsed(
                    &tree,
                    gpui::SvgSize::ExactSize(size(gpui::DevicePixels(34), gpui::DevicePixels(34))),
                )
                .unwrap();
            assert!(
                raster
                    .as_bytes(0)
                    .unwrap()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[3] != 0),
                "{key} 蒙版为空"
            );
        }
    }
    #[test]
    fn complete_catalog_only_addresses_static_masks() {
        let other_icons = [
            "fullscreen",
            "exit-fullscreen",
            "bare",
            "workspace",
            "pair",
            "star",
            "pin",
            "top",
            "web",
            "home",
            "delete",
            "minimap",
            "selbar",
            "side",
            "open",
            "tree",
            "select",
            "hand",
            "highlight",
            "strike",
            "underline",
            "ink",
            "eraser",
            "note",
            "search",
            "theme",
            "night",
            "settings",
            "focus",
            "prev",
            "next",
            "up",
            "parent",
            "down",
            "collapse",
            "minus",
            "plus",
            "width",
            "fit",
            "actual",
            "seam",
            "rotate",
            "close",
            "max",
            "restore",
            "tear",
            "book",
            "presentation",
            "file",
            "picture",
            "pdf",
            "markdown",
            "code",
            "bilibili",
            "github",
            "bars",
            "expand",
            "keys",
            "check",
            "save",
            "print",
            "puzzle",
            "refresh",
            "filmstrip",
            "layers",
            "sampling",
            "free-rotate",
            "eye-off",
            "turn-left",
            "details",
            "ground",
            "padlock",
            "unlocked",
            "mirror-x",
            "mirror-y",
            "pan-lock",
            "slides",
            "pause",
            "md-italic",
            "md-link",
            "md-bullet",
            "md-ordered",
            "md-task",
            "md-quote",
            "md-fence",
            "md-table",
            "md-footnote",
            "sync-scroll",
            "rows",
            "eye",
            "sort-asc",
            "sort-desc",
            "copy",
            "more",
        ];
        let assets = Assets;
        let names = EDITOR_ICONS.iter().copied().chain(other_icons);
        assert_eq!(NAMES.len(), names.clone().count());
        assert_eq!(
            names.clone().collect::<HashSet<_>>(),
            NAMES.iter().copied().collect()
        );
        let mut seen = HashSet::new();
        for name in names {
            let mut ids = HashSet::new();
            let mut layers = 0;
            for i in 0..=100 {
                let x = i as f32 / 100.;
                let pose = Pose {
                    hover: x,
                    press: x,
                    active: x,
                    kick: x,
                };
                compose(name, pose, false, rgb(0), |layer| {
                    let data = assets.load(layer.mask).unwrap().unwrap();
                    assert!(matches!(data, Cow::Borrowed(_)));
                    assert!(data.starts_with(b"<svg") && data.ends_with(b"</svg>"));
                    if i == 0 {
                        layers += 1;
                        ids.insert((layer.mask, data.as_ptr()));
                    }
                    assert!(ids.contains(&(layer.mask, data.as_ptr())));
                    seen.insert(layer.mask);
                });
            }
            assert!(
                layers >= 2 || name == "github" && layers == 1,
                "缺少分件：{name}"
            );
        }
        assert_eq!(seen.len(), MASKS.len());
    }
}
