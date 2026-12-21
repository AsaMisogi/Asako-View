"""生成 AsakoView 多分辨率高清应用图标（assets/icon.png 与 assets/icon.ico）。

以 1024x1024 超采样绘制，再通过 Lanczos 降采样输出 16~256px 全套 Windows ICO 帧，
确保在桌面大图标、任务栏和 16x16 右下角系统托盘均保持边缘锐利。
"""

from pathlib import Path
from PIL import Image, ImageDraw


def lerp(a: int, b: int, t: float) -> int:
    return int(round(a + (b - a) * t))


def make_gradient(size: int, c0: tuple[int, int, int], c1: tuple[int, int, int], c2: tuple[int, int, int]) -> Image.Image:
    grad = Image.new("RGBA", (size, size))
    px = grad.load()
    denom = float(max(1, 2 * (size - 1)))
    for y in range(size):
        for x in range(size):
            t = (x + y) / denom
            if t <= 0.52:
                k = t / 0.52
                r, g, b = lerp(c0[0], c1[0], k), lerp(c0[1], c1[1], k), lerp(c0[2], c1[2], k)
            else:
                k = (t - 0.52) / 0.48
                r, g, b = lerp(c1[0], c2[0], k), lerp(c1[1], c2[1], k), lerp(c1[2], c2[2], k)
            px[x, y] = (r, g, b, 255)
    return grad


def render_master(size: int = 1024) -> Image.Image:
    s = size / 256.0
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # 1. 深黛青渐变圆角底板（Squircle 观感）
    bg_grad = make_gradient(size, (0x1C, 0x46, 0x5A), (0x2B, 0x62, 0x7A), (0x3C, 0x7F, 0x9C))
    mask = Image.new("L", (size, size), 0)
    md = ImageDraw.Draw(mask)
    md.rounded_rectangle([12 * s, 12 * s, 244 * s, 244 * s], radius=54 * s, fill=255)
    canvas.paste(bg_grad, (0, 0), mask)

    # 内圈微光描边
    rim = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    rd = ImageDraw.Draw(rim)
    rd.rounded_rectangle(
        [14 * s, 14 * s, 242 * s, 242 * s],
        radius=52 * s,
        outline=(255, 255, 255, 48),
        width=max(2, int(round(2.5 * s))),
    )
    canvas = Image.alpha_composite(canvas, rim)

    # 2. 后景暖白叠页
    overlay = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    od = ImageDraw.Draw(overlay)
    od.rounded_rectangle([52 * s, 64 * s, 180 * s, 212 * s], radius=16 * s, fill=(250, 249, 245, 64))
    canvas = Image.alpha_composite(canvas, overlay)

    # 3. 前景书页主体（先画完整圆角矩形，再裁去右上角斜折）
    page_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    page_mask = Image.new("L", (size, size), 0)
    pm = ImageDraw.Draw(page_mask)
    pm.rounded_rectangle([66 * s, 42 * s, 204 * s, 206 * s], radius=14 * s, fill=255)
    # 裁掉右上角三角形区域（158,42 -> 204,42 -> 204,88）
    pm.polygon([(158 * s, 40 * s), (206 * s, 40 * s), (206 * s, 88 * s)], fill=0)

    page_fill = make_gradient(size, (0xFF, 0xFF, 0xFF), (0xFA, 0xF9, 0xF5), (0xEF, 0xEC, 0xE2))
    page_layer.paste(page_fill, (0, 0), page_mask)

    # 书页轻投影（与折角裁剪完全一致，绝不在右上折角后露出圆角）
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    shadow_mask = Image.new("L", (size, size), 0)
    sm = ImageDraw.Draw(shadow_mask)
    sm.rounded_rectangle([69 * s, 48 * s, 207 * s, 212 * s], radius=14 * s, fill=255)
    sm.polygon([(161 * s, 46 * s), (209 * s, 46 * s), (209 * s, 94 * s)], fill=0)
    shadow.paste((14, 34, 45, 58), (0, 0), shadow_mask)
    canvas = Image.alpha_composite(canvas, shadow)
    canvas = Image.alpha_composite(canvas, page_layer)

    # 4. 折角阴影与折角三角
    detail = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    dd = ImageDraw.Draw(detail)
    dd.polygon(
        [(166 * s, 88 * s), (204 * s, 88 * s), (204 * s, 102 * s), (166 * s, 89 * s)],
        fill=(27, 67, 87, 34),
    )
    dd.polygon(
        [(158 * s, 42 * s), (204 * s, 88 * s), (168 * s, 88 * s), (158 * s, 78 * s)],
        fill=(196, 218, 229, 255),
    )
    # 折角圆润内角补齐
    dd.ellipse([158 * s, 68 * s, 178 * s, 88 * s], fill=(196, 218, 229, 255))

    # 5. 琥珀金书签带（与软件高亮强调色呼应）
    dd.polygon(
        [
            (92 * s, 42 * s),
            (117 * s, 42 * s),
            (117 * s, 94 * s),
            (104.5 * s, 83 * s),
            (92 * s, 94 * s),
        ],
        fill=(232, 166, 56, 255),
    )
    # 书签顶部轻微高光
    dd.rectangle([92 * s, 42 * s, 117 * s, 50 * s], fill=(244, 194, 96, 255))

    # 6. 精致排版文字条
    dd.rounded_rectangle([92 * s, 124 * s, 176 * s, 138 * s], radius=7 * s, fill=(43, 98, 122, 214))
    dd.rounded_rectangle([92 * s, 151 * s, 152 * s, 165 * s], radius=7 * s, fill=(43, 98, 122, 128))
    canvas = Image.alpha_composite(canvas, detail)

    return canvas


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    assets = root / "assets"
    assets.mkdir(parents=True, exist_ok=True)

    master = render_master(1024)

    png_256 = master.resize((256, 256), Image.Resampling.LANCZOS)
    png_256.save(assets / "icon.png", format="PNG", optimize=True)

    sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(assets / "icon.ico", format="ICO", sizes=sizes)
    print(f"Generated {assets / 'icon.png'} and {assets / 'icon.ico'}")


if __name__ == "__main__":
    main()
