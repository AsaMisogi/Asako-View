//! 纸墨只存在于显示端。真实 RGB 作缓存身份，改名称不会重绘，改色不会复用异色瓦片。
use super::*;
use gpui::Rgba;

pub fn packed([r, g, b]: [u8; 3]) -> u32 {
    u32::from_be_bytes([0, r, g, b])
}
pub fn bytes(c: Rgba) -> [u8; 3] {
    [c.r, c.g, c.b].map(|x| (x * 255.).round() as u8)
}
fn quant(c: Rgba) -> Rgba {
    rgb(packed(bytes(c)))
}
pub fn name(p: &PaperPreset) -> String {
    p.id.builtin()
        .map_or_else(|| p.name.clone(), |(key, _)| tr(key).to_owned())
}
pub fn automatic(paper: [u8; 3]) -> [u8; 3] {
    let bg = rgb(packed(paper));
    let end = on_color(bg);
    if contrast(end, bg) < 7. {
        return bytes(end);
    }
    // 色相仅用于选择种子，不改变用户指定的纸色。中性区不用噪声决定冷暖。
    let [_, a, b] = asakoview_image::edit::color::oklab(paper);
    let h = b.atan2(a).to_degrees().rem_euclid(360.);
    let (light, dark) = if a.hypot(b) < 0.018 {
        (0x20221f, 0xe2e4e9)
    } else if (40.0..105.).contains(&h) {
        (0x302419, 0xf0e3c9)
    } else if (105.0..175.).contains(&h) {
        (0x18221b, 0xdfebd9)
    } else {
        (0x192430, 0xdfe7f2)
    };
    bytes(tint_until(
        rgb(if end.r == 0. { light } else { dark }),
        end,
        bg,
        7.,
    ))
}
pub fn ratio(p: &PaperPreset) -> f32 {
    contrast(rgb(packed(p.paper_color)), rgb(packed(raw_ink(p))))
}
pub fn raw_ink(p: &PaperPreset) -> [u8; 3] {
    p.text_color
        .filter(|_| !p.auto_text_color)
        .unwrap_or_else(|| automatic(p.paper_color))
}
pub fn can_save(p: &PaperPreset) -> bool {
    p.auto_text_color || (p.text_color.is_some() && ratio(p) >= 1.5)
}
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Hash)]
pub enum PaperKey {
    #[default]
    Original,
    Map {
        paper: [u8; 3],
        ink: [u8; 3],
    },
}
impl PaperKey {
    pub fn preset(p: &PaperPreset) -> Self {
        // 手动柔和配色按原值显示，仅对外来近乎不可读的设置做显示回退。
        Self::Map {
            paper: p.paper_color,
            ink: if can_save(p) {
                raw_ink(p)
            } else {
                automatic(p.paper_color)
            },
        }
    }
    pub fn resolve(c: &AppConfig, v: &WindowPrefs) -> Self {
        if let PaperChoice::Preset(id) = v.paper_preset
            && let Some(p) = c.paper(id)
        {
            Self::preset(&p)
        } else {
            Self::Original
        }
    }
    pub fn page(s: &DocumentSession, v: &WindowPrefs, cx: &App) -> Self {
        if !s.capabilities().paper_colors || app(cx).notes.edits.contains_key(&s.meta.id) {
            Self::Original
        } else {
            Self::resolve(&app(cx).config, v)
        }
    }
    pub fn background(self, otherwise: Rgba) -> Rgba {
        match self {
            Self::Original => otherwise,
            Self::Map { paper, .. } => rgb(packed(paper)),
        }
    }
    // 位图叠色同时影响笔画与底色；不能用流式文本的实色底判据代替。
    pub fn overlay(self, color: u32) -> u32 {
        let Self::Map { paper, ink } = self else {
            return color;
        };
        let (bg, fg, tint) = (rgb(packed(paper)), rgb(packed(ink)), rgba(color));
        let mut alpha = color & 255;
        while alpha > 0 {
            let w = alpha as f32 / 255.;
            if contrast(quant(mix(bg, tint, w)), quant(mix(fg, tint, w))) >= 4.5 {
                break;
            }
            alpha = alpha.saturating_sub(8);
        }
        (color & !255) | alpha
    }
    pub fn bgra(self, pixels: &mut [u8]) {
        self.map::<true>(pixels)
    }
    pub fn rgba(self, pixels: &mut [u8]) {
        self.map::<false>(pixels)
    }
    fn map<const BGRA: bool>(self, pixels: &mut [u8]) {
        let Self::Map { paper, ink } = self else {
            return;
        };
        // 每个后台线程只留上一个 768 字节的表；瓦片与整页不依赖各自的局部统计。
        thread_local! {static LUT:std::cell::RefCell<(PaperKey,[[u8;3];256])>=const{std::cell::RefCell::new((PaperKey::Original,[[0;3];256]))};}
        LUT.with_borrow_mut(|(key, table)| {
            if *key != self {
                *key = self;
                for (y, v) in table.iter_mut().enumerate() {
                    let w = y.saturating_sub(8).min(239) as u32;
                    *v = std::array::from_fn(|i| {
                        ((ink[i] as u32 * (239 - w) + paper[i] as u32 * w + 119) / 239) as u8
                    });
                }
            }
            for p in pixels.as_chunks_mut::<4>().0 {
                if p[3] == 0 {
                    continue;
                }
                let [r, g, b] = if BGRA {
                    [p[2], p[1], p[0]]
                } else {
                    [p[0], p[1], p[2]]
                };
                let d = (r.max(g).max(b) - r.min(g).min(b)) as u32;
                if d >= 60 {
                    continue;
                }
                // Y′ 保留字形覆盖率；色差 12..60 以定点 smoothstep 软过渡到原图。
                let y = (54 * r as usize + 183 * g as usize + 19 * b as usize + 128) >> 8;
                let [rr, gg, bb] = table[y];
                let mapped = if BGRA { [bb, gg, rr] } else { [rr, gg, bb] };
                if d <= 12 {
                    p[..3].copy_from_slice(&mapped);
                    continue;
                }
                let x = d - 12;
                let w = (x * x * (144 - 2 * x) + 216) / 432;
                for (c, m) in p.iter_mut().zip(mapped) {
                    *c = ((m as u32 * (256 - w) + *c as u32 * w + 128) >> 8) as u8;
                }
            }
        });
    }
}
#[derive(Clone, Copy)]
pub struct ReadingPalette {
    pub key: PaperKey,
    pub stripe: Rgba,
    pub code: Rgba,
    pub selection: Rgba,
    pub hit: Rgba,
    pub current: Rgba,
}
pub fn reading_theme(cx: &Context<WorkspaceWindow>) -> Theme {
    palette(theme(cx), PaperKey::resolve(&app(cx).config, prefs(cx)))
}
pub fn palette(mut t: Theme, key: PaperKey) -> Theme {
    let PaperKey::Map { paper, ink } = key else {
        return t;
    };
    let (bg, fg) = (rgb(packed(paper)), rgb(packed(ink)));
    let end = on_color(bg);
    let muted = tint_until(
        quant(mix(bg, fg, 0.65)),
        if contrast(bg, fg) >= 5.3 { fg } else { end },
        bg,
        5.3,
    );
    // 逐层退让装饰底色；低反差手动正文仍由用户决定，不再继续稀释。
    let back = |tone, amount: f32| {
        (1..=16)
            .rev()
            .map(|i| quant(mix(bg, tone, amount * i as f32 / 16.)))
            .find(|&b| contrast(fg, b) >= 4.52 && contrast(muted, b) >= 4.52)
            .unwrap_or(bg)
    };
    let extra = ReadingPalette {
        key,
        stripe: back(fg, 0.035),
        code: back(fg, 0.065),
        selection: back(t.accent, 0.20),
        hit: back(rgb(0xf5c84c), 0.26),
        current: back(rgb(0xf58740), 0.34),
    };
    let safe = |c: Rgba| {
        (0..=16)
            .map(|i| quant(mix(c, end, i as f32 / 16.)))
            .find(|&x| {
                [
                    bg,
                    extra.stripe,
                    extra.code,
                    extra.selection,
                    extra.hit,
                    extra.current,
                ]
                .into_iter()
                .all(|b| contrast(x, b) >= 4.5)
            })
            .unwrap_or(fg)
    };
    t.is_dark = end.r > 0.5;
    t.canvas = bg;
    t.surface = bg;
    t.elevated = extra.stripe;
    t.chrome = extra.code;
    t.soft = extra.selection;
    t.line = quant(mix(bg, fg, 0.18));
    t.ink = fg;
    t.muted = muted;
    t.accent = safe(t.accent);
    use asakoview_text::TokenKind::*;
    for (i, k) in [Keyword, String, Comment, Key, Number, Type, Operator, Plain]
        .into_iter()
        .enumerate()
    {
        let c = if i == 7 {
            fg
        } else {
            safe(syntax_theme::pigment(t, k))
        };
        t.syntax[i] = packed(bytes(c)) + 1;
    }
    t.reading = Some(extra);
    t
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paper_colors() {
        let c = AppConfig::default();
        for (p, (bg, fg, cr)) in c.papers().zip([
            (0xffffff, 0x20221f, 16.03),
            (0x1a1d24, 0xe2e4e9, 13.26),
            (0xf4ecd8, 0x302419, 12.81),
            (0xd2e3c7, 0x18221b, 12.12),
        ]) {
            assert_eq!(
                (packed(p.paper_color), packed(automatic(p.paper_color))),
                (bg, fg)
            );
            assert!((ratio(&p) - cr).abs() < 0.01);
        }
        let mut p = c.paper(PaperId::White).unwrap();
        p.auto_text_color = false;
        for (gray, ok) in [
            (255, false),
            (230, false),
            (200, true),
            (128, true),
            (121, true),
            (0, true),
        ] {
            p.text_color = Some([gray; 3]);
            assert_eq!(can_save(&p), ok);
            if gray == 128 {
                assert!((3.8..4.5).contains(&ratio(&p)));
            }
        }
    }
    #[test]
    fn automatic_4096() {
        let ui = Theme::from_palette([0xffffff; 9], false);
        for n in 0..4096 {
            let paper = [n >> 8, (n >> 4) & 15, n & 15].map(|v| v as u8 * 17);
            let t = palette(
                ui,
                PaperKey::Map {
                    paper,
                    ink: automatic(paper),
                },
            );
            assert_eq!(bytes(t.surface), paper);
            assert!(contrast(t.ink, t.surface) >= contrast(t.surface, on_color(t.surface)).min(7.));
            let p = t.reading.unwrap();
            for bg in [t.surface, p.stripe, p.code, p.hit, p.current, p.selection] {
                for ink in [t.ink, t.muted, t.accent]
                    .into_iter()
                    .chain(t.syntax.map(|v| rgb(v - 1)))
                {
                    assert!(contrast(bg, ink) >= 4.5, "{paper:?}");
                }
            }
        }
    }
    #[test]
    fn paper_tiles_are_exact_and_protect_chroma() {
        let k = PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap());
        let src: Vec<u8> = (0..=255)
            .flat_map(|v| [v, v, v, 192, 255, v, 0, 255, v, 0, 0, 0])
            .collect();
        let mut full = src.clone();
        k.rgba(&mut full);
        assert_eq!(&full[..12], &[24, 34, 27, 192, 255, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!(&full[255 * 12..255 * 12 + 4], &[210, 227, 199, 192]);
        let mut tiles = src.clone();
        PaperKey::Original.rgba(&mut tiles);
        assert_eq!(src, tiles);
        for part in tiles.chunks_mut(112) {
            k.rgba(part);
        }
        assert_eq!(tiles, full);
        let swap = |v: &mut Vec<u8>| {
            for p in v.chunks_mut(4) {
                p.swap(0, 2);
            }
        };
        let mut bgra = src;
        swap(&mut bgra);
        k.bgra(&mut bgra);
        swap(&mut bgra);
        assert_eq!(bgra, full);
    }
}

pub fn dot(p: &PaperPreset, t: Theme) -> Div {
    let k = PaperKey::preset(p);
    row()
        .flex_none()
        .size(px(16.))
        .rounded_full()
        .border_1()
        .border_color(t.muted)
        .bg(k.background(t.surface))
        .justify_center()
        .child(
            div()
                .size(px(6.))
                .rounded_full()
                .bg(rgb(packed(raw_ink(p)))),
        )
}

#[test]
fn paper_key_uses_pixels_not_names() {
    let c = AppConfig::default();
    let mut p = c.paper(PaperId::Green).unwrap();
    let old = PaperKey::preset(&p);
    p.id = PaperId::fresh();
    p.name = "新名".into();
    assert_eq!(PaperKey::preset(&p), old);
    p.paper_color[0] += 1;
    assert_ne!(PaperKey::preset(&p), old);
    p.auto_text_color = false;
    p.text_color = Some([0; 3]);
    assert_ne!(PaperKey::preset(&p), old);
    for id in PaperId::BUILTIN {
        let p = c.paper(id).unwrap();
        let key = PaperKey::preset(&p);
        for color in [0xf587407f, 0xf5c84c65, 0x68b2e85e] {
            let overlay = rgba(key.overlay(color));
            let over = |v| quant(mix(rgb(packed(v)), overlay, overlay.a));
            assert!(contrast(over(p.paper_color), over(raw_ink(&p))) >= 4.5);
        }
    }
}
