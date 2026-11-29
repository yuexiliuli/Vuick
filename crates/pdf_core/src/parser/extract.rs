//! 打开 / 文本 / 图片抽取簇：`page_dims`（测试入口）+ 单页文本层（[`extract_page_text`]）+
//! 光栅图片盒与像素（[`extract_page_images`] / [`extract_image_pixels`]）。
//!
//! 跨簇可见性（模块重组）：`extract_page_text` 被根 `run`（Text）与 `search`（分片检索）调用、
//! `extract_page_images` / `extract_image_pixels` 被根 `run` 调用 → 三者升 `pub(crate)`。

use anyhow::Result;
use pdfium_render::prelude::*;

use super::{
    CharBox, DocId, PageText, PageTextCache, PdfImageBox, PdfImagePixels, PdfTextChar, PdfWorker,
    resolve_char_box, rotate_box_quarters, rotate_origin_quarters,
};

/// 打开文档并取每页 (宽, 高)（PDF 点单位）。dll 路径自动定位（进程级缓存）。
/// 用进程级单例工作线程完成，避免二次绑定 pdfium。
/// 解析出的文档会留在工作线程的文档表里（用于测试；生产走 [`PdfWorker::open_and_dims`]）。
#[allow(dead_code)]
pub fn page_dims(bytes: &[u8]) -> Result<Vec<(f32, f32)>> {
    let (_worker, _doc_id, dims) = PdfWorker::open_and_dims(bytes.to_vec())?;
    Ok(dims)
}

fn char_box_from_rect(r: PdfRect) -> CharBox {
    CharBox {
        left: r.left().value,
        bottom: r.bottom().value,
        right: r.right().value,
        top: r.top().value,
    }
}

/// 页 /Rotate quarter（0..=3，顺时针 90° 步数）。pdfium-render 高层的
/// `PdfPageRenderRotation::as_pdfium()` 是 `pub(crate)`（跨 crate 不可用），故就地 match；
/// 读取失败（`FPDFPage_GetRotation` 异常）按 0。
fn page_rotation_quarters(page: &PdfPage<'_>) -> u8 {
    use PdfPageRenderRotation as R;
    match page.rotation() {
        Ok(R::None) => 0,
        Ok(R::Degrees90) => 1,
        Ok(R::Degrees180) => 2,
        Ok(R::Degrees270) => 3,
        _ => 0,
    }
}

/// 守门计数：`extract_page_text` 实际执行 pdfium 页文本抽取（LoadPage + Text_LoadPage +
/// 每字符盒 FFI）的次数。仅 `cfg(test)`（生产零成本）；守门测试断言「同文档同查询第二次
/// 复用 worker 侧页文本缓存、零重抽取」：快照前后 delta == 0（撤掉缓存回到「每查询每页
/// 各抽一次」→ delta == 页数 > 0 → 红）。
#[cfg(test)]
static EXTRACT_PAGE_TEXT_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 读 [`EXTRACT_PAGE_TEXT_CALLS`]（守门测试探针）。
#[cfg(test)]
pub(crate) fn extract_page_text_calls() -> u64 {
    EXTRACT_PAGE_TEXT_CALLS.load(std::sync::atomic::Ordering::Relaxed)
}

/// 取页文本：先查 worker 侧页文本缓存（命中零重提取直接复用），未中则 [`extract_page_text`]
/// 抽取并回填缓存。search 与 Text 预取共用同一池（双向暖心：预取暖搜索、搜索暖预取）。
/// 页/文档不存在 → `None`（与 [`extract_page_text`] 语义一致；`None` 不入缓存）。
pub(crate) fn cached_page_text(
    cache: &mut PageTextCache,
    doc: &PdfDocument<'_>,
    doc_id: DocId,
    page_index: usize,
) -> Option<PageText> {
    if let Some(t) = cache.get(doc_id, page_index) {
        return Some(t.clone());
    }
    let text = extract_page_text(doc, page_index)?;
    cache.insert(doc_id, page_index, text.clone());
    Some(text)
}

/// 在工作线程内：抽取单页的完整文本层（Unicode + 每字符包围盒）。
///
/// - 用 [`PdfPageText::chars`](PdfPageText) 遍历 pdfium 文本索引顺序（≈文档内定义顺序，
///   复制时按此拼接，与视觉阅读顺序在复杂排版下可能略有出入——见 pdfium 文档说明）。
/// - 每字符取 `tight_bounds`（`FPDFText_GetCharBox`），退化时按 [`resolve_char_box`]
///   回退 `loose_bounds`（`FPDFText_GetLooseCharBox`）并标记 `synthetic`。
/// - 字符盒/原点位于**未旋转内容空间**（pdfium 文本坐标不随 /Rotate 翻转）；按页
///   /Rotate quarter 经 [`rotate_box_quarters`] 烘焙到**旋转后显示空间**（先夹内容页界、
///   烘焙、防御再夹显示页界）。0° 路径恒等、与旧实现逐字节一致。
/// - `PageText.width/height` = 旋转后显示尺寸（`FPDF_GetPageWidthF/HeightF`）；
///   `rotation_quarters` = 烘焙采用的 quarter（下游据此换行轴）。
/// - 页面无文本（扫描件）返回 `Some(PageText { chars: [] })`；页/文档不存在返回 `None`。
pub(crate) fn extract_page_text(doc: &PdfDocument<'_>, page_index: usize) -> Option<PageText> {
    #[cfg(test)]
    EXTRACT_PAGE_TEXT_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let page = doc.pages().get(page_index as i32).ok()?;
    // 显示（旋转后）尺寸：`FPDF_GetPageWidthF/HeightF` 已按 /Rotate 折算（与 view dims 同源）。
    let d_w = page.width().value;
    let d_h = page.height().value;
    // /Rotate quarter（0..=3，顺时针 90° 步数）：文本盒在未旋转内容空间，烘焙需 rot。
    let rot = page_rotation_quarters(&page);
    // 未旋转内容尺寸：rot 奇 = 显示尺寸宽高互换（90/270 换轴）。
    let (usr_w, usr_h) = if rot % 2 == 1 { (d_h, d_w) } else { (d_w, d_h) };
    let text = page.text().ok()?;
    let mut chars = Vec::with_capacity(text.len().max(0) as usize);
    let mut synthetic_count = 0usize;
    for c in text.chars().iter() {
        let tight = c.tight_bounds().ok().map(char_box_from_rect);
        let loose = c.loose_bounds().ok().map(char_box_from_rect);
        let (mut b, synthetic) = resolve_char_box(tight, loose);
        if synthetic {
            synthetic_count += 1;
        }
        // 基线原点（未旋转内容空间 PDF 点；失败为 0，仅影响基线校验不参与命中测试）
        let (origin_x, origin_y) = c
            .origin()
            .map(|o| (o.0.value, o.1.value))
            .unwrap_or((0.0, 0.0));
        // ① 先夹到「未旋转内容空间」页界（0° 时 usr==显示、与既有 clamp 逐字节一致；
        //    rot≠0 直接夹显示尺寸是错界——字符盒/原点坐标在内容空间）。
        b.left = b.left.clamp(0.0, usr_w);
        b.right = b.right.clamp(0.0, usr_w);
        b.bottom = b.bottom.clamp(0.0, usr_h);
        b.top = b.top.clamp(0.0, usr_h);
        // ② 按旋转表烘焙到显示空间（rot==0 恒等；结果本来就已夹内容界）。
        let (l, bt, r, tp) = rotate_box_quarters(b.left, b.bottom, b.right, b.top, rot, d_w, d_h);
        let (ox, oy) = rotate_origin_quarters(origin_x, origin_y, rot, d_w, d_h);
        // ③ 防御性再夹到显示页界（rot==0 时 new==b，二次夹=无操作，零回归）。
        chars.push(PdfTextChar {
            ch: c.unicode_char().unwrap_or('\u{FFFD}'),
            left: l.clamp(0.0, d_w),
            right: r.clamp(0.0, d_w),
            bottom: bt.clamp(0.0, d_h),
            top: tp.clamp(0.0, d_h),
            synthetic,
            origin_x: ox,
            origin_y: oy,
        });
    }
    Some(PageText {
        page_index,
        width: d_w,
        height: d_h,
        chars,
        synthetic_count,
        rotation_quarters: rot,
    })
}

/// 在工作线程内：抽取单页全部 **raster Image 对象**的包围盒与自然分辨率（懒加载，
/// 仅在点击/右键命中图片时调用）。只收集类型为 [`PdfPageObjectType::Image`] 的对象
/// （路径/文本/表单/未支持对象跳过）；页或文档不存在 → `None`，页无图片 → `Some([])`。
/// 盒按 pdfium 对象顺序排列，`obj_index` 即 `objects().iter()` 的下标（`objects().get`
/// 取回后再 `as_image_object()` 即原图），供命中测试与「复制图片」取像素回指。
///
/// 坐标与 [`extract_page_text`] 同一烘焙口径：对象盒位于**未旋转内容空间**，按页
/// /Rotate quarter 经 [`rotate_box_quarters`] 烘焙到**旋转后显示空间**（0° 恒等、零回归）。
pub(crate) fn extract_page_images(
    doc: &PdfDocument<'_>,
    page_index: usize,
) -> Option<Vec<PdfImageBox>> {
    let page = doc.pages().get(page_index as i32).ok()?;
    // 显示（旋转后）尺寸 + /Rotate quarter（同 [`extract_page_text`]）。
    let d_w = page.width().value;
    let d_h = page.height().value;
    let rot = page_rotation_quarters(&page);
    let (usr_w, usr_h) = if rot % 2 == 1 { (d_h, d_w) } else { (d_w, d_h) };
    let mut images = Vec::new();
    for (idx, obj) in page.objects().iter().enumerate() {
        if obj.object_type() != PdfPageObjectType::Image {
            continue;
        }
        let Some(img) = obj.as_image_object() else {
            continue;
        };
        let Ok(bounds) = obj.bounds() else {
            continue;
        };
        let rect = bounds.to_rect();
        // 自然分辨率取对象内嵌尺寸（失败按 0 → 命中/取数层跳过该盒）。
        let natural_w = img.width().map(|v| v.max(0) as u32).unwrap_or(0);
        let natural_h = img.height().map(|v| v.max(0) as u32).unwrap_or(0);
        let mut b = PdfImageBox {
            page_index,
            obj_index: idx,
            x0: rect.left().value,
            y0: rect.bottom().value,
            x1: rect.right().value,
            y1: rect.top().value,
            natural_w,
            natural_h,
        };
        // ① 先夹到未旋转内容空间页界（0° 时 usr==显示，与既有 clamp 一致）。
        b.x0 = b.x0.clamp(0.0, usr_w);
        b.x1 = b.x1.clamp(0.0, usr_w);
        b.y0 = b.y0.clamp(0.0, usr_h);
        b.y1 = b.y1.clamp(0.0, usr_h);
        // ② 按 /Rotate 烘焙到显示空间（rot==0 恒等）。
        let (x0, y0, x1, y1) = rotate_box_quarters(b.x0, b.y0, b.x1, b.y1, rot, d_w, d_h);
        // ③ 防御再夹显示页界并丢弃退化盒（空/越界不可命中，取数也不可靠）。
        b.x0 = x0.clamp(0.0, d_w);
        b.x1 = x1.clamp(0.0, d_w);
        b.y0 = y0.clamp(0.0, d_h);
        b.y1 = y1.clamp(0.0, d_h);
        if b.valid() && b.natural_w > 0 && b.natural_h > 0 {
            images.push(b);
        }
    }
    Some(images)
}

/// 在工作线程内：按给定 `req_w × req_h`（= 图片自然分辨率）取回某图片对象的
/// **processed** 位图（应用滤镜 / 图像掩码 / 对象变换，`get_processed_bitmap_with_size`），
/// 归一化为紧凑 **BGRA**（`w*h*4`，无 stride；RGBA→BGRA 交换一次）。灰度位图自动
/// 扩三通道 + 不透明。对象下标失效 / 文档页不存在 / 位图尺寸异常 → `None`。
pub(crate) fn extract_image_pixels(
    doc: &PdfDocument<'_>,
    page_index: usize,
    obj_index: usize,
    req_w: u32,
    req_h: u32,
) -> Option<PdfImagePixels> {
    let page = doc.pages().get(page_index as i32).ok()?;
    let obj = page.objects().get(obj_index).ok()?;
    let img = obj.as_image_object()?;
    // 目标尺寸夹到 i32 正整数域（Pixels=i32；真正图片嵌入尺寸都在合理范围内，仅防病态）。
    let req_w = req_w.clamp(1, i32::MAX as u32);
    let req_h = req_h.clamp(1, i32::MAX as u32);
    // 面积闸（安全护栏，双点之一）：复制大图默认按自然分辨率语义**原样**（节奏稳定，
    // 见下方 1:1 稳定性注释），仅病理性天文尺寸按比例缩到预算内（防 req_w×req_h×4 字节
    // 分配撑爆内存）；正常 A4/大图复制路径尺寸稳定不受影响。口径与 layout::pixel_area_ok 一致。
    let (req_w, req_h) = crate::pdf::layout::budget_clamped_dims(req_w, req_h)?;
    let w = req_w as i32;
    let h = req_h as i32;
    // —— 尺寸稳定性（2026-11-10，修复「复制图片」剪贴板 DIB 尺寸漂移）——
    // pdfium-render `get_processed_bitmap_with_size` 的缩放收敛 loop 对**首次**渲染会给出
    // 与请求差 ±1 行/列的位图（实证：请求 953×213 → 首次 953×212、第二次及以后 953×213，
    // 且短者为长者的行前缀、字节恒等）。「复制图片」按自然分辨率语义：首渲尺寸 ≠ 请求时
    // **重渲一次取稳定尺寸**，保证同参数多次 request_image_pixels 结果完全一致（尺寸与内容）。
    let mut bmp = img
        .get_processed_bitmap_with_size(doc, w, h)
        .ok()?;
    if (bmp.width() != w || bmp.height() != h)
        && let Ok(b2) = img.get_processed_bitmap_with_size(doc, w, h)
    {
        bmp = b2;
    }
    let bw = bmp.width();
    let bh = bmp.height();
    if bw <= 0 || bh <= 0 {
        return None;
    }
    let (bw, bh) = (bw as u32, bh as u32);
    // 面积闸兜底（双点之二）：实际渲染尺寸（±1 漂移后）仍须在预算内，防 `with_capacity`
    // 天文分配；用「+1 行松弛」变体——恰打满预算的合法大图（4000×3000=12M）双渲 +1 行
    // 不被误伤（精确闸 <见上一改动> 会拒 4000×3001，属评审 NIT#2 修正）；saturating 防环绕。
    if !crate::pdf::layout::pixel_area_ok_with_row_slack(bw, bh) {
        return None;
    }
    // `as_rgba_bytes()` 归一化为紧凑 RGBA；Gray 格式返回原始单通道字节（`w*h`）。
    let rgba = bmp.as_rgba_bytes();
    let px_count = (bw as usize).saturating_mul(bh as usize);
    let mut bgra = Vec::with_capacity(px_count.saturating_mul(4));
    if rgba.len() == px_count * 4 {
        // RGBA → BGRA：交换 R/B 一次（退化为逐 4 字节 flat_map，零分配）。
        bgra.extend(
            rgba.chunks_exact(4)
                .flat_map(|px| [px[2], px[1], px[0], px[3]]),
        );
    } else if rgba.len() == px_count {
        // 灰度：单字节 → 三通道同值 + 不透明（DIB 32bpp 必需）。
        bgra.reserve(rgba.len() * 4);
        for &g in &rgba {
            bgra.extend_from_slice(&[g, g, g, 255]);
        }
    } else {
        return None;
    }
    // 定稿尺寸：重渲后应 = 请求；防御性兜底——仍差 ≤1 则裁/补到请求尺寸（短 = 复制末行、
    // 长 = 截尾），绝不把 pdfium 漂移尺寸外泄；差 ≥2 视为真实内容差，用实际尺寸并保持自洽。
    let (rw, rh) = (w as u32, h as u32);
    // 宽漂移不可 flat 截断：bgra 按 bw 行跨距铺布，若 bw≠rw 而强行截到 rw 宽，
    // 逐行解读会错位斜切损坏图。仅宽相等且高 ±1 才归一化到请求尺寸；
    // 宽漂移则用实际 (bw,bh) 自洽（行跨距与实际宽度一致）。
    let within = bw == rw && (bh as i64 - rh as i64).abs() <= 1;
    let (out_w, out_h) = if within { (rw, rh) } else { (bw, bh) };
    let want = (out_w as usize) * (out_h as usize) * 4;
    if bgra.len() > want {
        bgra.truncate(want);
    } else if bgra.len() < want {
        // 短 ≤1 行：复制最后一条真实行补到尾（确定性填充，保持 bgra 与 out 尺寸自洽）。
        let row = (out_w as usize) * 4;
        let last_row = bgra
            .get(bgra.len().saturating_sub(row)..)
            .unwrap_or_default()
            .to_vec();
        let fill = if last_row.is_empty() {
            vec![0xff; row]
        } else {
            last_row
        };
        while bgra.len() + fill.len() <= want {
            bgra.extend_from_slice(&fill);
        }
        bgra.resize(want, 0xff);
    }
    Some(PdfImagePixels {
        bgra,
        width: out_w,
        height: out_h,
    })
}
