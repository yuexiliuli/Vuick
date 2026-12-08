    use super::*;

    /// **A-P2-2（瓦片记账按 bpp）**：`TileSlot::bytes()` 对 R8 luma 瓦片按 1BPP 记账、
    /// BGRA 瓦片按 4BPP——字节账本与动态预算（`nominal_per_tile` 同源 bpp）一致，
    /// 「字节 /4 而预算仍按 4BPP 估」的 4× 预算语义错误被钉死。
    #[test]
    fn ap2_tile_slot_bytes_accounts_luma_bpp() {
        let luma_img =
            crate::pdf::render_image_from_luma(vec![0u8; 64 * 64], 64, 64).expect("luma 位图");
        let ts = crate::pdf::layout::TileSlot { image: luma_img, x0: 0, y0: 0, w: 64, h: 64 };
        assert_eq!(ts.bytes(), 64 * 64 * 1, "R8 瓦片记账应为 1BPP（BGRA 的 1/4）");
        assert!(ts.image.is_luma(0), "R8 瓦片 RenderImage 应判为 luma");

        let bgra_img = crate::pdf::render_image_from_bgra(vec![0u8; 64 * 64 * 4], 64, 64)
            .expect("BGRA 位图");
        let ts2 = crate::pdf::layout::TileSlot { image: bgra_img, x0: 0, y0: 0, w: 64, h: 64 };
        assert_eq!(ts2.bytes(), 64 * 64 * 4, "BGRA 瓦片记账应为 4BPP");
        assert!(!ts2.image.is_luma(0), "BGRA 瓦片 RenderImage 不应判为 luma");
    }

    #[test]
    fn parses_all_test_pdfs_and_reads_dims() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        for p in test_pdf_paths() {
            assert!(p.exists(), "测试 PDF 应存在: {}", p.display());
            let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
            let t0 = std::time::Instant::now();
            let dims = parser::page_dims(&bytes).expect("解析 PDF 应成功");
            let elapsed = t0.elapsed();
            assert!(
                elapsed < std::time::Duration::from_secs(15),
                "{} 结构解析过慢：{elapsed:?}（{} 页）",
                p.display(),
                dims.len()
            );
            assert!(!dims.is_empty(), "{} 应有页", p.display());
            for (w, h) in &dims {
                assert!(*w > 0.0 && *h > 0.0, "{} 页尺寸应为正: {w}x{h}", p.display());
            }
        }
    }

    #[test]
    fn extracts_outline_from_pdf_bookmarks() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // 目录提取冒烟测试：真实 PDF 能安全打开，outline 返回合法结构（可空）。
        // 注：本 dll 无法解析含 ObjStm（压缩对象流）的 PDF（如 pdfium-render 官方
        // test-toc.pdf 报 FormatError），故不依赖固定书签资产；有书签时校验字段正确性。
        for p in test_pdf_paths() {
            let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
            let (_worker, _doc_id, dims, outlines) =
                PdfWorker::open_and_dims_full(bytes).expect("打开 worker 应成功");
            assert!(!dims.is_empty(), "应有页");
            for e in &outlines {
                if e.page_index != usize::MAX {
                    assert!(
                        e.page_index < dims.len(),
                        "书签页码越界：{} p{}",
                        e.title,
                        e.page_index
                    );
                }
            }
        }
        // 纯逻辑：outline 条目字段一致性（标题非空、层级有限）
        let entries = [crate::pdf::PdfOutlineEntry {
                title: "章节一".into(),
                level: 0,
                page_index: 0,
            },
            crate::pdf::PdfOutlineEntry {
                title: "子节".into(),
                level: 1,
                page_index: 1,
            }];
        assert!(entries.iter().all(|e| !e.title.trim().is_empty() && e.level <= 6));
    }

    #[test]
    fn worker_renders_single_page_to_bgra() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let rx = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到渲染结果")
            .expect("渲染应成功");
        assert!(res.width > 0 && res.height > 0, "应有正尺寸");
        assert_eq!(
            res.bgra.len(),
            (res.width as usize) * (res.height as usize) * 4,
            "压缩 BGRA 应为纯 w*h*4 字节（无 stride 填充）"
        );
    }

    /// 瓦片渲染与整页渲染逐像素互洽：把网格的全部瓦片缝回整页位图，与直接整页渲染
    /// 对比，每通道平均漂移 <5/255（沿用 pdfium-render 官方 set_origin 条带拼接测试的
    /// 判据）。同时验证单瓦片尺寸恒 ~TILE_SIZE、内存不随页面积爆炸（单瓦片 ≪ 整页）。
    #[test]
    fn tiles_stitch_back_to_full_page_render() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let (pw, ph) = dims[0];
        let scale = 1.0f32;
        let bmp = layout::page_bitmap_size((pw, ph), scale);
        // 首页须大到切成 2×2 瓦片（否则退化为单瓦片整页，跳过拼缝验证）
        assert!(bmp.0 > 512 && bmp.1 > 512, "测试 PDF 首页应足够大: {bmp:?}");
        let (rows, cols) = layout::tile_grid(bmp, config::pdf::TILE_SIZE);

        // 整页基准
        let rx_full = worker.request_render(doc_id, RenderRequest { page: 0, scale }, 0, 0);
        let full = rx_full
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("应收到整页")
            .expect("整页渲染应成功");
        assert_eq!(
            (full.width, full.height),
            bmp,
            "整页尺寸应与瓦片同宗（同 scale 同取整）"
        );

        // 逐格瓦片 + 缝回整页缓冲
        let mut stitched = vec![0xffu8; (bmp.0 as usize) * (bmp.1 as usize) * 4];
        for row in 0..rows {
            for col in 0..cols {
                let rx_t = worker.request_tile(
                    doc_id,
                    crate::pdf::TileRequest {
                        page: 0,
                        scale,
                        tile_size: config::pdf::TILE_SIZE,
                        row,
                        col,
                    },
                    0, // L2.2 enqueue-gen（常规测试路径 = 0，无导航世代）
                    0, // Z2 enqueue-zoom（常规测试路径 = 0，无缩放世代）
                );
                let tile = rx_t
                    .recv_timeout(std::time::Duration::from_secs(60))
                    .expect("应收到瓦片")
                    .expect("瓦片渲染应成功");
                assert_eq!((tile.row, tile.col), (row, col), "瓦片回传格号应与请求一致");
                assert_eq!(
                    (tile.full_w, tile.full_h),
                    bmp,
                    "瓦片应携带与请求同宗的整页尺寸"
                );
                assert_eq!(
                    tile.bgra.len(),
                    (tile.w as usize) * (tile.h as usize) * 4,
                    "瓦片像素应紧凑 w*h*4"
                );
                // 单瓦片面积恒 ≤ (TILE_SIZE + 2×TILE_BLEED)²：内存不随页面积/缩放爆炸
                //（真实收益是「只驻留视口可见的几片」，而非单瓦片小于整页）。
                let max_tile_edge =
                    config::pdf::TILE_SIZE + 2 * config::pdf::TILE_BLEED;
                assert!(
                    tile.w <= max_tile_edge && tile.h <= max_tile_edge,
                    "瓦片应被 TILE_SIZE+出血 封顶：{}x{} ≤ {}",
                    tile.w,
                    tile.h,
                    max_tile_edge
                );
                for y in 0..tile.h as usize {
                    let src = &tile.bgra[y * tile.w as usize * 4..(y + 1) * tile.w as usize * 4];
                    let dst_off =
                        ((tile.y0 as usize) + y) * bmp.0 as usize * 4 + (tile.x0 as usize) * 4;
                    stitched[dst_off..dst_off + src.len()].copy_from_slice(src);
                }
            }
        }

        // 逐像素漂移（缝合 vs 整页），判据与 pdfium-render 官方条带拼接测试一致
        let mut sums = [0u64; 4];
        let px_count = (bmp.0 as usize) * (bmp.1 as usize);
        for px in 0..px_count {
            for ch in 0..4 {
                let a = stitched[px * 4 + ch] as i64;
                let b = full.bgra[px * 4 + ch] as i64;
                sums[ch] += a.abs_diff(b) as u64;
            }
        }
        let n = px_count as f64;
        let max_drift = (0..4)
            .map(|ch| sums[ch] as f64 / n)
            .fold(0.0_f64, f64::max);
        assert!(
            max_drift < 5.0,
            "缝合瓦片 vs 整页渲染的平均每通道漂移 {max_drift:.3}/255 超过容差"
        );
    }

    #[test]
    fn worker_renders_thumbnail_at_low_resolution() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // L0 缩略图：应远小于全尺寸位图，且宽度与 THUMB_WIDTH 推导一致（低成本占位层）
        let p = test_pdf_paths()[0].clone();
        assert!(p.exists(), "测试 PDF 应存在: {}", p.display());
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let rx_thumb = worker.request_thumb(doc_id, 0, 0, 0);
        let thumb = rx_thumb
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到缩略图")
            .expect("缩略图渲染应成功");
        let rx_full = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let full = rx_full
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到全尺寸")
            .expect("全尺寸渲染应成功");
        assert!(
            thumb.bgra.len() < full.bgra.len(),
            "缩略图字节数应远小于全尺寸：{} < {}",
            thumb.bgra.len(),
            full.bgra.len()
        );
        let pt_w = dims[0].0;
        let expect_w = ((config::pdf::THUMB_WIDTH / pt_w.max(1.0))
            .clamp(0.1, 1.0)
            * pt_w)
            .ceil() as u32; // ceil(pw * scale)，与 render_page 的 ceil 一致
        assert_eq!(
            thumb.width, expect_w,
            "缩略图宽应与 THUMB_WIDTH 推导一致：实际 {} 期望 {}",
            thumb.width, expect_w
        );
    }

    #[test]
    fn worker_renders_mid_at_mid_resolution() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // L0.5 中清页：宽度应按 MID_WIDTH 推导，体积介于缩略图与全清之间（拖动清晰度主力）
        let p = test_pdf_paths()[0].clone();
        assert!(p.exists(), "测试 PDF 应存在: {}", p.display());
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let rx_mid = worker.request_mid(doc_id, 0, 1.0, 0, 0);
        let mid = rx_mid
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到中清页")
            .expect("中清页渲染应成功");
        let rx_full = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let full = rx_full
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到全清")
            .expect("全清渲染应成功");
        let rx_thumb = worker.request_thumb(doc_id, 0, 0, 0);
        let thumb = rx_thumb
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到缩略图")
            .expect("缩略图渲染应成功");
        let pt_w = dims[0].0;
        let expect_w = ((config::pdf::MID_WIDTH / pt_w.max(1.0))
            .clamp(0.1, 1.0)
            * pt_w)
            .ceil() as u32; // ceil(pw * scale)，与 render_page 一致
        assert_eq!(
            mid.width, expect_w,
            "中清页宽应与 MID_WIDTH 推导一致：实际 {} 期望 {}",
            mid.width, expect_w
        );
        assert!(
            mid.bgra.len() > thumb.bgra.len() && mid.bgra.len() < full.bgra.len(),
            "中清体积应介于缩略图与全清之间：thumb {} < mid {} < full {}",
            thumb.bgra.len(),
            mid.bgra.len(),
            full.bgra.len()
        );
    }

    #[test]
    fn worker_renders_many_pages_individually() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // 长 PDF（target/pdf测试2.pdf，259 页文本型）：抽查首/中/末各一页
        // （模拟「滚动到哪渲染哪」）
        let p = test_pdf_paths()[1].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let dims = parser::page_dims(&bytes).expect("解析应成功");
        assert!(dims.len() >= 50, "长文档应有足够页数抽查首/中/末，实际={}", dims.len());
        let (worker, doc_id, _dims2) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        for idx in [0usize, dims.len() / 2, dims.len() - 1] {
            let rx = worker.request_render(doc_id, RenderRequest { page: idx, scale: 0.5 }, 0, 0);
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到渲染结果")
                .expect("渲染应成功");
            assert!(res.width > 0 && res.height > 0, "第 {idx} 页应渲染出位图");
            // 内容正确性：页面不应是空白/纯色（防 pdfium 静默渲染失败）
            let bgra = &res.bgra;
            let mut min_px = u8::MAX;
            let mut max_px = 0u8;
            for px in bgra.as_chunks::<4>().0 {
                let lum = (px[0] as u16 + px[1] as u16 + px[2] as u16) / 3;
                if (lum as u8) < min_px { min_px = lum as u8; }
                if (lum as u8) > max_px { max_px = lum as u8; }
            }
            assert!(
                max_px - min_px > 8,
                "第 {idx} 页渲染内容不应接近空白（亮度范围 {min_px}..{max_px}）"
            );
        }
    }

    #[test]
    fn bgra_roundtrips_to_render_image() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let rx = worker.request_render(doc_id, RenderRequest { page: 0, scale: 0.5 }, 0, 0);
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到渲染结果")
            .expect("渲染应成功");
        let img = render_image_from_bgra(res.bgra.clone(), res.width, res.height)
            .expect("BGRA 应能重建 RenderImage");
        assert!(img.frame_count() >= 1, "应至少 1 帧");
    }

    /// 文本层坐标映射回归（P1 核心验收）：字符盒必须命中渲染位图上的字形墨迹，
    /// 且 Y 朝向正确。若翻转方向写反 / 映射比例错，盒会落到空白处（无墨）或上下颠倒。
    #[test]
    fn text_boxes_align_with_rendered_glyphs() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let display_w = config::pdf::PAGE_WIDTH;

        // 找一张内容稠密页（≥40 个可测字符），避免封面/空白页样本量不足
        let max_scan = dims.len().min(10);
        let mut chosen: Option<(usize, PageText, (f32, f32), f32)> = None;
        for (page_idx, &page_pt) in dims.iter().enumerate().take(max_scan) {
            let rx_text = worker.request_text(doc_id, page_idx);
            let text = rx_text
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到文本")
                .expect("文本应成功");
            let usable = text
                .chars
                .iter()
                .filter(|c| !c.synthetic && !c.ch.is_whitespace())
                .count();
            if usable >= 40 {
                let scale = layout::render_scale(display_w, 1.0, page_pt.0);
                chosen = Some((page_idx, text, page_pt, scale));
                break;
            }
        }
        let (page_idx, text, page_pt, scale) =
            chosen.expect("应在测试 PDF 内找到内容稠密页（可测字符 ≥40）");
        let rx_img = worker.request_render(doc_id, RenderRequest { page: page_idx, scale }, 0, 0);
        let img = rx_img
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到渲染")
            .expect("渲染应成功");
        let disp_h = layout::display_height(page_pt, display_w);

        // 局部 px → 位图像素（位图被拉伸到 display_w × disp_h，故按比例换算）。
        // 注意 Y 翻转：c.top（pt 大）经映射后是**较小**的局部 y（靠上），c.bottom 是较大 y。
        let to_bmp = |v: f32, dim: u32, disp: f32| -> i32 { (v * dim as f32 / disp).round() as i32 };
        let boxes: Vec<(i32, i32, i32, i32)> = text
            .chars
            .iter()
            .filter(|c| !c.synthetic && !c.ch.is_whitespace())
            .filter_map(|c| {
                let (lx0, ly0) =
                    layout::pt_to_local(c.left, c.bottom, page_pt.0, page_pt.1, display_w, scale);
                let (lx1, ly1) =
                    layout::pt_to_local(c.right, c.top, page_pt.0, page_pt.1, display_w, scale);
                let (bx0, bx1) = (to_bmp(lx0, img.width, display_w), to_bmp(lx1, img.width, display_w));
                let (by_top, by_bottom) = (to_bmp(ly1, img.height, disp_h), to_bmp(ly0, img.height, disp_h));
                if bx1 - bx0 >= 1 && by_bottom - by_top >= 1 {
                    Some((
                        bx0.clamp(0, img.width as i32 - 1),
                        by_top.clamp(0, img.height as i32 - 1),
                        bx1.clamp(bx0 + 1, img.width as i32),
                        by_bottom.clamp(by_top + 1, img.height as i32),
                    ))
                } else {
                    None
                }
            })
            .collect();
        assert!(boxes.len() >= 30, "内容页应有足量可测字符盒，实际 {}", boxes.len());

        // 盒内有非近白像素 = 命中字形墨迹（bitmap 为 BGRA）
        let has_ink = |b: &(i32, i32, i32, i32)| -> bool {
            let (bx0, by0, bx1, by1) = *b;
            let w = img.width as usize;
            for byy in by0..by1 {
                for bxx in bx0..bx1 {
                    let o = (byy as usize * w + bxx as usize) * 4;
                    let lum = (img.bgra[o] as u16 + img.bgra[o + 1] as u16 + img.bgra[o + 2] as u16) / 3;
                    if lum < 240 {
                        return true;
                    }
                }
            }
            false
        };
        let ink_hits = boxes.iter().filter(|b| has_ink(b)).count();
        assert!(
            ink_hits >= boxes.len() * 7 / 10,
            "映射后的字符盒应命中字形墨迹: {ink_hits}/{}",
            boxes.len()
        );

        // Y 朝向（相对，页面内容不必铺满）：pt Y 最大（页顶）字符映射后应显示在
        // pt Y 最小（页底）字符**之上**。若翻转方向写反此断言必败。
        let pt_y_center = |c: &crate::pdf::PdfTextChar| -> f32 {
            let (_, ly0) =
                layout::pt_to_local(c.left, c.bottom, page_pt.0, page_pt.1, display_w, scale);
            let (_, ly1) =
                layout::pt_to_local(c.left, c.top, page_pt.0, page_pt.1, display_w, scale);
            (ly0 + ly1) / 2.0 * img.height as f32 / disp_h
        };
        let vis: Vec<&crate::pdf::PdfTextChar> = text.chars.iter().filter(|c| !c.synthetic).collect();
        let topmost = vis.iter().max_by(|a, b| a.top.total_cmp(&b.top)).copied().unwrap();
        let botmost = vis.iter().min_by(|a, b| a.bottom.total_cmp(&b.bottom)).copied().unwrap();
        let (top_cy, bot_cy) = (pt_y_center(topmost), pt_y_center(botmost));
        assert!(top_cy < bot_cy, "页顶字符应显示于页底字符之上: top_cy={top_cy} bot_cy={bot_cy}");
    }

    /// 同行基线对齐（P1 验收）：映射后同行字符的基线（`origin_y`）标准差 < 1px，
    /// 防止每字符盒高沿抖动导致选区高亮锯齿。
    #[test]
    fn mapped_line_baselines_stay_within_pixel_variance() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // 注：长 PDF fixture 已变更为 242 页**扫描件**（无文本层），故改在文本型
        // pdf测试.pdf 上选内容稠密页验证（动态挑页，防 fixture 换页号被戳穿）。
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let max_scan = dims.len().min(12);
        let mut chosen: Option<(usize, PageText)> = None;
        for idx in 0..max_scan {
            let rx = worker.request_text(doc_id, idx);
            let text = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到文本")
                .expect("文本应成功");
            let usable = text.chars.iter().filter(|c| !c.synthetic).count();
            if usable >= 40 {
                chosen = Some((idx, text));
                break;
            }
        }
        let (page_idx, text) =
            chosen.expect("应在文本型 PDF 内找到内容稠密页（可用字符 ≥40）");
        let page_pt = dims[page_idx];
        let display_w = config::pdf::PAGE_WIDTH;
        let scale = layout::render_scale(display_w, 1.0, page_pt.0);

        // 每字符映射后的基线局部 y（origin_y 为 PDF 点，经 pt_to_local 翻转）
        let mut ys: Vec<(i32, f32)> = text
            .chars
            .iter()
            .filter(|c| !c.synthetic)
            .filter_map(|c| {
                let (_, ly) = layout::pt_to_local(
                    c.origin_x,
                    c.origin_y,
                    page_pt.0,
                    page_pt.1,
                    display_w,
                    scale,
                );
                if ly.is_finite() {
                    Some(((ly / 3.0).round() as i32, ly))
                } else {
                    None
                }
            })
            .collect();
        assert!(ys.len() >= 40, "应有足量字符参与基线聚类，实际 {}", ys.len());
        ys.sort_by_key(|&(k, _)| k);

        // 按量化桶分组（≈同行），桶内基线标准差 < 1px
        let mut i = 0usize;
        let mut checked = 0usize;
        while i < ys.len() {
            let k = ys[i].0;
            let mut j = i;
            while j < ys.len() && ys[j].0 == k {
                j += 1;
            }
            let group = &ys[i..j];
            if group.len() >= 4 {
                let mean = group.iter().map(|g| g.1).sum::<f32>() / group.len() as f32;
                let var = group
                    .iter()
                    .map(|g| (g.1 - mean) * (g.1 - mean))
                    .sum::<f32>()
                    / group.len() as f32;
                assert!(
                    var.sqrt() < 1.0,
                    "同行映射后基线标准差应 <1px, 实际 {:.3} (桶 {k})",
                    var.sqrt()
                );
                checked += 1;
            }
            i = j;
        }
        assert!(checked >= 3, "应有至少 3 个可校验的行（桶），实际 {checked}");
    }

    /// P2 集成：真实 PDF 的一"行"（同一基线连续字符）应合并为单个高亮矩形，
    /// 该行复制文本应无内部换行、且首尾字符保留（启发式空格除外）。
    #[test]
    fn real_page_lines_merge_to_single_span_and_copy_keeps_chars() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let mut picked: Option<(usize, crate::pdf::PageText)> = None;
        for idx in 0..8 {
            let rx = worker.request_text(doc_id, idx);
            let text = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到文本")
                .expect("文本应成功");
            let usable = text
                .chars
                .iter()
                .filter(|c| !c.synthetic && c.right > c.left)
                .count();
            if usable >= 20 {
                picked = Some((idx, text));
                break;
            }
        }
        let (_page_idx, text) = picked.expect("应有内容页");
        let first = text
            .chars
            .iter()
            .position(|c| !c.synthetic && c.right > c.left)
            .expect("应存在字符");
        let base_y = text.chars[first].origin_y;
        // 同基线的连续字符（= 第一"行"）
        let run = text.chars[first..]
            .iter()
            .take_while(|c| !c.synthetic && (c.origin_y - base_y).abs() <= 1.5)
            .count();
        let line_hi = first + run - 1;
        let spans = layout::selection_spans_pt(&text, first, line_hi);
        assert_eq!(
            spans.len(),
            1,
            "同一行字符应合并为 1 个矩形，实际 {}",
            spans.len()
        );
        let rect = spans[0];
        assert!(
            rect.0 <= text.chars[first].left && rect.2 >= text.chars[line_hi].right,
            "行矩形应覆盖首尾字符"
        );
        let seg = layout::page_segment_text(&text, first, line_hi);
        assert!(!seg.contains('\n'), "单行内不应有换行");
        assert!(
            seg.starts_with(text.chars[first].ch) && seg.ends_with(text.chars[line_hi].ch),
            "复制应保留首尾字符：{seg:?}"
        );
    }

    /// 用 `target/pdf测试.pdf` 实测 P2 文本层管线：行列合并、单行/跨行复制（含换行），
    /// 并打印最稠密页的首行文本样本便于人工核对抽取质量。
    #[test]
    fn configure_sheet_selection_pipeline() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试.pdf");
        assert!(p.exists(), "测试文件应存在: {}", p.display());
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        eprintln!("pdf测试.pdf 共 {} 页", dims.len());

        // 逐页抽取统计，选“可用字符最多”的一页做管线验证
        let mut best: Option<(usize, crate::pdf::PageText)> = None;
        for idx in 0..dims.len() {
            let rx = worker.request_text(doc_id, idx);
            let text = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到文本")
                .expect("文本应成功");
            let usable = text
                .chars
                .iter()
                .filter(|c| !c.synthetic && c.right > c.left)
                .count();
            eprintln!(
                "页 {idx}: 字符 {} synthetic {} 可用 {}",
                text.chars.len(),
                text.synthetic_count,
                usable
            );
            if best.as_ref().is_none_or(|(_, t)| {
                t.chars.iter()
                    .filter(|c| !c.synthetic && c.right > c.left)
                    .count()
                    < usable
            }) {
                best = Some((idx, text));
            }
        }
        let (page_idx, text) = best.expect("应有内容页");
        let usable = text
            .chars
            .iter()
            .filter(|c| !c.synthetic && c.right > c.left)
            .count();
        assert!(usable >= 20, "配置表最稠密页可用字符应 ≥20，实际 {usable}");

        // 抽样前 5 个字符盒（人工核对坐标/解码质量）
        let mut shown = 0;
        for c in text.chars.iter() {
            if c.synthetic {
                continue;
            }
            eprintln!(
                "  字符 {:?} 盒 [{:.1},{:.1} {:.1},{:.1}] origin=({:.1},{:.1})",
                c.ch, c.left, c.bottom, c.right, c.top, c.origin_x, c.origin_y
            );
            shown += 1;
            if shown >= 5 {
                break;
            }
        }

        // 第一行：合并为单个高亮矩形 + 单行复制无内部换行
        let first = text
            .chars
            .iter()
            .position(|c| !c.synthetic && c.right > c.left)
            .expect("应存在字符");
        let base_y = text.chars[first].origin_y;
        let run = text.chars[first..]
            .iter()
            .take_while(|c| !c.synthetic && (c.origin_y - base_y).abs() <= 1.5)
            .count();
        let line_hi = first + run.saturating_sub(1);
        let spans = layout::selection_spans_pt(&text, first, line_hi);
        assert_eq!(spans.len(), 1, "第一行应合并为 1 矩形, 实际 {}", spans.len());
        let one = layout::page_segment_text(&text, first, line_hi);
        assert!(!one.contains('\n'), "单行复制不应有换行：{one:?}");
        eprintln!("pdf测试.pdf 第 {} 页首行复制样本: {:?}", page_idx + 1, one);

        // 跨到第二行：复制应含 \n 边界（换行启发式触发）
        let second = text.chars[first..]
            .iter()
            .position(|c| !c.synthetic && c.origin_y < base_y - 1.5)
            .map(|k| first + k)
            .unwrap_or(line_hi);
        if second > line_hi {
            let seg2 = layout::page_segment_text(&text, first, (second + 2).min(text.chars.len() - 1));
            assert!(seg2.contains('\n'), "跨行复制应含换行：{seg2:?}");
            eprintln!("pdf测试.pdf 第 {} 页两行复制样本:\n{seg2}", page_idx + 1);
        }
    }

    /// P3 集成（pdf测试.pdf）：文档级检索命中非空、命中文本精确等于关键字、区间合法；
    /// 无命中返回空；空串返回空且不截断。
    #[test]
    fn doc_search_finds_and_verifies_hits() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        assert!(p.exists(), "测试 PDF 应存在: {}", p.display());
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");

        let rx = worker.search(doc_id, "配置".to_string());
        let results = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("应收到检索结果")
            .expect("检索应成功");
        assert!(
            !results.hits.is_empty(),
            "pdf测试.pdf 应能检索到正文词命中（如「配置」）"
        );
        let min_hits = results.hits.first().cloned().expect("非空");
        assert!(min_hits.start < min_hits.end, "区间应有序: {min_hits:?}");

        // 抽查若干命中：命中文本（可见序列）与关键字逐字一致
        let mut checked = 0usize;
        for hit in results.hits.iter().take(5) {
            let rx_t = worker.request_text(doc_id, hit.page);
            let text = rx_t
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("应收到文本")
                .expect("文本应成功");
            assert!(hit.end <= text.chars.len(), "区间应在页内: {hit:?}");
            let seg = layout::page_char_substring(&text, hit.start, hit.end.saturating_sub(1));
            assert_eq!(seg, "配置", "命中文本应与关键字一致，实际 {seg:?}");
            assert!(
                hit.snippet.contains("配置"),
                "命中片段应包含关键字：{:?}",
                hit.snippet
            );
            eprintln!("命中 第 {} 页  片段: {:?}", hit.page + 1, hit.snippet);
            checked += 1;
        }
        assert!(checked >= 1, "应至少校验 1 个命中");

        // 无命中 → 空结果
        let rx2 = worker.search(doc_id, "绝对不存在的词XYZxyz".to_string());
        let r2 = rx2
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("应收到检索结果")
            .expect("检索应成功");
        assert!(r2.hits.is_empty(), "不应有无谓命中");
        assert!(!r2.truncated, "空结果不应截断");

        // 空串 → 空且不截断（搜索框清空时的预期）
        let rx3 = worker.search(doc_id, String::new());
        let r3 = rx3
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("应收到检索结果")
            .expect("检索应成功");
        assert!(r3.hits.is_empty() && !r3.truncated);
    }

    /// 回归探针（自动）：全文档检索必须**分片续跑**，不得整段冻结瓦片/封面渲染。
    /// 修复前：`WorkerMsg::Search` 一条消息就是全文档同步扫描（`parser::search_document`），
    /// worker 扫描期间无法处理任何 Render/RenderTile → 随机落在视口的页占位数百 ms 乃至
    /// 数秒（本仓库 87 页文本型 PDF 实测检索 ~440ms、期间渲染被堵到全文扫完；
    /// 修复后：检索按片执行（数页/数 ms 一片），检索期间到达的渲染只等一片就轮到。
    #[test]
    fn whole_doc_search_freeze_blocks_renders_probe() {
        // 时序探针（`render_wait_ms < search_ms * 0.4`）：有夹具时随套件跑，验证检索分片不冻结渲染。
        skip_if_missing_pdf_fixture!();
        use std::time::{Duration, Instant};
        let _guard = pdf_lock().lock().unwrap();
        // 必须用长文本型 PDF（target/pdf测试2.pdf，259 页）复现：18 页文本 PDF 整篇检索
        // 实测 0ms（低于 >100ms 断言）；扫描件（242 页）检索本就 ≈0ms。
        let p = test_pdf_paths()[1].clone();
        assert!(p.exists(), "测试 PDF 应存在: {}", p.display());
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        eprintln!("[PROBE] text-pdf pages={}", dims.len());

        // 空闲基准：整页渲染一次（应毫秒级）
        let t0 = Instant::now();
        let rx0 = worker.request_render(doc_id, RenderRequest { page: 0, scale: 2.0 }, 0, 0);
        rx0.recv_timeout(Duration::from_secs(60))
            .expect("基准渲染应返回");
        let baseline_ms = t0.elapsed().as_secs_f64() * 1e3;

        // 触发全文档检索；30ms 后（worker 已进入检索分片）再排一张整页渲染。
        // ⚠️ 渲染到达时间必须用独立线程单独计时——不能先 recv 检索再测渲染的
        //    `elapsed()`（那会把“我读它那一刻”的墙钟也算进去，掩盖真实的到达时刻）。
        let rx_search = worker.search(doc_id, "配置".to_string());
        std::thread::sleep(Duration::from_millis(30));
        let rx_render = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let t_send = Instant::now();
        let render_meas = std::thread::spawn(move || {
            let _r = rx_render
                .recv_timeout(Duration::from_secs(300))
                .expect("检索期间排队的渲染应返回");
            t_send.elapsed().as_secs_f64() * 1e3
        });
        let _s = rx_search
            .recv_timeout(Duration::from_secs(300))
            .expect("检索应返回");
        let search_ms = t_send.elapsed().as_secs_f64() * 1e3;
        let render_wait_ms = render_meas
            .join()
            .expect("测量线程应完成");
        eprintln!(
            "[PROBE] search={search_ms:.0}ms; render queued during search arrived after {render_wait_ms:.0}ms (idle baseline {baseline_ms:.0}ms)"
        );

        // 检索本身耗时应可观（证明这是个真实的长时间任务，值得分片）
        assert!(search_ms > 100.0, "全文档检索应显著耗时：实际 {search_ms:.0}ms");
        // 关键回归：检索期间的渲染只等一片，绝不等到检索扫完全文
        assert!(
            render_wait_ms < search_ms * 0.4 && render_wait_ms < 200.0,
            "检索应分片、不得冻结渲染：search={search_ms:.0}ms render_wait={render_wait_ms:.0}ms"
        );
    }

    #[test]
    #[ignore] // 性能基准：依赖真 PDF 夹具且耗时，手动 `--ignored` 跑
    fn bench_first_pages_render_time() {
        let _guard = pdf_lock().lock().unwrap();
        // 首次浏览性能摸底：加载 + 顺序渲染前 8 页，统计平均单页端到端耗时
        let p = test_pdf_paths()[1].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let t0 = std::time::Instant::now();
        let (worker, doc_id, dims) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let load_ms = t0.elapsed().as_millis();
        let n = dims.len().min(8);
        let mut render_ms: Vec<(u64, u32, u64, u64)> = Vec::new(); // (渲染ms, 宽, bgra包裹us, bgra走线us)
        for idx in 0..n {
            let t1 = std::time::Instant::now();
            let rx = worker.request_render(doc_id, RenderRequest { page: idx, scale: 1.0 }, 0, 0);
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("渲染应成功")
                .expect("渲染应成功");
            let m = t1.elapsed().as_millis() as u64;
            // 快路径：BGRA 直接包裹（主线程零像素循环）
            let t2 = std::time::Instant::now();
            let _img = render_image_from_bgra(res.bgra.clone(), res.width, res.height)
                .expect("BGRA→RenderImage 应成功");
            let wrap_us = t2.elapsed().as_micros() as u64;
            render_ms.push((m, res.width, wrap_us, 0));
        }
        let avg_ms = render_ms.iter().map(|r| r.0).sum::<u64>() / n as u64;
        let avg_wrap = render_ms.iter().map(|r| r.2).sum::<u64>() / n as u64;
        eprintln!(
            "BENCH: 打开+量页 {load_ms}ms; 每页渲染均值 {avg_ms}ms; \
             BGRA包裹均值 {avg_wrap}us; 明细 {render_ms:?}"
        );
    }

    #[test]
    #[ignore] // 性能基准：依赖真 PDF 夹具且耗时，手动 `--ignored` 跑
    fn bench_single_page_latency_histogram() {
        let _guard = pdf_lock().lock().unwrap();
        // 单页端到端延迟直方图：连发 5 次第 2 页，看 worker 是否排队/稳定性
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let mut lats = Vec::new();
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let rx = worker.request_render(doc_id, RenderRequest { page: 2, scale: 1.0 }, 0, 0);
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("渲染应成功")
                .expect("渲染应成功");
            lats.push(t0.elapsed().as_micros() as u64 / 1000);
            let _ = res;
        }
        eprintln!("BENCH-LAT: 单页端到端延迟(ms): {lats:?} (均值 {:?}ms)",
            lats.iter().sum::<u64>() / lats.len() as u64);
    }

    #[test]
    #[ignore] // 性能基准：依赖真 PDF 夹具且耗时，手动 `--ignored` 跑
    fn bench_worker_cost_split() {
        let _guard = pdf_lock().lock().unwrap();
        // 细拆分：pdfium 栅格化 vs RGBA→BGRA 重排 vs PNG 编码，各占多少毫秒
        let p = test_pdf_paths()[1].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) =
            PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let idx = 1usize;
        let t0 = std::time::Instant::now();
        let rx = worker.request_render(doc_id, RenderRequest { page: idx, scale: 1.0 }, 0, 0);
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("应收到结果");
        let total = t0.elapsed().as_millis() as u64;
        let res = res.expect("渲染应成功");
        let (pw, _) = dims[idx];
        let w = (pw * 1.0f32).ceil() as u32;
        eprintln!(
            "BENCH-SPLIT: 第{idx}页 端到端 {total}ms (页宽 {pw}pt, {w}px @1.0x, 输出 {}x{}px)；\
             worker 内部含 pdfium栅格化（不再含 PNG 编码，编码已移出 worker）。打开量页耗时见其它测试。",
            res.width, res.height
        );
        assert!(total < 5_000, "单页端到端不应超过5s");
    }
