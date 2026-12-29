"""Windows: python readback.py <Cargo 生成的 out 目录>。直接验证随 EXE 打包的 VS、PS。"""
import ctypes as c
import math
from pathlib import Path
import struct
import sys

P, I, U, F, Z = c.c_void_p, c.c_int, c.c_uint, c.c_float, c.c_size_t
ref = c.byref


def check(status):
    if status < 0:
        raise RuntimeError(hex(status & 0xffffffff))


def method(obj, slot, result, *args):
    address = c.cast(obj, c.POINTER(c.POINTER(P)))[0][slot]
    return c.WINFUNCTYPE(result, P, *args)(address)


def create(slot, types, *values):
    obj = P()
    check(method(dev, slot, I, *types, P)(dev, *values, ref(obj)))
    return obj


def run(slot, types, *values):
    method(ctx, slot, None, *types)(ctx, *values)


def buffer(data, stride=0):
    # 常量缓冲，或 GPUI PolychromeSprite 的 StructuredBuffer。
    desc = (U * 6)(len(data), 0, 8 if stride else 4, 0, 64 if stride else 0, stride)
    return create(3, [P, P], desc, (P * 3)(c.cast(data, P), None, None))


def texture(w, h, usage, bind, cpu, data=None):
    desc = (U * 11)(w, h, 1, 1, 87, 1, 0, usage, bind, cpu, 0)
    init = (P * 3)(c.cast(data, P), w * 4, None) if data else None
    return create(5, [P, P], desc, init)


# 0..43: order、sampling、AtlasTile、grayscale；44..95: opacity 到 corner_radii；
# 96..119: 行优先的 2×2 线性部分与物理像素平移。与 Rust 的 offset_of! 成对维护。
SPRITE = struct.Struct('<11I19f')
assert SPRITE.size == 120
IDENTITY = (1, 0, 0, 1, 0, 0)
AUTO, NEAREST, BILINEAR, CATMULL_ROM, MITCHELL, LANCZOS3 = range(6)


def draw(width, pixels, bg=222, *, image=True, height=1, dst_h=None, y_read=0, pad=0,
         opacity=1., gray=0, radius=0, sampling=AUTO, matrix=IDENTITY,
         bounds=None, mask=None, instances=None):
    """y_read=None 时按行返回全部像素，bg=None 时返回透明底上的预乘 RGBA。"""
    # 四周加洋红邻居；pad 是图片自身的外沿，只以 content_mask 裁掉。
    w, h = len(pixels) // height, height
    magenta = (255, 0, 255, 255)
    atlas = [magenta] * (w + 2)
    for y in range(h):
        atlas.extend([magenta, *pixels[y * w:(y + 1) * w], magenta])
    atlas.extend([magenta] * (w + 2))
    data = bytes(v for r, g, b, a in atlas for v in (b, g, r, a))
    src = texture(w + 2, h + 2, 0, 8, 0, data)
    dst_h = dst_h or height
    mask = mask or (pad, 0, width - pad * 2, dst_h)
    bounds = bounds or (0, 0, width, dst_h)
    instances = instances or [(sampling, bounds, matrix)]
    records = [SPRITE.pack(0, mode, 0, 1, 0, 0, 1, 1, w, h, gray, opacity,
                           *rect, *mask, *([radius] * 4), *transform)
               for mode, rect, transform in instances]
    sprites = buffer(b''.join(records), SPRITE.size)
    views = (P * 2)(create(7, [P, P], src, None), create(7, [P, P], sprites, None))
    globals_ = buffer(struct.pack('<12f', 0, 0, 0, 0, width, dst_h, *([0.] * 6)))
    batch = buffer(struct.pack('<4I', 0, image, 0, 0))
    run(7, [U, U, P], 0, 2, (P * 2)(globals_, batch))  # VS b0/b1
    run(16, [U, U, P], 0, 1, ref(globals_))  # PS b0
    for slot in (25, 8):  # VS/PS t0/t1
        run(slot, [U, U, P], 0, 2, views)
    dst = texture(width, dst_h, 0, 32, 0)
    cpu = texture(width, dst_h, 3, 0, 0x20000)
    rtv = create(9, [P, P], dst, None)
    run(33, [U, P, P], 1, ref(rtv), None)
    run(44, [U, P], 1, (F * 6)(0, 0, width, dst_h, 0, 1))
    background = (F * 4)() if bg is None else (F * 4)(bg / 255, bg / 255, bg / 255, 1)
    run(50, [P, P], rtv, background)
    run(21, [U, U, U, U], 4, len(records), 0, 0)  # DrawInstanced：一次提交多个采样模式
    run(47, [P, P], cpu, dst)
    # D3D11_MAPPED_SUBRESOURCE 为指针 + 两个 UINT，并非两个指针。
    mapped = c.create_string_buffer(struct.calcsize("PII"))
    check(method(ctx, 14, I, P, U, U, U, P)(ctx, cpu, 0, 1, 0, mapped))
    address, pitch, _ = struct.unpack("PII", mapped)
    rows = range(dst_h) if y_read is None else [y_read]
    raw = b''.join(c.string_at(address + pitch * y, width * 4) for y in rows)
    run(15, [P, U], cpu, 0)
    # 多次回读时及时释放本函数持有的引用；上下文绑定的资源由 D3D 自己保活。
    for obj in (rtv, cpu, dst, globals_, batch, *views, sprites, src):
        method(obj, 2, U)(obj)
    if bg is None:
        return [(r, g, b, a) for b, g, r, a in struct.iter_unpack('4B', raw)]
    return [tuple(raw[i:i + 3][::-1]) for i in range(0, len(raw), 4)]


out = Path(sys.argv[1])
assert (out / 'shaders.hlsl').read_bytes() == (Path(__file__).parent / 'src/shaders.hlsl').read_bytes()
dev, ctx, level = P(), P(), U()
check(c.WinDLL('d3d11').D3D11CreateDevice(None, 5, None, 32, None, 0, 7, ref(dev), ref(level), ref(ctx)))
print('D3D11 WARP', hex(level.value), out)
for kind, slot, bind in [('vs', 12, 11), ('ps', 15, 9)]:
    code = (out / f'polychrome_sprite_{kind}.cso').read_bytes()
    shader = create(slot, [P, Z, P], code, len(code), None)
    run(bind, [P, P, U], shader, None, 0)
desc = struct.pack('4IfII6f', 0x15, 3, 3, 3, 0., 1, 1, 0., 0., 0., 0., 0., 100.)
samp = create(23, [P], desc)
blend = create(20, [P], (U * 66)(0, 0, 1, 5, 6, 1, 2, 6, 1, 15))
# 与实际渲染器相同，镜像变换后顶点绕序反转时也不能做背面剔除。
rasterizer = create(22, [P], (U * 10)(3, 1, 0, 0, 0, 0, 1, 0, 1, 0))
run(43, [P], rasterizer)
run(24, [U], 5)
run(10, [U, U, P], 0, 1, ref(samp))
run(35, [P, P, U], blend, None, 0xffffffff)

white, clear = (255,) * 4, (0,) * 4
for hidden in (clear, (0, 255, 0, 0)):
    for bg, expected in [(222, 239), (242, 249), (38, 146), (53, 154)]:
        middle = draw(3, [white, hidden], bg)[1]
        print('hidden', hidden, 'on', bg, middle)
        assert middle == (expected,) * 3
    # 对角两个白点，中心必须来自四个邻点各 1/4 的覆盖。
    center = draw(3, [white, hidden, hidden, white], height=2, dst_h=3, y_read=1)[1]
    assert center == (239,) * 3
for y in (0, 3):
    assert draw(4, [white] * 4, height=2, dst_h=4, y_read=y) == [(255,) * 3] * 4
assert draw(2, [white, clear]) == [(255,) * 3, (222,) * 3]
assert draw(4, [white, white]) == [(255,) * 3] * 4
assert draw(4, [clear, clear]) == [(222,) * 3] * 4
assert draw(3, [white, clear], image=False)[1] == (175,) * 3
assert draw(3, [white, white], opacity=.5)[1] == (239,) * 3
mixed = draw(3, [(255, 0, 0, 128), (0, 0, 255, 64)])[1]
opaque = draw(3, [(255, 0, 0, 255), (0, 0, 255, 255)])[1]
print('translucent', mixed, 'opaque', opaque)
assert mixed == (202, 138, 170)
assert opaque[1] == 0 and set(opaque[::2]) <= {127, 128}
gray = draw(3, [(255, 0, 0, 255)] * 2, gray=1)[1]
assert len(set(gray)) == 1 and 0 < gray[0] < 255
assert draw(8, [white] * 64, height=8, radius=4)[0] == (222,) * 3
# 2x DPI：首尾可见像素应混入保护边 1/4，且与平铺后的邻格互补。
row = [(g, g, g, 255) for x in range(258) for g in [222 if ((x + 15) // 16) % 2 else 242]]
ground = draw(516, row * 258, bg=0, height=258, pad=2)
print('checker', ground[:4], ground[-4:])
assert ground[2:4] == [(227,) * 3, (222,) * 3] and ground[-4:-2] == [(242,) * 3, (237,) * 3]
# 4:1 时旧的中心双线性会把两侧笔画完全跳过；四格应保留每条线 1/4 的覆盖率。
black = (0, 0, 0, 255)
for line in range(4):
    for axis in (0, 1):
        pixels = [black if (x, y)[axis] == line else white for y in range(4) for x in range(4)]
        assert draw(1, pixels, height=4, dst_h=1) == [(191,) * 3]
# 透明格隐藏绿色，只有左上角四分之一白色应参与合成；单行图的上下边界也不能越界。
hidden = (0, 255, 0, 0)
tile = [white if x < 2 and y < 2 else hidden for y in range(4) for x in range(4)]
assert draw(1, tile, bg=0, height=4, dst_h=1) == [(64,) * 3]
assert draw(1, [white, hidden, hidden, hidden], bg=0) == [(64,) * 3]
assert draw(3, [black, white, white, black])[1] == (255,) * 3
print('PASS: 1:1, atlas, alpha, glyphs, opacity, corners, checker guard, minification')

# 同一批次两个实例共用带洋红外沿的纹理。第二个实例需跨过 120 字节并
# 读到自己的平移和采样字，不能偷用第一个图元的设置。
red, green, blue = (255, 0, 0, 255), (0, 255, 0, 255), (0, 0, 255, 255)
pair = [red, blue]
batch = draw(8, pair, instances=[
    (NEAREST, (0, 0, 4, 1), IDENTITY),
    (BILINEAR, (0, 0, 4, 1), (1, 0, 0, 1, 4, 0)),
])
assert batch[:4] == [red[:3], red[:3], blue[:3], blue[:3]]
assert batch[4:] == draw(4, pair, sampling=BILINEAR)
assert batch[1] != batch[5]

palette = [red, green, blue, white, black, green, blue, red, white]
for n in (6, 9, 8):
    rgb = draw(n, palette, height=3, dst_h=n, y_read=None, sampling=NEAREST)
    expected = [palette[math.floor((y + .5) * 3 / n) * 3 + math.floor((x + .5) * 3 / n)][:3]
                for y in range(n) for x in range(n)]
    assert rgb == expected, (n, rgb)
assert draw(4, pair, sampling=NEAREST, matrix=(-1, 0, 0, 1, 4, 0)) == batch[:4][::-1]
print('PASS: mixed instances, nearest 2x / 3x / 8:3, horizontal flip')


def kernel(mode, d):
    """独立参考公式，不套用 GPU 展开的系数；d 为到像素中心的绝对距离。"""
    if mode == BILINEAR:
        return max(1 - d, 0)
    if mode == LANCZOS3:
        if d == 0:
            return 1
        p = math.pi * d
        return 3 * math.sin(p) * math.sin(p / 3) / (p * p) if d < 3 else 0
    b, c = (0, .5) if mode == CATMULL_ROM else (1/3, 1/3)
    if d < 1:
        return ((12 - 9*b - 6*c)*d**3 + (-18 + 12*b + 6*c)*d**2 + 6 - 2*b) / 6
    if d < 2:
        return ((-b - 6*c)*d**3 + (6*b + 30*c)*d**2
                - (12*b + 48*c)*d + 8*b + 24*c) / 6
    return 0


def taps(mode, i, src, dst):
    # 六个候选邻点覆盖最宽的 Lanczos3 核，边缘复制当前块的最外像素。
    pos = (i + .5) * src / dst - .5
    points = [(max(0, min(j, src - 1)), kernel(mode, abs(pos - j)))
              for j in range(math.floor(pos) - 2, math.floor(pos) + 4)]
    total = sum(w for _, w in points)
    return [(j, w / total) for j, w in points]


def reference(mode, pixels, w, h, width, height):
    """对照 WARP 透明底回读：先积累预乘色，再还原、限幅，最后模拟直通混合。"""
    for y in range(height):
        for x in range(width):
            accum = [0.] * 4
            for j, wy in taps(mode, y, h, height):
                for i, wx in taps(mode, x, w, width):
                    rgba = pixels[j*w + i]
                    coverage = wx * wy * rgba[3] / 255
                    for channel in range(3):
                        accum[channel] += coverage * rgba[channel]
                    accum[3] += coverage
            a = accum[3]
            if a <= 1e-6:
                yield clear
            else:
                alpha = min(a, 1.)
                yield tuple(round(alpha * max(0, min(255, v / a))) for v in accum[:3]) + (round(255*alpha),)


# 未选中的模式不能全部退化成双线性：逐像素对照独立核，允许 UNORM 混合舍入。
pattern = [hidden, white, red, (32, 128, 224, 64), hidden, green, blue,
           (255, 255, 255, 128), hidden, black, white, red, hidden, green, blue,
           red, hidden, white, hidden, red, green, hidden, blue, white, hidden]
results = []
for mode in (BILINEAR, CATMULL_ROM, MITCHELL, LANCZOS3):
    def render(pixels):
        return draw(17, pixels, bg=None, height=5, dst_h=13, y_read=None, sampling=mode)

    actual = render(pattern)
    assert actual == render([clear if p == hidden else p for p in pattern])
    assert render([hidden] * 25) == [clear] * (17 * 13)
    assert render([white] * 25) == [white] * (17 * 13)
    edge = render([white if p == white else hidden for p in pattern])
    assert all(r == g == b == a for r, g, b, a in edge)
    errors = [abs(a - e) for pixel, ref_pixel in zip(actual, reference(mode, pattern, 5, 5, 17, 13))
              for a, e in zip(pixel, ref_pixel)]
    print('kernel', mode, 'max RGBA error (8-bit)', max(errors))
    assert max(errors) <= 2
    assert actual not in results
    results.append(actual)

for mode in range(6):
    assert draw(3, [white, clear], image=False, sampling=mode)[1] == (175,) * 3
    assert draw(3, [white, white], opacity=.5, sampling=mode)[1] == (239,) * 3
    assert draw(3, [red, red], gray=1, sampling=mode)[1] == gray
    # 原图完全在屏幕外，变换后圆角应与未平移时一致，且不能把整张图裁掉。
    base = draw(12, [white], dst_h=12, radius=5, y_read=None, sampling=mode)
    moved = draw(12, [white], dst_h=12, radius=5, y_read=None, sampling=mode,
                 bounds=(-20, 0, 12, 12), matrix=(0, -1, 1, 0, 12, 20))
    assert moved == base and base[0] == (222,) * 3 and base[78] == white[:3]
print('PASS: hidden RGB, adjacent tiles, independent kernels, glyphs, opacity, grayscale, rotated corners')


def check_rotation(degrees):
    # 选择非整数转轴避免像素中心正好落在边上。逆变换独立预测每个像素，
    # 既检查四个角也检查原矩形之外的区域，防止只看中心而遗漏误裁。
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    cx, cy = 21.125, 20.375
    matrix = (c, -s, s, c, cx - 20*c + 20*s, cy - 20*s - 20*c)
    params = dict(dst_h=44, y_read=None, bounds=(8, 12, 24, 16), matrix=matrix)
    corners = [red, green, blue, white]
    for mask in (None, (14, 10, 13, 17)):
        actual = draw(44, corners, bg=0, height=2, mask=mask, sampling=NEAREST, **params)
        expected = []
        for y in range(44):
            for x in range(44):
                dx, dy = x + .5 - cx, y + .5 - cy
                u, v = c*dx + s*dy, -s*dx + c*dy
                visible = not mask or (14 <= x < 27 and 10 <= y < 27)
                if visible and abs(u) < 12 and abs(v) < 8:
                    expected.append(corners[2 * (v >= 0) + (u >= 0)][:3])
                else:
                    expected.append(black[:3])
        assert actual == expected, (degrees, mask, sum(a != e for a, e in zip(actual, expected)))

    # 局部尺寸恰为 1:1，但非单位矩阵下 Auto 不能走单次 Load。
    grid = [pair[(x + y) % 2] for y in range(16) for x in range(24)]
    auto = draw(44, grid, height=16, sampling=AUTO, **params)
    assert auto == draw(44, grid, height=16, sampling=BILINEAR, **params)
    assert any(0 < r < 255 and g == 0 and 0 < b < 255 for r, g, b in auto)
    print('PASS: rotation', degrees, 'degrees, unclipped + screen mask + 1:1 Auto')


for angle in (15, 45, 90):
    check_rotation(angle)
