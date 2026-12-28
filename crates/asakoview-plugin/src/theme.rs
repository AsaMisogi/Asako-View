//! 单面插件保留作者给出的原色，按语义层级派生另一面；双面插件以作者的定义为准。
use anyhow::{Context as _, Result, ensure};
use toml::Table;

pub struct Theme {
    pub id: String,
    pub name: String,
    /// 兼容使用原单面色板的宿主；双面文件以日间面为原面。
    pub colors: [u32; 9],
    pub light: [u32; 9],
    pub dark: [u32; 9],
    pub original_dark: bool,
}

fn string<'a>(table: &'a Table, key: &str) -> Result<&'a str> {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("缺少主题字段 {key}"))
}
fn palette(table: &Table) -> Result<[u32; 9]> {
    let mut colors = [0; 9];
    for (i, key) in [
        "canvas", "chrome", "surface", "elevated", "line", "ink", "muted", "accent", "soft",
    ]
    .iter()
    .enumerate()
    {
        let value = string(table, key)?;
        let hex = value.strip_prefix('#').unwrap_or(value);
        ensure!(
            hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "{key} 应为 #RRGGBB"
        );
        colors[i] = u32::from_str_radix(hex, 16)?;
    }
    Ok(colors)
}
fn channels(c: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((c >> shift) & 255u32) as f32)
}
fn brightness([r, g, b]: [f32; 3]) -> f32 {
    r * 0.2126 + g * 0.7152 + b * 0.0722
}
/// 取作者强调色的色相与纸面色温，围绕目标灰阶着色。背景只吃少量色度，
/// 高亮与强调保留较大色差；以同一比例压缩越界的三个通道，避免裁剪导致偏色。
fn companion(src: [u32; 9], dark: bool) -> [u32; 9] {
    let levels = if dark {
        [23., 30., 36., 45., 66., 232., 174., 189., 54.]
    } else {
        [232., 240., 248., 253., 212., 34., 90., 80., 230.]
    };
    let chroma = [0.09, 0.09, 0.07, 0.05, 0.13, 0.055, 0.14, 1., 0.29];
    let tint = |color| {
        let c = channels(color);
        let y = brightness(c);
        c.map(|v| v - y)
    };
    let accent = tint(src[7]);
    let paper = tint(src[2]);
    let peak = accent.map(f32::abs).into_iter().fold(0., f32::max);
    std::array::from_fn(|i| {
        let y = levels[i];
        let delta: [f32; 3] = std::array::from_fn(|k| {
            accent[k] * (64. / peak.max(32.)) * chroma[i] + if i < 5 { paper[k] * 0.33 } else { 0. }
        });
        let scale = delta.iter().fold(1f32, |s, &d| {
            if d > 0. {
                s.min((255. - y) / d)
            } else if d < 0. {
                s.min(-y / d)
            } else {
                s
            }
        });
        delta
            .into_iter()
            .fold(0, |rgb, d| (rgb << 8) | (y + d * scale).round() as u32)
    })
}
impl Theme {
    pub(super) fn parse(source: &str) -> Result<Self> {
        let t = source.parse::<Table>()?;
        let (light, dark, original_dark) = if t.contains_key("light") || t.contains_key("dark") {
            let face = |key: &str| {
                palette(
                    t.get(key)
                        .and_then(toml::Value::as_table)
                        .with_context(|| format!("缺少主题色板 [{key}]"))?,
                )
            };
            (face("light")?, face("dark")?, false)
        } else {
            let colors = palette(&t)?;
            if brightness(channels(colors[2])) < 128. {
                (companion(colors, false), colors, true)
            } else {
                (colors, companion(colors, true), false)
            }
        };
        Ok(Self {
            id: string(&t, "id")?.into(),
            name: string(&t, "name")?.into(),
            colors: if original_dark { dark } else { light },
            light,
            dark,
            original_dark,
        })
    }
}

#[test]
fn legacy_and_paired_themes() -> Result<()> {
    let example = include_str!("../../../plugins/matcha-paper-theme/theme.toml");
    let original = Theme::parse(example)?;
    assert_eq!(original.light[2], 0xf7f9ef);
    assert!(original.dark[2] < 0x404040 && !original.original_dark);
    let night = example.replace("f7f9ef", "152020");
    let native = Theme::parse(&night)?;
    assert!(native.original_dark && native.light[2] > 0xd0d0d0);
    let (header, day) = example.split_once("canvas").unwrap();
    let (_, night) = night.split_once("canvas").unwrap();
    let pair = format!("{header}[light]\ncanvas{day}\n[dark]\ncanvas{night}");
    let t = Theme::parse(&pair)?;
    assert_eq!((t.light, t.dark), (original.colors, native.colors));
    assert!(Theme::parse(&pair.replace("[dark]", "[invalid]")).is_err());
    assert!(Theme::parse(&pair.replace("152020", "123")).is_err());
    Ok(())
}
