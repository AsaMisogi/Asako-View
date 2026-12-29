//! UI 偏好与 GPU 枚举分开演进；显式列出映射，避免依赖序列化或着色器编号。
use super::*;
use asakoview_core::config::PictureSamplingMode as Mode;
use gpui::ImageSamplingMode as GPU;

pub(super) fn choices() -> [(Mode, &'static str); 6] {
    [
        (Mode::Auto, tr("自动（默认）")),
        (Mode::Nearest, tr("邻近（像素锐利）")),
        (Mode::Bilinear, tr("双线性")),
        (Mode::CatmullRom, tr("双三次（Catmull-Rom）")),
        (Mode::Mitchell, tr("双三次（Mitchell）")),
        (Mode::Lanczos3, tr("Lanczos3")),
    ]
}
pub(super) fn gpu(mode: Mode) -> GPU {
    match mode {
        Mode::Auto => GPU::Auto,
        Mode::Nearest => GPU::Nearest,
        Mode::Bilinear => GPU::Bilinear,
        Mode::CatmullRom => GPU::CatmullRom,
        Mode::Mitchell => GPU::Mitchell,
        Mode::Lanczos3 => GPU::Lanczos3,
    }
}
#[test]
fn sampling_modes_match_shader_contract() {
    assert_eq!(choices().map(|(m, _)| gpu(m) as u32), [0, 1, 2, 3, 4, 5]);
    assert_eq!(gpu(PicturePrefs::default().sampling), GPU::Auto);
}
