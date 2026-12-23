//! 看图专用 RGB 色彩转换。默认关闭；只在解码线程构建，所有层级和动画帧共用。
use super::controls::{chip, set_pref};
use super::*;
use moxcms::{
    ColorProfile, DataColorSpace, InPlaceTransformExecutor, Layout, RenderingIntent,
    TransformOptions,
};
use std::io::Read;

const PROFILE_LIMIT: usize = 8 << 20;
type Pipeline = Arc<dyn InPlaceTransformExecutor<u8> + Send + Sync>;
#[derive(Default, Clone)]
pub(super) struct DisplayColor {
    pipeline: Option<Pipeline>,
    pub warning: Option<&'static str>,
}

fn rgb_profile(bytes: &[u8]) -> anyhow::Result<ColorProfile> {
    anyhow::ensure!(bytes.len() <= PROFILE_LIMIT, "ICC > 8 MiB");
    let profile = ColorProfile::new_from_slice(bytes)?;
    anyhow::ensure!(profile.color_space == DataColorSpace::Rgb, "RGB ICC");
    Ok(profile)
}

fn pipeline(icc: Option<&[u8]>, target: &ColorTarget) -> anyhow::Result<Option<Pipeline>> {
    // 无标签 RGB 按 sRGB 解释。目标相同时不用遍历像素，也不引入量化误差。
    if matches!(target, ColorTarget::Original)
        || (icc.is_none() && matches!(target, ColorTarget::Srgb))
    {
        return Ok(None);
    }
    let source = match icc {
        Some(data) => rgb_profile(data)?,
        None => ColorProfile::new_srgb(),
    };
    let dest = match target {
        ColorTarget::Original => return Ok(None),
        ColorTarget::Srgb => ColorProfile::new_srgb(),
        ColorTarget::DisplayP3 => ColorProfile::new_display_p3(),
        ColorTarget::AdobeRgb => ColorProfile::new_adobe_rgb(),
        ColorTarget::Profile(path) => {
            let mut bytes = vec![];
            std::fs::File::open(path)?
                .take(PROFILE_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)?;
            rgb_profile(&bytes)?
        }
    };
    let opts = TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        ..Default::default()
    };
    Ok(Some(source.create_in_place_transform_8bit(
        Layout::Rgba,
        &dest,
        opts,
    )?))
}
impl DisplayColor {
    pub fn new(icc: Option<&[u8]>, target: &ColorTarget) -> Self {
        match pipeline(icc, target) {
            Ok(pipeline) => Self {
                pipeline,
                warning: None,
            },
            Err(_) => Self {
                pipeline: None,
                warning: Some(tr("ICC 不可用，已显示原始颜色")),
            },
        }
    }
    pub fn convert(
        &self,
        pixels: &mut image::RgbaImage,
        active: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        if let Some(pipe) = &self.pipeline {
            // 原位处理 64K 像素一段，避免额外整图副本；快速切走也能在段间取消。
            for block in pixels.as_mut().chunks_mut(256 << 10) {
                if !active() {
                    break;
                }
                pipe.transform(block)?;
            }
        }
        Ok(())
    }
}

impl WorkspaceWindow {
    pub(super) fn color_controls(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let selected = &prefs(cx).pictures.color_target;
        let mut choices = row().gap_1().flex_wrap();
        for (label, mode) in [
            (tr("原始颜色"), ColorTarget::Original),
            ("sRGB", ColorTarget::Srgb),
            ("Display P3", ColorTarget::DisplayP3),
            ("Adobe RGB", ColorTarget::AdobeRgb),
        ] {
            choices = choices.child(chip(label, label, *selected == mode, t).on_click(
                cx.listener(move |_, _, _, cx| set_pref(cx, |p| p.color_target = mode.clone())),
            ));
        }
        let custom = if let ColorTarget::Profile(path) = selected {
            Some(path)
        } else {
            None
        };
        choices = choices.child(
            chip("choose-icc", tr("显示器 ICC…"), custom.is_some(), t).on_click(cx.listener(
                |_, _, _, cx| {
                    let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some(tr("选择 RGB 显示器配置文件").into()),
                    });
                    cx.spawn(async move |this, cx| {
                        let Ok(Ok(Some(paths))) = picker.await else {
                            return;
                        };
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        let target = ColorTarget::Profile(path);
                        let result = cx
                            .background_spawn(
                                async move { pipeline(None, &target).map(|_| target) },
                            )
                            .await;
                        let _ = this.update(cx, |view, cx| match result {
                            Ok(target) => set_pref(cx, |p| p.color_target = target),
                            Err(_) => view
                                .notify(tr("请选择有效的 RGB ICC / ICM 文件（不超过 8 MiB）"), cx),
                        });
                    })
                    .detach();
                },
            )),
        );
        col()
            .gap_1()
            .border_t_1()
            .border_color(t.line)
            .pt_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("颜色管理 · 显示目标")),
            )
            .child(choices)
            .when_some(custom, |d, path| {
                d.child(
                    div()
                        .truncate()
                        .text_color(t.accent)
                        .child(path.display().to_string()),
                )
            })
            .child(div().text_color(t.muted).text_size(ui_size(12.)).child(tr(
                "仅影响看图。开启后按内嵌 RGB ICC 转换，无配置按 sRGB；请选与屏幕匹配的目标。",
            )))
    }
}

#[test]
fn display_color_preserves_alpha_and_rejects_invalid_profiles() {
    let mut pixels = image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 72, 0, 250, 0, 0]).unwrap();
    let before = pixels.clone();
    let source = ColorProfile::new_srgb().encode().unwrap();
    let conversion = DisplayColor::new(Some(&source), &ColorTarget::DisplayP3);
    assert!(conversion.warning.is_none());
    conversion.convert(&mut pixels, &|| true).unwrap();
    assert_ne!(pixels, before);
    assert_eq!((pixels[(0, 0)][3], pixels[(1, 0)][3]), (72, 0));
    assert!(pipeline(Some(b"invalid"), &ColorTarget::Srgb).is_err());
    assert!(pipeline(None, &ColorTarget::Original).unwrap().is_none());
}
