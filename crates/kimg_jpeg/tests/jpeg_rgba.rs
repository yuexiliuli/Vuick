//! JPEG `with_rgba8` 直出 vs 默认解码+RGBA 展开 的字节恒等对照（杠杆 A：RGB3→RGBA 写回）。
//!
//! 判别式（K201）：撤掉 `with_rgba8` / `output_for_request` 的 RGBA 强制即红——`with_rgba8`
//! 未实现时本文件无法编译（RED）；把 `output_for_request` 退回 `output_for_input` 后
//! `color_type()==Rgba8` / `w*h*4` 断言即红（RED）。
//!
//! 语料：`<workspace>/Benchmarks/corpus/JPEG`（446 = Sdcb 官方矩阵；env `KIMG_JPEG_CORPUS`
//! 可覆盖）。左臂 = 默认（natural color_type 解码，L8/Rgb8）；右臂 = `with_rgba8` 直出
//! （4B/px、alpha=255）；逐像素「直出 ≡ 左臂展开」必须完全一致。

mod fixtures;

use std::io::Cursor;

use kimg_core::ColorType;
use kimg_core::ImageDecoder as _;
use kimg_jpeg::codecs::jpeg::JpegDecoder as NewJpeg;

use fixtures::*;

/// 默认（natural color_type）解码 → (w, h, color_type, bytes)。
fn decode_default(bytes: &[u8]) -> Result<(u32, u32, ColorType, Vec<u8>), String> {
    let dec = NewJpeg::new(Cursor::new(bytes.to_vec())).map_err(|e| e.to_string())?;
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    let mut buf = vec![0u8; dec.total_bytes() as usize];
    dec.read_image(&mut buf).map_err(|e| e.to_string())?;
    Ok((w, h, ct, buf))
}

/// `with_rgba8` 直出（4B/px，alpha=255）→ (w, h, color_type, bytes)。
fn decode_rgba_direct(bytes: &[u8]) -> Result<(u32, u32, ColorType, Vec<u8>), String> {
    let dec = NewJpeg::new(Cursor::new(bytes.to_vec()))
        .map_err(|e| e.to_string())?
        .with_rgba8();
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    let mut buf = vec![0u8; dec.total_bytes() as usize];
    dec.read_image(&mut buf).map_err(|e| e.to_string())?;
    Ok((w, h, ct, buf))
}

/// 单文件：`with_rgba8` 直出 ≡ 默认解码+RGBA 展开（逐像素 4 字节恒等）。
/// 返回 Ok(true) 恒等；Ok(false) 明确不支持/非 L8·Rgb8（计入 SKIP，不判失败）；Err 为失败。
fn assert_rgba_eq_expand(name: &str, bytes: &[u8]) -> Result<bool, String> {
    let (w, h, ct3, rgb3) = match decode_default(bytes) {
        Ok(v) => v,
        Err(e) if e.contains("not support") || e.contains("Unsupported") => {
            println!("{name}: SKIP（默认路径不支持：{e}）");
            return Ok(false);
        }
        Err(e) => return Err(format!("{name}: 默认解码失败：{e}")),
    };
    if ct3 != ColorType::L8 && ct3 != ColorType::Rgb8 {
        println!("{name}: SKIP（默认 color_type={ct3:?}，仅 L8/Rgb8 进 RGBA 直出）");
        return Ok(false);
    }
    let (w2, h2, ctr, b4) = match decode_rgba_direct(bytes) {
        Ok(v) => v,
        Err(e) if e.contains("not support") || e.contains("Unsupported") => {
            println!("{name}: SKIP（RGBA 直出不支持：{e}）");
            return Ok(false);
        }
        Err(e) => return Err(format!("{name}: RGBA 直出解码失败：{e}")),
    };
    assert_eq!(w, w2, "{name}: 宽不一致 {w} vs {w2}");
    assert_eq!(h, h2, "{name}: 高不一致 {h} vs {h2}");
    assert_eq!(ctr, ColorType::Rgba8, "{name}: with_rgba8 应输出 Rgba8，实为 {ctr:?}");
    let n = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| format!("{name}: 尺寸溢出"))?;
    assert_eq!(
        b4.len(),
        n * 4,
        "{name}: RGBA 直出长度应 w*h*4 = {}，实为 {}",
        n * 4,
        b4.len()
    );
    let src = n * usize::from(ct3.bytes_per_pixel());
    assert_eq!(
        rgb3.len(),
        src,
        "{name}: 默认解码长度应 {}，实为 {}",
        src,
        rgb3.len()
    );
    for i in 0..n {
        let o4 = i * 4;
        assert_eq!(b4[o4 + 3], 255, "{name}: alpha 应 255 (px {i})");
        match ct3 {
            ColorType::Rgb8 => {
                let o3 = i * 3;
                assert_eq!(
                    &b4[o4..o4 + 3],
                    &rgb3[o3..o3 + 3],
                    "{name}: RGB 直出≠展开 (px {i})"
                );
            }
            ColorType::L8 => {
                assert_eq!(b4[o4], rgb3[i], "{name}: L 直出≠展开 R (px {i})");
                assert_eq!(b4[o4 + 1], rgb3[i], "{name}: L 直出≠展开 G (px {i})");
                assert_eq!(b4[o4 + 2], rgb3[i], "{name}: L 直出≠展开 B (px {i})");
            }
            _ => unreachable!(),
        }
    }
    println!("{name}: RGBA_DIRECT_EQ_EXPAND OK {}x{} {:?}", w, h, ct3);
    Ok(true)
}

#[test]
fn rgba8_direct_eq_expand() {
    let dir = corpus_dir();
    assert!(dir.is_dir(), "语料目录缺失: {}", dir.display());
    let files = collect_jpegs(&dir);
    assert!(!files.is_empty(), "语料目录为空: {}", dir.display());
    let mut oks = 0usize;
    let mut skips = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for p in &files {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = std::fs::read(p).unwrap_or_else(|e| panic!("{name}: 读文件失败 {e}"));
        match assert_rgba_eq_expand(&name, &bytes) {
            Ok(true) => oks += 1,
            Ok(false) => skips += 1,
            Err(e) => failures.push(e),
        }
    }
    for f in &failures {
        println!("RGBA EQ FAIL: {f}");
    }
    println!(
        "JPEG_RGBA SUMMARY ok={oks} skip={skips} fail={}",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} 个文件字节恒等失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// 单文件 den 缩放：`with_rgba8().read_image_scaled` 直出 ≡ 默认 scaled+展开（逐字节恒等）。
/// 返回 Ok(true) 恒等；Ok(false) 明确不支持（计入 SKIP）；Err 为失败。
fn assert_scaled_eq_expand(name: &str, bytes: &[u8], den: u8) -> Result<bool, String> {
    let dec = NewJpeg::new(Cursor::new(bytes.to_vec())).map_err(|e| e.to_string())?;
    let ct = dec.color_type();
    if ct != ColorType::L8 && ct != ColorType::Rgb8 {
        println!("{name} den={den}: SKIP（ct={ct:?} 非 L8/Rgb8）");
        return Ok(false);
    }
    let (sw, sh) = match dec.scaled_dimensions(den) {
        Some(v) => v,
        None => {
            println!("{name} den={den}: SKIP（den 不支持）");
            return Ok(false);
        }
    };
    let n = (sw as usize)
        .checked_mul(sh as usize)
        .ok_or_else(|| format!("{name}: 尺寸溢出"))?;
    let bpp0 = usize::from(ct.bytes_per_pixel());
    let mut buf_scaled = vec![0u8; n * bpp0];
    if dec.read_image_scaled(den, &mut buf_scaled).is_err() {
        println!("{name} den={den}: SKIP（scaled 不支持）");
        return Ok(false);
    }
    // 左臂展开到 RGBA（L→L,L,L,255；RGB→RGB,255；与 viewer expand 同形）
    let mut left = vec![0u8; n * 4];
    for i in 0..n {
        let o3 = i * bpp0;
        let o4 = i * 4;
        match ct {
            ColorType::L8 => {
                let g = buf_scaled[o3];
                left[o4] = g;
                left[o4 + 1] = g;
                left[o4 + 2] = g;
                left[o4 + 3] = 255;
            }
            ColorType::Rgb8 => {
                left[o4..o4 + 3].copy_from_slice(&buf_scaled[o3..o3 + 3]);
                left[o4 + 3] = 255;
            }
            _ => unreachable!(),
        }
    }
    // 右臂：with_rgba8 scaled 直出
    let rdec = NewJpeg::new(Cursor::new(bytes.to_vec()))
        .map_err(|e| e.to_string())?
        .with_rgba8();
    let (sw2, sh2) = rdec
        .scaled_dimensions(den)
        .ok_or_else(|| format!("{name}: with_rgba8 scaled 无尺寸"))?;
    assert_eq!((sw, sh), (sw2, sh2), "{name}: scaled 尺寸不一致");
    let mut right = vec![0u8; n * 4];
    rdec
        .read_image_scaled(den, &mut right)
        .map_err(|e| e.to_string())?;
    assert_eq!(left, right, "{name}: scaled RGBA 直出≠展开（den={den}）");
    println!("{name} den={den}: RGBA_SCALED_EQ_EXPAND OK {sw}x{sh}");
    Ok(true)
}

#[test]
fn rgba8_scaled_eq_expand() {
    let dir = corpus_dir();
    assert!(dir.is_dir(), "语料目录缺失: {}", dir.display());
    let files = collect_jpegs(&dir);
    assert!(!files.is_empty(), "语料目录为空: {}", dir.display());
    let mut oks = 0usize;
    let mut skips = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for p in &files {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = std::fs::read(p).unwrap_or_else(|e| panic!("{name}: 读文件失败 {e}"));
        for den in [2u8, 4] {
            match assert_scaled_eq_expand(&name, &bytes, den) {
                Ok(true) => oks += 1,
                Ok(false) => skips += 1,
                Err(e) => failures.push(e),
            }
        }
    }
    for f in &failures {
        println!("RGBA SCALED FAIL: {f}");
    }
    println!(
        "JPEG_RGBA_SCALED SUMMARY ok={oks} skip={skips} fail={}",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} 个 scaled 恒等失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
