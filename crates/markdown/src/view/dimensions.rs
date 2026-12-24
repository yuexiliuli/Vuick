//! 内容/图片的尺寸估算与解析：
//! - 图片头尺寸解析（不整图解码，快）；
//!
//! 注：页面已恒换行（无「非换行自然宽 + 页面级横向滚动」），单行文本宽估算
//! （`est_row_width` / `est_row_width_meta`）已随该模式移除；表格列宽估算
//! （`table_column_widths`）已随 P3-1c-2「表格内容切共享 shard」删除——WYSIWYG
//! 表格列宽由 `wysiwyg::shape::shape_table_row` 按字形实测宽产出（同源公式）。

/// 读取 4 字节大端无符号整数（辅助解析 PNG/JPEG 头）。
fn be_u32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// 从本地图片文件头读取固有尺寸 (w, h)（不整图解码，快）。
/// 仅解析常见格式；失败返回 None，渲染回退到固定高度。
pub fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    image_dimensions_bytes(&std::fs::read(path).ok()?)
}

/// 从图片字节头读取固有尺寸（不整图解码）。支持 PNG/JPEG/GIF/BMP。
///
/// 所有格式都先做完整长度与签名校验（PNG 还校验完整 33 字节 IHDR 块的长度与类型），
/// 任何截断/伪造输入都必须安全返回 `None`，不得越界 panic。
pub fn image_dimensions_bytes(d: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8 字节完整签名 + 完整 33 字节 IHDR 块
    //（8 sig + 4 len + 4 type + 13 data + 4 crc = 33）。
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if d.len() >= 33 && d.starts_with(&PNG_SIG) {
        // IHDR 固定为第一个块：长度 13、类型 "IHDR"。
        let chunk_len = be_u32(d, 8)?;
        if chunk_len != 13 || d.get(12..16) != Some(b"IHDR".as_slice()) {
            return None;
        }
        return Some((be_u32(d, 16)?, be_u32(d, 20)?));
    }
    // JPEG: FF D8 FF 开头 + 顺序扫描段（找 SOF0..SOF3，长度/边界均校验）
    if d.len() >= 3 && d[0] == 0xFF && d[1] == 0xD8 && d[2] == 0xFF {
        let mut i = 2usize;
        while i + 1 < d.len() {
            if d[i] != 0xFF {
                i += 1;
                continue;
            }
            // 跳过连续填充的 0xFF，定位真实 marker 字节。
            let mut mpos = i + 1;
            while mpos < d.len() && d[mpos] == 0xFF {
                mpos += 1;
            }
            let Some(&marker) = d.get(mpos) else {
                break;
            };
            // standalone markers（无长度字段）
            if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
                i = mpos + 1;
                continue;
            }
            let Some(lb) = d.get(mpos + 1..mpos + 3) else {
                break;
            };
            let seg_len = u16::from_be_bytes([lb[0], lb[1]]) as usize;
            // 段长至少含自身 2 字节；段尾必须在输入内（截断段一律拒绝）。
            if seg_len < 2 {
                break;
            }
            let seg_end = mpos + 1 + seg_len;
            if seg_end > d.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC3) {
                // SOF 段需容下：2 长度 + 1 精度 + 2 高 + 2 宽。
                if seg_len < 7 {
                    break;
                }
                let Some(fields) = d.get(mpos + 4..mpos + 8) else {
                    break;
                };
                let h = u16::from_be_bytes([fields[0], fields[1]]) as u32;
                let w = u16::from_be_bytes([fields[2], fields[3]]) as u32;
                return Some((w, h));
            }
            i = seg_end;
        }
        return None;
    }
    // GIF: 完整 6 字节签名 "GIF87a"/"GIF89a" + 逻辑屏幕宽高（小端，各 2 字节）
    if d.len() >= 10 && (d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a")) {
        return Some((
            u16::from_le_bytes([d[6], d[7]]) as u32,
            u16::from_le_bytes([d[8], d[9]]) as u32,
        ));
    }
    // BMP: "BM" + 14 字节文件头 + DIB 头宽高偏移（需至少 26 字节，有符号小端）
    if d.len() >= 26 && d.starts_with(b"BM") {
        let w = i32::from_le_bytes([d[18], d[19], d[20], d[21]]);
        let h = i32::from_le_bytes([d[22], d[23], d[24], d[25]]);
        if w > 0 {
            return Some((w as u32, h.unsigned_abs()));
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        // 完整 33 字节 IHDR：8 sig + 4 len + 4 type + 13 data + 4 crc。
        let mut v = vec![0u8; 33];
        v[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        v[8..12].copy_from_slice(&13u32.to_be_bytes());
        v[12..16].copy_from_slice(b"IHDR");
        v[16..20].copy_from_slice(&w.to_be_bytes());
        v[20..24].copy_from_slice(&h.to_be_bytes());
        // 位深 8 / 色型 2 (RGB) / 压缩 0 / 滤波 0 / 隔行 0；CRC 槽位（29..33）置零。
        v[24..29].copy_from_slice(&[8, 2, 0, 0, 0]);
        v
    }

    fn gif(sig: &[u8], w: u16, h: u16) -> Vec<u8> {
        let mut v = Vec::with_capacity(13);
        v.extend_from_slice(sig);
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        v.extend_from_slice(&[0u8; 3]);
        v
    }

    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        // FF D8 + APP0? 直接 SOF0：FF C0，段长 11 = 2 + 1 + 2 + 2 + 1 + 3*1
        let mut v = Vec::new();
        v.extend_from_slice(&[0xFF, 0xD8]);
        v.extend_from_slice(&[0xFF, 0xC0]);
        v.extend_from_slice(&11u16.to_be_bytes());
        v.push(8); // precision
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        // 1 个分量：Nf=1 + 3 字节分量定义，使总长 = 段声明长度 11 的完整段。
        v.extend_from_slice(&[1, 1, 0x11, 0]);
        v
    }

    fn bmp(w: i32, h: i32) -> Vec<u8> {
        let mut v = vec![0u8; 54];
        v[0] = b'B';
        v[1] = b'M';
        v[14..18].copy_from_slice(&40i32.to_le_bytes()); // DIB 头大小
        v[18..22].copy_from_slice(&w.to_le_bytes());
        v[22..26].copy_from_slice(&h.to_le_bytes());
        v
    }

    #[test]
    fn image_dimensions_valid_headers() {
        let cases: Vec<(&str, Vec<u8>, (u32, u32))> = vec![
            ("png", png(640, 480), (640, 480)),
            ("gif87a", gif(b"GIF87a", 320, 200), (320, 200)),
            ("gif89a", gif(b"GIF89a", 16, 9), (16, 9)),
            ("jpeg", jpeg(800, 600), (800, 600)),
            ("bmp", bmp(1024, 768), (1024, 768)),
            ("bmp_top_down", bmp(64, -32), (64, 32)),
        ];
        for (name, bytes, want) in cases {
            assert_eq!(image_dimensions_bytes(&bytes), Some(want), "{name}");
        }
    }

    #[test]
    fn image_dimensions_rejects_bad_signatures_and_headers() {
        // PNG: 仅 4 字节签名 / 缺 IHDR / 块长非 13 都拒绝。
        let mut bad = png(10, 20);
        bad[7] ^= 0xFF;
        assert_eq!(image_dimensions_bytes(&bad), None, "png 签名末字节错");
        let mut bad = png(10, 20);
        bad[12..16].copy_from_slice(b"IDAT");
        assert_eq!(image_dimensions_bytes(&bad), None, "png 非 IHDR");
        let mut bad = png(10, 20);
        bad[8..12].copy_from_slice(&12u32.to_be_bytes());
        assert_eq!(image_dimensions_bytes(&bad), None, "png IHDR 长度错");
        assert_eq!(
            image_dimensions_bytes(&[0x89, b'P', b'N', b'G', 0, 0, 0, 0, 0, 0, 0, 0, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0, 1]),
            None,
            "png 块长 0 拒绝"
        );

        // GIF: 只有 GIF8 前缀 / 非法版本号都不算。
        let mut bad = gif(b"GIF88a", 1, 1);
        assert_eq!(image_dimensions_bytes(&bad), None, "gif 非法版本");
        bad = b"GIF8".to_vec();
        assert_eq!(image_dimensions_bytes(&bad), None, "gif 仅 4 字节前缀");

        // JPEG: 完整签名但段被截断 / 段长非法拒绝。
        let mut bad = jpeg(10, 20);
        bad.truncate(bad.len() - 1);
        assert_eq!(image_dimensions_bytes(&bad), None, "jpeg SOF 段截断");
        let mut bad = jpeg(10, 20);
        bad[4..6].copy_from_slice(&1u16.to_be_bytes());
        assert_eq!(image_dimensions_bytes(&bad), None, "jpeg 段长 <2");

        // BMP: 宽度 <=0 拒绝。
        assert_eq!(image_dimensions_bytes(&bmp(0, 10)), None);
        assert_eq!(image_dimensions_bytes(&bmp(-4, 10)), None);
    }

    /// 截断防御（表驱动）：每种格式的有效头部按各自实际长度逐前缀（0..=len）
    /// 截断都不得 panic；PNG 任意 <33 字节前缀（含 24 字节旧头）必须返回 None。
    #[test]
    fn image_dimensions_truncated_prefixes_never_panic() {
        let samples: Vec<(&str, Vec<u8>)> = vec![
            ("png", png(1, 2)),
            ("gif", gif(b"GIF89a", 3, 4)),
            ("jpeg", jpeg(5, 6)),
            ("bmp", bmp(7, 8)),
        ];
        for (name, bytes) in samples {
            for n in 0..=bytes.len() {
                let r = std::panic::catch_unwind(|| image_dimensions_bytes(&bytes[..n]));
                assert!(r.is_ok(), "{name} 截断长度 {n} 不得 panic");
                if name == "png" && n < 33 {
                    assert_eq!(
                        image_dimensions_bytes(&bytes[..n]),
                        None,
                        "{name} 截断长度 {n} 应返回 None（须完整 33B IHDR）"
                    );
                }
            }
        }
        assert_eq!(image_dimensions_bytes(&png(1, 2)), Some((1, 2)));
    }
}
