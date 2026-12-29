# AsakoView 的 GPUI D3D11 图片采样与仿射变换

两个本地补丁来自 crates.io 的 `gpui 0.3.0` 和 `gpui_renderer_d3d11 0.3.0`（Apache-2.0）。必须在工作区的 `[patch.crates-io]` 中一起使用；切换到路径来源时，锁文件中对应的包也应是路径来源。

## 调用

`Window::paint_image` 仍等价于默认选项。若要绕图片中心顺时针转 15° 并保留像素硬边：

```rust
use gpui::{ImagePaintOptions, ImageSamplingMode, Radians, TransformationMatrix};

// b 是变换前的逻辑矩形，变换矩阵使用整个窗口的物理像素坐标。
let center = b.center().scale(window.scale_factor());
let options = ImagePaintOptions {
    sampling: ImageSamplingMode::Nearest,
    transformation: TransformationMatrix::unit()
        .translate(center)
        .rotate(Radians(15_f32.to_radians()))
        .translate(-center),
};
window.paint_image_with_options(b, b, Default::default(), image, 0, false, options)?;
```

分块绘制时所有块共享整图的旋转中心和矩阵，每块传自己的完整矩形两次，保护边也要包含在内。用 `with_content_mask` 固定屏幕视口。非单位矩阵下，若两个矩形不同，第一个矩形会额外限制屏幕显示区域，不会提前裁掉第二个矩形对应的源纹理。单位矩阵沿用原子矩形规则。

## 数据通路

- Windows 的 `PolychromeSprite` 使用原偏移 4 的填充字存放采样编号，偏移 96 追加矩阵，步长 120 字节。Rust 编译期断言与 HLSL、回读脚本保持一致。其它平台仍为 96 字节，不支持非默认选项。
- `directx_atlas.rs` 按图片标记分配图集，`directx_renderer.rs` 由同一次图集查找取得该标记，经 VS 批次常量传递。采样、角度均为图元属性，切换时不需要重新上传纹理。字形仍使用原生采样。
- `shaders.hlsl` 的 Auto 在单位矩阵且 1:1 对齐时单点直读，足迹不超过 1.35 时做一次双线性，更大时合并四个子格的覆盖率。Nearest 直接读取所在像素。Bilinear、CatmullRom、Mitchell、Lanczos3 分别读取 2×2、4×4、4×4、6×6 邻点，每次都限制在源块内，按预乘颜色过滤后输出直通色。
- `build.rs` 在 Windows 上使用 SDK fxc 和 /WX 编译本地 HLSL。跨主机的 GPUI_SHADERS_DIR 必须连同同一次 Windows 构建的 shaders.hlsl 快照一起提供，不能直接复用上游的旧目录。

## 回归检查

在仓库根目录构建后，用 Python 3 标准库和 Windows WARP 离屏验证实际输出的 VS、PS 以及直通混合。无需 GPU 调试工具：

```powershell
cargo check --workspace --locked
cargo test --locked -p gpui_renderer_d3d11
$out = Get-ChildItem target/debug/build/gpui_renderer_d3d11 -Recurse -Filter shaders.hlsl |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
python vendor/gpui_renderer_d3d11/readback.py $out.DirectoryName
```

发布构建后将上面的 `debug` 换成 `release` 即可验证优化版。回读覆盖同批次多种采样、透明与半透明色、邻块限界、独立 CPU 核对照、15°/45°/90° 旋转、镜像、圆角和屏幕裁剪。升级 GPUI 时还要核对 b1 绑定、图集分批和子矩形语义。
