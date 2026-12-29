//! 通过文件入口测试，确保识别结果真正参与路由，而不是仅在信息面板可见。
use super::*;
use std::{fs, io::Write};

#[test]
fn mislabeled_webp_png_and_animation_signatures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("私有文件.jpg");
    let img = RgbaImage::from_pixel(5, 2, image::Rgba([4, 33, 192, 123]));
    for (format, actual) in [
        (ImageFormat::Png, DetectedFormat::Png),
        (ImageFormat::WebP, DetectedFormat::WebP),
    ] {
        img.save_with_format(&path, format)?;
        let p = probe_file(&path)?;
        assert_eq!(
            (p.format, p.confidence, p.dimensions),
            (actual, Confidence::Signature, Some((5, 2)))
        );
        assert_eq!(p.extension.as_deref(), Some("jpg"));
        assert!(!p.may_animate);
        assert_eq!(decode(&path)?, img);
    }
    let mut gif = image::codecs::gif::GifEncoder::new(File::create(&path)?);
    for _ in 0..2 {
        gif.encode_frame(image::Frame::new(img.clone()))?
    }
    drop(gif);
    let p = probe_file(&path)?;
    assert_eq!(p.format, DetectedFormat::Gif);
    assert!(p.may_animate);
    assert_eq!(timeline(&path, || true)?.unwrap().count(), 2);
    assert_eq!(animation_frames(&path)?.unwrap().count(), 2);
    // 只检查 chunk 结构与真实标志位，不能靠压缩数据里偶然出现的 acTL/ANIM。
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x04tEXtacTL\0\0\0\0".to_vec();
    png.extend(b"\0\0\0\x08acTL\0\0\0\x02\0\0\0\0\0\0\0\0");
    fs::write(&path, &png)?;
    assert!(probe_file(&path)?.may_animate);
    png[28..32].copy_from_slice(b"IDAT");
    fs::write(&path, png)?;
    assert!(!probe_file(&path)?.may_animate);
    fs::write(
        &path,
        b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\x04\0\0\x01\0\0",
    )?;
    let p = probe_file(&path)?;
    assert!(p.may_animate && p.format == DetectedFormat::WebP);
    assert_eq!(p.dimensions, Some((5, 2)));
    Ok(())
}

#[test]
fn bmff_checks_major_compatible_size_and_minor_version() -> Result<()> {
    use DetectedFormat::*;
    let dir = tempfile::tempdir()?;
    for name in ["伪装.jpg", "无后缀"] {
        let path = dir.path().join(name);
        for (brand, expected) in [
            (b"avif", Avif),
            (b"avis", Avif),
            (b"heic", Heic),
            (b"heix", Heic),
            (b"hevx", Heic),
            (b"hevc", Heic),
            (b"mif1", Heif),
            (b"msf1", Heif),
            (b"heif", Heif),
        ] {
            for major in [true, false] {
                let mut buf = b"\0\0\0\x14ftypisom\0\0\0\0isom".to_vec();
                let at = if major { 8 } else { 16 };
                buf[at..at + 4].copy_from_slice(brand);
                fs::write(&path, &buf)?;
                assert!(is_picture_header(&buf));
                let p = probe_file(&path)?;
                assert_eq!((p.format, p.decoder), (expected, DecoderSource::Wic));
                assert_eq!(
                    p.may_animate,
                    matches!(brand, b"avis" | b"hevc" | b"hevx" | b"msf1")
                );
            }
        }
        fs::write(&path, b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x1cmif1\0\0\0\0avif")?;
        assert_eq!(probe_file(&path)?.format, Avif);
    }
    for bad in [
        &b"\0\0\0\x14ftypisomavifmp42heic"[..], // minor_version 和盒外的数据
        b"\0\0\0\x18ftypavif\0\0\0\0",
        b"\0\0\0\x0cftypavif",
        b"\0\0\0\x11ftypheic\0\0\0\0x",
        b"\0\0\0\x01ftyp\xff\xff\xff\xff\xff\xff\xff\xffheic\0\0\0\0",
        b"\0\0\0\0ftypheic\0\0\0\0",
    ] {
        assert!(!is_picture_header(bad), "{bad:?}")
    }
    Ok(())
}

#[test]
fn jp2_j2k_jxl_and_exr_roundtrip() -> Result<()> {
    use DetectedFormat::*;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("非原后缀.jpg");
    for (head, expected) in [
        (&b"\0\0\0\x0cjP  \r\n\x87\n"[..], Jp2),
        (b"\xff\x4f\xff\x51", J2k),
        (b"\xff\x0a", Jxl),
        (b"\0\0\0\x0cJXL \r\n\x87\n", Jxl),
    ] {
        fs::write(&path, head)?;
        assert!(is_picture_header(head));
        let p = probe_file(&path)?;
        assert_eq!((p.format, p.decoder), (expected, DecoderSource::Wic));
    }
    let pixels = image::Rgba32FImage::from_pixel(2, 3, image::Rgba([1., 0., 0.5, 1.]));
    pixels.save_with_format(&path, ImageFormat::OpenExr)?;
    assert_eq!(probe_file(&path)?.format, Exr);
    let rgba = decode(&path)?;
    assert_eq!(rgba.dimensions(), (2, 3));
    assert_eq!(rgba[(1, 1)].0, [255, 0, 128, 255]);
    Ok(())
}

#[test]
fn svgz_requires_root_and_reuses_safe_parser() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("网页.jpg");
    let gzip = |xml: &[u8]| -> Result<Vec<u8>> {
        let mut z = flate2::write::GzEncoder::new(vec![], Default::default());
        z.write_all(xml)?;
        Ok(z.finish()?)
    };
    let data=gzip(br#"<?xml version="1.0"?><!--test--><svg xmlns="http://www.w3.org/2000/svg" width="7" height="8"/>"#)?;
    assert!(is_picture_header(&data));
    fs::write(&path, data)?;
    assert_eq!(probe_file(&path)?.format, DetectedFormat::Svgz);
    assert_eq!(decode(&path)?.dimensions(), (7, 8));
    for entry in [
        &b"<html><svg/></html>"[..],
        b"<svgplot/>",
        b"<!-- <svg/> --><root/>",
    ] {
        assert!(!is_picture_header(&gzip(entry)?));
    }
    fs::write(
        &path,
        gzip(br#"<svg xmlns="http://www.w3.org/2000/svg" onload="never()"/>"#)?,
    )?;
    let e = decode(&path).unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert_eq!(issue.kind, DecodeKind::UnsafeSvg);
    assert!(issue.first_attempt.is_none());
    Ok(())
}

#[test]
fn errors_keep_stage_and_old_header_contract_without_leaking_paths() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("机密原图.png");
    let e = decode(&path).unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert_eq!(issue.stage, DecodeStage::Open);
    assert!(issue.os_code.is_some());
    assert!(!issue.diagnostic().contains("机密原图"));
    for (data, kind) in [
        (&b""[..], DecodeKind::Empty),
        (
            b"\xef\xbb\xbf  <!DOCTYPE HTML><html>login secret",
            DecodeKind::Html,
        ),
        (b"<!-- sign-in --><HTML><svg/></HTML>", DecodeKind::Html),
    ] {
        fs::write(&path, data)?;
        let e = decode(&path).unwrap_err();
        let issue = e.downcast_ref::<DecodeIssue>().unwrap();
        assert_eq!((issue.kind, issue.stage), (kind, DecodeStage::Probe));
        assert!(!issue.diagnostic().contains("secret"));
        assert!(!e.is::<asakoview_core::FileIssue>());
    }
    fs::write(&path, b"broken")?;
    let e = decode(&path).unwrap_err();
    assert!(matches!(
        e.downcast_ref::<asakoview_core::FileIssue>(),
        Some(asakoview_core::FileIssue::ImageHeader)
    ));
    assert_eq!(
        e.downcast_ref::<DecodeIssue>().unwrap().stage,
        DecodeStage::Header
    );
    fs::write(&path, b"P6\n100001 100001\n255\n")?;
    let e = decode(&path).unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert!(issue.over_limit() && issue.first_attempt.is_none());
    assert!(!e.is::<asakoview_core::FileIssue>());
    let mut psd = b"8BPS\0\x01".to_vec();
    psd.extend([0; 6]);
    psd.extend([0, 3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 8, 0, 3]);
    psd.extend([0; 12]);
    fs::write(&path, psd)?;
    let e = decode(&path).unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert_eq!(issue.kind, DecodeKind::MissingComposite);
    assert!(issue.first_attempt.is_none());
    RgbaImage::new(3, 2).save(&path)?;
    let e = load_for_display(
        &path,
        || true,
        false,
        |_, _| anyhow::bail!("private ICC"),
        |_, _| panic!(),
    )
    .unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert_eq!(
        (issue.stage, issue.probe.dimensions),
        (DecodeStage::Convert, Some((3, 2)))
    );
    assert!(!issue.diagnostic().contains("private"));
    Ok(())
}

#[cfg(windows)]
#[test]
fn palette_tiff_uses_wic_once_and_dual_failure_keeps_both_reasons() -> Result<()> {
    // TIFF 1×1，8 位调色板索引 1 为红色。Rust TIFF 不展开调色板，
    // WIC 必须从同一流重新定位至起始字节，而不是从 IFD 末尾开始读。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("palette.jpg");
    let mut buf = b"II\x2a\0\x08\0\0\0\x0a\0".to_vec();
    let palette = 8 + 2 + 10 * 12 + 4;
    for (tag, kind, count, value) in [
        (256u16, 4u16, 1u32, 1u32),
        (257, 4, 1, 1),
        (258, 3, 1, 8),
        (259, 3, 1, 1),
        (262, 3, 1, 3),
        (273, 4, 1, palette + 1536),
        (277, 3, 1, 1),
        (278, 4, 1, 1),
        (279, 4, 1, 1),
        (320, 3, 768, palette),
    ] {
        buf.extend(tag.to_le_bytes());
        buf.extend(kind.to_le_bytes());
        buf.extend(count.to_le_bytes());
        buf.extend(value.to_le_bytes());
    }
    buf.extend([0; 4]);
    buf.resize(palette as usize + 1536, 0);
    buf[palette as usize + 2..palette as usize + 4].fill(255);
    buf.push(1);
    fs::write(&path, &buf)?;
    let mut display = DisplaySource::default();
    let out = decode_while(&path, &|| true, Some(&mut display))?;
    assert_eq!(out[(0, 0)].0, [255, 0, 0, 255]);
    assert_eq!(display.probe.unwrap().decoder, DecoderSource::Wic);
    // 空 IFD 缺失必要标签，两套解码器都应拒绝。仅破坏压缩方式并不可靠，
    // 一些 Windows 版本会容错并返回黑色像素，而不是报告失败。
    fs::write(&path, b"II\x2a\0\x08\0\0\0\0\0\0\0\0\0")?;
    let e = decode(&path).unwrap_err();
    let issue = e.downcast_ref::<DecodeIssue>().unwrap();
    assert!(issue.hresult.is_some());
    assert_eq!(
        issue.first_attempt.as_ref().unwrap().probe.decoder,
        DecoderSource::Builtin
    );
    assert_eq!(issue.probe.decoder, DecoderSource::Wic);
    assert!(issue.diagnostic().contains(" -> "));
    Ok(())
}
