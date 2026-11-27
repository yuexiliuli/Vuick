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

/// `with_bgra8` 直出（4B/px，alpha=255）→ (w, h, color_type, bytes)。
///
/// 注意：`with_bgra8` 受 `KIMG_JPEG_BGRA` 门控（缺省开）；`0` 时退化为 RGBA（等于
/// `with_rgba8`），此时 [`Self`] 判别式测试应 SKIP（退化的 bgra == rgba、swap 后必不恒等）。
fn decode_bgra_direct(bytes: &[u8]) -> Result<(u32, u32, ColorType, Vec<u8>), String> {
    let dec = NewJpeg::new(Cursor::new(bytes.to_vec()))
        .map_err(|e| e.to_string())?
        .with_bgra8();
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    let mut buf = vec![0u8; dec.total_bytes() as usize];
    dec.read_image(&mut buf).map_err(|e| e.to_string())?;
    Ok((w, h, ct, buf))
}

/// 单文件：`with_bgra8` 输出 ≡ `with_rgba8` 输出逐像素 r↔b swap（den=1 全解 / den=2,4 缩放）。
/// 返回 Ok(true) 恒等；Ok(false) 明确不支持/非 L8·Rgb8（计入 SKIP）；Err 为失败。
///
/// 判别式（K201/K173/K215）：**撤掉 BGRA 字节序（cs/cs_avx2 换 store 序 / vshufb 掩码）即红**——
/// 若 bgra 路径退化或失效，`bgra` 缓冲会等于（而非「R/B 对调后」）`rgba` 缓冲，此处先对
/// `rgba` 做 r↔b swap 再比 → 必然不等（真实图像数据 r≠b 逐像素几乎处处成立）。同时证伪
/// 「bgra_out 恒 false」：那会使两缓冲相等、同样判红。
fn assert_bgra_eq_rgba_swap(name: &str, bytes: &[u8], den: u8) -> Result<bool, String> {
    // 左臂：with_rgba8 + 逐像素 r↔b swap（= 旧的 viewer 输出语义）。
    let (w, h, ctr, rgba) = match decode_rgba_direct(bytes) {
        Ok(v) => v,
        Err(e) if e.contains("not support") || e.contains("Unsupported") => {
            println!("{name}: SKIP（默认路径不支持：{e}）");
            return Ok(false);
        }
        Err(e) => return Err(format!("{name}: with_rgba8 失败 {e}")),
    };
    assert_eq!(ctr, ColorType::Rgba8, "{name}: with_rgba8 应输出 Rgba8，实为 {ctr:?}");
    // 右臂：with_bgra8（BGRA 直出）。
    let (w2, h2, ctb, bgra) = match decode_bgra_direct(bytes) {
        Ok(v) => v,
        Err(e) if e.contains("not support") || e.contains("Unsupported") => {
            println!("{name}: SKIP（BGRA 直出不支持：{e}）");
            return Ok(false);
        }
        Err(e) => return Err(format!("{name}: with_bgra8 失败 {e}")),
    };
    assert_eq!((w, h), (w2, h2), "{name}: RGBA/BGRA 尺寸不一致 {w}x{h} vs {w2}x{h2}");
    assert_eq!(ctb, ColorType::Rgba8, "{name}: with_bgra8 应输出 Rgba8，实为 {ctb:?}");
    let n = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| format!("{name}: 尺寸溢出"))?;
    let (exp, got) = if den == 1 {
        assert_eq!(rgba.len(), n * 4, "{name}: RGBA 长度异常");
        assert_eq!(bgra.len(), n * 4, "{name}: BGRA 长度异常");
        // r↔b swap：bgra[i] = rgba[i+2]、bgra[i+1] = rgba[i+1]、bgra[i+2] = rgba[i]、a 不变。
        let mut exp = rgba;
        for o in (0..exp.len()).step_by(4) {
            exp.swap(o, o + 2);
        }
        (exp, bgra)
    } else {
        // den=2/4 DCT 缩放：两臂各自 scaled 直出（sizes 经 scaled_dimensions 对账）。
        let rdec = NewJpeg::new(Cursor::new(bytes.to_vec()))
            .map_err(|e| e.to_string())?
            .with_rgba8();
        let (sw, sh) = match rdec.scaled_dimensions(den) {
            Some(v) => v,
            None => return Ok(false),
        };
        let n2 = (sw as usize)
            .checked_mul(sh as usize)
            .ok_or_else(|| format!("{name}: scaled 尺寸溢出"))?;
        let mut rbuf = vec![0u8; n2 * 4];
        if rdec.read_image_scaled(den, &mut rbuf).is_err() {
            println!("{name} den={den}: SKIP（RGBA scaled 不支持）");
            return Ok(false);
        }
        let bdec = NewJpeg::new(Cursor::new(bytes.to_vec()))
            .map_err(|e| e.to_string())?
            .with_bgra8();
        let mut bbuf = vec![0u8; n2 * 4];
        if bdec.read_image_scaled(den, &mut bbuf).is_err() {
            println!("{name} den={den}: SKIP（BGRA scaled 不支持）");
            return Ok(false);
        }
        for o in (0..rbuf.len()).step_by(4) {
            rbuf.swap(o, o + 2);
        }
        (rbuf, bbuf)
    };
    assert_eq!(
        exp,
        got,
        "{name} den={den}: with_bgra8 输出 ≠ with_rgba8 输出经 r↔b swap（字节级）"
    );
    println!("{name} den={den}: BGRA_EQ_RGBA_SWAP OK {w}x{h}");
    Ok(true)
}

/// K215：锁「决策源头值」——`KIMG_JPEG_BGRA` 未设置时必须缺省 **ON**（纯函数直接锁定，
/// 与进程 env/OnceLock 缓存无关，不会因 SKIP 路径漏检）。把 `unwrap_or(true)` 改成
/// `unwrap_or(false)` → 本测试立即红（性能增益静默丢失 + bgra 判别式全 SKIP 仍绿的隐患）。
#[test]
fn bgra_default_on_locked() {
    let gate = kimg_jpeg::codecs::jpeg::jpeg_bgra_env_on;
    assert!(
        gate(None),
        "KIMG_JPEG_BGRA 未设置时必须缺省 ON（不能静默认成 false）"
    );
    assert!(!gate(Some("0")), "\"0\" 应 OFF");
    assert!(!gate(Some("false")), "\"false\" 应 OFF");
    assert!(!gate(Some("off")), "\"off\"(小写) 应 OFF");
    assert!(!gate(Some("  OFF  ")), "\" OFF \"(大小写+空白) 应 OFF");
    assert!(gate(Some("1")), "\"1\" 应 ON");
    assert!(gate(Some("on")), "\"on\" 应 ON");
    assert!(gate(Some("")), "空串应 ON");
    // 公共入口与源头保持一致（同一解析函数）；仅当进程 env 确未设置才断言 ON——显式
    // `KIMG_JPEG_BGRA=0` 的 A/B 跑不在此列（那是显式覆盖，非缺省）。
    if std::env::var("KIMG_JPEG_BGRA").is_err() {
        assert!(
            kimg_jpeg::codecs::jpeg::jpeg_bgra_enabled(),
            "缺省（未显式置 0）下公共入口 jpeg_bgra_enabled() 必须 ON"
        );
    }
}

#[test]
fn bgra_eq_rgba_swap() {
    // env 门控：`KIMG_JPEG_BGRA=0`（BGRA 直出关闭）→ 判别式无意义（bgra == rgba 退化态），SKIP。
    // 注意：缺省=ON 由 `bgra_default_on_locked` 用纯函数锁定，此处 SKIP 不再构成漏检通道。
    if !kimg_jpeg::codecs::jpeg::jpeg_bgra_enabled() {
        println!("KIMG_JPEG_BGRA=0：BGRA 直出已关闭（退化为 RGBA），判别式 SKIP");
        return;
    }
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
        for den in [1u8, 2, 4] {
            match assert_bgra_eq_rgba_swap(&name, &bytes, den) {
                Ok(true) => oks += 1,
                Ok(false) => skips += 1,
                Err(e) => failures.push(e),
            }
        }
    }
    for f in &failures {
        println!("BGRA EQ FAIL: {f}");
    }
    println!(
        "JPEG_BGRA_EQ_RGBA_SWAP SUMMARY ok={oks} skip={skips} fail={}",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} 个 BGRA 恒等失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
