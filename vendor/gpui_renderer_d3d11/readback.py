"""Windows: python readback.py <Cargo 生成的 out 目录>。直接验证随 EXE 打包的 VS、PS。"""
import ctypes as c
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


def draw(width, pixels, bg=222, *, image=True, height=1, dst_h=None, y_read=0, pad=0, opacity=1., gray=0, radius=0):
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
    sprite = struct.pack('<11I13f', 0, 0, 0, 1, 0, 0, 1, 1, w, h, gray, opacity,
                         0, 0, width, dst_h, pad, 0, width - pad * 2, dst_h, *([radius] * 4))
    sprites = buffer(sprite, len(sprite))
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
    run(50, [P, P], rtv, (F * 4)(bg / 255, bg / 255, bg / 255, 1))
    run(13, [U, U], 4, 0)
    run(47, [P, P], cpu, dst)
    # D3D11_MAPPED_SUBRESOURCE 为指针 + 两个 UINT，并非两个指针。
    mapped = c.create_string_buffer(struct.calcsize("PII"))
    check(method(ctx, 14, I, P, U, U, U, P)(ctx, cpu, 0, 1, 0, mapped))
    address, pitch, _ = struct.unpack("PII", mapped)
    raw = c.string_at(address + pitch * y_read, width * 4)
    run(15, [P, U], cpu, 0)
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
