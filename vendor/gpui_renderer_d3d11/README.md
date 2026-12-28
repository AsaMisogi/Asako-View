# AsakoView 的 GPUI D3D11 图片采样补丁

来源：crates.io 的 `gpui_renderer_d3d11 0.3.0`（Apache-2.0，见 LICENSE-APACHE）。根 Cargo.toml 的本地补丁不依赖网络、Git 分支或开发机私有的 registry 改动。

- directx_atlas.rs 和 directx_renderer.rs：由同一次图集查找取得图片标记，复用 VS 批次常量的一个填充字。没有改变缓冲大小、纹理格式、混合器或上传数据。
- shaders.hlsl：仅在图片分支对每个邻点按源块限界；以浮点预乘过滤，再输出直通色。1:1 对齐走单点读取，足迹不超过 1.35 时走一次双线性，更大时在四个等面积子格中心分别做双线性，再合并覆盖率。字形等继续使用原生采样。需要保护边时提交完整源块，在目的区域加 content mask。
- build.rs：Windows 上强制使用 SDK fxc 重新编译本地 HLSL。跨主机的 GPUI_SHADERS_DIR 必须连同同一次 Windows 构建的 shaders.hlsl 快照一起提供，不能直接复用上游的旧目录。

在仓库根目录构建后，用 Python 3 标准库和 Windows WARP 离屏验证实际输出的 VS、PS 以及直通混合。无需 GPU 调试工具：

```powershell
cargo build --locked --offline --release -p asakoview-app
$out = Get-ChildItem target/release/build/gpui_renderer_d3d11 -Recurse -Filter shaders.hlsl |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
python vendor/gpui_renderer_d3d11/readback.py $out.DirectoryName
```

升级 GPUI 时核对 PolychromeSprite 的布局、b1 的绑定、图集分批和 Window::paint_image 子矩形语义；若上游已修复，撤下本地补丁并复跑像素回归。
