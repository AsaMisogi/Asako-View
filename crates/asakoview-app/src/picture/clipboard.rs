//! 普通图片按资源管理器的文件语义复制，保留动画、原编码和元数据。
//! PSD / PSB 和大静态图只交给剪贴板合成像素，不泄露隐藏图层、不额外解码一次原件。
use super::*;

#[cfg(windows)]
mod native {
    use crate::tr;
    use anyhow::ensure;
    use std::{os::windows::ffi::OsStrExt, path::Path};
    use windows_sys::Win32::{
        Foundation::{GlobalFree, HWND},
        Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER},
        System::{
            DataExchange::*,
            Memory::*,
            Ole::{CF_DIBV5, CF_HDROP},
        },
        UI::Shell::DROPFILES,
    };

    pub struct Payload(usize, u16);
    impl Drop for Payload {
        fn drop(&mut self) {
            // 仅在尚未交给系统时释放；SetClipboardData 成功后所有权已转移。
            unsafe {
                GlobalFree(self.0 as _);
            }
        }
    }
    pub fn file(path: &Path) -> anyhow::Result<Payload> {
        // CF_HDROP 存放绝对路径的双 NUL 结尾宽字符串列表，不在内存里复制文件主体。
        let path = std::path::absolute(path)?;
        let names: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        let header = DROPFILES {
            pFiles: size_of::<DROPFILES>() as u32,
            fWide: 1,
            ..Default::default()
        };
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPFILES>() + names.len() * 2);
            ensure!(!h.is_null(), tr("剪贴板内存不足"));
            let payload = Payload(h as usize, CF_HDROP);
            let p = GlobalLock(h).cast::<DROPFILES>();
            ensure!(!p.is_null(), tr("无法写入剪贴板内存"));
            p.write(header);
            p.add(1)
                .cast::<u16>()
                .copy_from_nonoverlapping(names.as_ptr(), names.len());
            GlobalUnlock(h);
            Ok(payload)
        }
    }
    #[test]
    fn unicode_file_drop_is_readable_by_shell() {
        use windows_sys::Win32::UI::Shell::DragQueryFileW;
        let path = Path::new(r"C:\图片 测试\动图.gif");
        let d = file(path).unwrap();
        unsafe {
            let mut buf = [0; 128];
            let n = DragQueryFileW(d.0 as _, 0, buf.as_mut_ptr(), 128);
            assert_eq!(
                String::from_utf16_lossy(&buf[..n as usize]),
                path.to_string_lossy()
            );
        }
    }
    pub fn prepare(width: u32, height: u32, bytes: &[u8], bgra: bool) -> anyhow::Result<Payload> {
        ensure!(
            bytes.len() == width as usize * height as usize * 4,
            tr("图像数据不完整")
        );
        // 负高度表示从上往下，不必翻转一次整张图。V5 明确 alpha 掩码，
        // 让能读透明度的编辑器和由系统转换为普通 DIB 的老应用都能粘贴。
        let header = BITMAPV5HEADER {
            bV5Size: size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: width as i32,
            bV5Height: -(height as i32),
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5SizeImage: bytes.len() as u32,
            bV5RedMask: 0xff0000,
            bV5GreenMask: 0xff00,
            bV5BlueMask: 0xff,
            bV5AlphaMask: 0xff000000,
            bV5CSType: 0x73524742, // LCS_sRGB
            ..Default::default()
        };
        // SAFETY: HGLOBAL 分配包含一个固定头和连续的 32 位像素，锁仅在填充期间持有。
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, size_of::<BITMAPV5HEADER>() + bytes.len());
            ensure!(!handle.is_null(), tr("剪贴板内存不足"));
            let dib = Payload(handle as usize, CF_DIBV5);
            let ptr = GlobalLock(handle).cast::<BITMAPV5HEADER>();
            ensure!(!ptr.is_null(), tr("无法写入剪贴板内存"));
            ptr.write(header);
            let dst = std::slice::from_raw_parts_mut(ptr.add(1).cast::<u8>(), bytes.len());
            if bgra {
                dst.copy_from_slice(bytes);
            } else {
                for (src, pixel) in bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    *pixel = [src[2], src[1], src[0], src[3]];
                }
            }
            GlobalUnlock(handle);
            Ok(dib)
        }
    }
    pub fn publish(dib: Payload, owner: usize) -> anyhow::Result<()> {
        // 所有可能昂贵的工作都在 OpenClipboard 前完成，持有系统锁时不等待 UI 或解码。
        unsafe {
            ensure!(
                OpenClipboard(owner as HWND) != 0,
                tr("剪贴板被占用，请重试")
            );
            let ok = EmptyClipboard() != 0 && !SetClipboardData(dib.1 as u32, dib.0 as _).is_null();
            CloseClipboard();
            ensure!(ok, tr("系统未接受这张图片"));
            std::mem::forget(dib);
        }
        Ok(())
    }

    #[test]
    fn transparent_pixel_and_row_order() {
        let d = prepare(1, 2, &[1, 2, 3, 99, 4, 5, 6, 255], false).unwrap();
        unsafe {
            let p = GlobalLock(d.0 as _).cast::<BITMAPV5HEADER>();
            assert_eq!((*p).bV5Height, -2);
            assert_eq!(
                std::slice::from_raw_parts(p.add(1).cast::<u8>(), 8),
                [3, 2, 1, 99, 6, 5, 4, 255]
            );
            GlobalUnlock(d.0 as _);
        }
    }
}
fn as_pixels(path: &Path, len: u64, animated: bool) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("psd") || e.eq_ignore_ascii_case("psb"))
        || (!animated && len >= 64 << 20)
}
#[test]
fn source_or_pixels() {
    for (name, mb, animated, pixels) in [
        ("a.PsB", 1, false, true),
        ("a.PSD", 1, false, true),
        ("a.tiff", 64, false, true),
        ("图.png", 31, false, false),
        ("图.gif", 80, true, false),
    ] {
        assert_eq!(as_pixels(Path::new(name), mb << 20, animated), pixels);
    }
}

impl WorkspaceWindow {
    #[cfg(windows)]
    pub(super) fn copy_picture(
        &mut self,
        id: TabId,
        hit: Option<raster::Hit>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.copying {
            return;
        }
        let Some(owner) = crate::frame::hwnd(w) else {
            return;
        };
        let owner = owner as usize;
        let p = pic(cx, id);
        let path = hit.as_ref().map_or(&p.path, |h| &h.path).clone();
        let asset = p.assets.get(&path);
        // 临时下载只供本标签的解码器使用。复制已显示的画面，不把占位键、
        // 带签名地址或随时可能被回收的临时路径塞进系统的文件剪贴板。
        let remote = p.is_remote(&path);
        let animated = asset.is_some_and(|a| a.player.is_some())
            || path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("gif") || e.eq_ignore_ascii_case("apng"));
        // 仅硬上限禁止合成。软分块是显示策略，不改变剪贴板原有的文件/像素契约。
        use asakoview_image::DisplayPlan;
        let plan = hit
            .as_ref()
            .map(|h| h.plan)
            .or_else(|| asset.map(|a| a.plan))
            .unwrap_or_default();
        let stamp = hit.as_ref().and_then(|h| h.stamp);
        let color = hit
            .as_ref()
            .map(|h| h.color.clone())
            .or_else(|| asset.map(|a| a.color.clone()))
            .unwrap_or_default();
        let tiled = plan == DisplayPlan::HardTiled;
        let native = asset
            .into_iter()
            .flat_map(|a| a.levels.iter())
            .find(|(s, _)| *s == 1)
            .map(|(_, a)| a.clone());
        let frame_only = asset.is_some_and(|a| a.frame_only);
        let frame = asset
            .and_then(|a| a.preview.as_ref())
            // 在线超大图不能交付临时路径，也不为复制强行展开所有分块；可复制已显示的快览。
            .filter(|(scale, _)| *scale == 1 || (remote && (tiled || frame_only)))
            .map(|(_, im)| im.clone())
            .or_else(|| hit.and_then(|h| h.remote_frame));
        let orientation = p.orientation;
        self.copying = true;
        let job = cx.background_spawn(async move {
            if !remote {
                if tiled {
                    return native::file(&path).map(|v| (v, tr("已复制图片原文件")));
                }
                let len = std::fs::metadata(&path)?.len();
                // 大 WebP / PNG 在首次解码结束前可能还没有播放器。只在这个边界
                // 情况扫描容器的帧头；不能把播放器尚未就绪误判为静图。
                let animated = animated
                    || (len >= 64 << 20
                        && path.extension().is_some_and(|e| {
                            e.eq_ignore_ascii_case("webp") || e.eq_ignore_ascii_case("png")
                        })
                        && asakoview_image::timeline(&path, || true)?.is_some());
                if !as_pixels(&path, len, animated) {
                    return native::file(&path).map(|v| (v, tr("已复制图片原文件")));
                }
            }
            let pixels = if let Some(im) = native {
                native::prepare(im.width(), im.height(), im.as_raw(), false)
            } else if let Some(im) = frame {
                let size = im.size(0);
                native::prepare(
                    size.width.0 as u32,
                    size.height.0 as u32,
                    im.as_bytes(0).unwrap(),
                    true,
                )
            } else if !remote && (frame_only || plan == DisplayPlan::SoftTiled || stamp.is_some()) {
                // 后台回收了解码源后，按需从磁盘重解原图合成图，避免永久提示未就绪。
                let _slot = raster::permit().await;
                let before = asakoview_image::edit::SourceStamp::read(&path)?;
                let mut pixels = asakoview_image::decode(&path)?;
                anyhow::ensure!(
                    stamp.is_none_or(|s| s == before)
                        && asakoview_image::edit::SourceStamp::read(&path)? == before,
                    tr("图片已被其他程序更改，请重新打开")
                );
                color.convert(&mut pixels, &|| true)?;
                let decoded = orientation.apply(pixels);
                native::prepare(decoded.width(), decoded.height(), decoded.as_raw(), false)
            } else {
                anyhow::bail!(tr("合成图尚未就绪，请稍后复制"));
            }?;
            Ok((pixels, tr("已复制图片画面")))
        });
        cx.spawn(async move |this, cx| {
            let dib = job.await;
            let _ = this.update(cx, |this, cx| {
                this.copying = false;
                match dib.and_then(|(data, label)| {
                    // 隐藏窗口回归也准备完整的系统数据块，但不覆盖用户的剪贴板。
                    if !app(cx).isolated() {
                        native::publish(data, owner)?;
                    }
                    Ok(label)
                }) {
                    Ok(label) => this.notify(label, cx),
                    Err(e) => this.notify(e.to_string(), cx),
                }
            });
        })
        .detach();
    }
    #[cfg(not(windows))]
    pub(super) fn copy_picture(
        &mut self,
        _: TabId,
        _: Option<raster::Hit>,
        _: &Window,
        cx: &mut Context<Self>,
    ) {
        self.notify(tr("图片剪贴板仅支持 Windows"), cx);
    }
}

impl WorkspaceWindow {
    /// 直接复制查看器的单帧直通 BGRA，网络图、SVG 和动态帧都不用暴露临时文件。
    #[cfg(windows)]
    pub(crate) fn copy_markdown_pixels(
        &mut self,
        image: crate::Image,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = crate::frame::hwnd(w) else {
            return;
        };
        let owner = owner as usize;
        let job = cx.background_spawn(async move {
            let size = image.size(0);
            native::prepare(
                size.width.0 as u32,
                size.height.0 as u32,
                image.as_bytes(0).unwrap(),
                true,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if !app(cx).isolated() {
                    match result.and_then(|data| native::publish(data, owner)) {
                        Ok(()) => this.notify(tr("已复制图片画面"), cx),
                        Err(e) => this.notify(e.to_string(), cx),
                    }
                }
            });
        })
        .detach();
    }
    #[cfg(not(windows))]
    pub(crate) fn copy_markdown_pixels(
        &mut self,
        _: crate::Image,
        _: &Window,
        cx: &mut Context<Self>,
    ) {
        self.notify(tr("图片剪贴板仅支持 Windows"), cx);
    }
}
