use super::*;

/// 性能战役（Folio-Flow vs 本仓 PDF 引擎）同口径分阶段基线（K96/K102/K218）。
/// 纯引擎计时：持 pdfium 锁、真夹具、`Instant` 墙钟；`--ignored` 手动跑：
///
/// ```text
/// cargo test -p pdf pdf_open_stage_timings --release -- --ignored --exact --nocapture
/// ```
///
/// `--exact` 保证本测试是进程内唯一用例 → `open` 段含首次 pdfium 绑定（与 Folio
/// `--bench` 首开同口径）；多次运行取中位。只打桩输出、无硬断言（纯口径计时）。
#[test]
#[ignore]
fn pdf_open_stage_timings() {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    use std::time::Instant;

    // 对齐 Folio bench：SCALE=2.0、PAGES=24（folo 无窗口纯引擎）。
    const PAGES: usize = 24;
    // 默认网格卡宽（config::pdf GRID_CARD_WIDTH=140 逻辑 px）；首屏卡数为窗口估计值。
    const GRID_CARD_WIDTH: f32 = 140.0;
    const GRID_CARDS: usize = 8;

    let path = test_util::test_pdf_paths()[0].clone(); // pdf测试.pdf（~87 页，主夹具）

    // ① open wall：读盘 + worker Open（load→dims+outlines→返回）。
    let t_file = Instant::now();
    let bytes = std::fs::read(&path).expect("读取 PDF 应成功");
    let file_ms = t_file.elapsed().as_secs_f64() * 1e3;
    let t_open = Instant::now();
    let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
    let open_ms = t_open.elapsed().as_secs_f64() * 1e3;
    let pages = dims.len();

    // ② first-frame wall：open 后 → 首屏封面（第 0 页全尺寸 @2.0x）栅格完成。
    let t_ff = Instant::now();
    let rx = worker.request_render(
        doc_id,
        crate::pdf::parser::RenderRequest {
            page: 0,
            scale: 2.0,
        },
        0,
        0,
    );
    let res0 = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("首封渲染应成功")
        .expect("渲染结果应为 Some");
    let first_frame_ms = t_ff.elapsed().as_secs_f64() * 1e3;
    let (fw0, fh0) = (res0.width as u64, res0.height as u64);

    // ③ n-page full-res render wall：连续渲染前 PAGES 页 @2.0x（对齐 Folio 逐页全量 tile）。
    let n = pages.min(PAGES);
    let t_n = Instant::now();
    let rxs: Vec<_> = (0..n)
        .map(|p| {
            worker.request_render(
                doc_id,
                crate::pdf::parser::RenderRequest {
                    page: p,
                    scale: 2.0,
                },
                0,
                0,
            )
        })
        .collect();
    let mut pixels = 0u64;
    for r in rxs {
        let res = r
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("渲染应成功")
            .expect("渲染结果应为 Some");
        pixels += res.width as u64 * res.height as u64;
    }
    let n_ms = t_n.elapsed().as_secs_f64() * 1e3;
    let n_mpxs = pixels as f64 / 1e6 / (n_ms / 1000.0);

    // ④ grid first-screen wall：默认首屏卡数 @ GRID_CARD_WIDTH×1.0（Folio 无网格对拍项）。
    let t_g = Instant::now();
    let grxs: Vec<_> = (0..GRID_CARDS)
        .map(|p| worker.request_grid(doc_id, p, GRID_CARD_WIDTH, 1.0, 0, 0))
        .collect();
    let mut gpix = 0u64;
    for r in grxs {
        let res = r
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("网格卡渲染应成功")
            .expect("网格卡结果应为 Some");
        gpix += res.width as u64 * res.height as u64;
    }
    let g_ms = t_g.elapsed().as_secs_f64() * 1e3;
    let g_mpxs = gpix as f64 / 1e6 / (g_ms / 1000.0);

    // ③b 瓦片路径 24 页 @2x 同口径（本 delta 关键项）：生产连续渲染入口 `request_tile`
    // （TILE_SIZE=512，页按 `tile_grid` 切成网格，本夹具每页 12 片 = Folio 的 288/24=12）。
    // Mpx 口径 = 各 TileResult.w×h 之和（含出血/裁剪的实际栅格面积），与 Folio 逐片
    // `bitmap.width×height` 面积和同口径；下方一并打印两路径像素和证分母等价。
    const TILE_SIZE: u32 = 512;
    let tile_grid = crate::pdf::layout::tile_grid;
    let bitmap2x = |p: usize| {
        let (pw, ph) = dims[p];
        (((pw * 2.0).ceil()) as u32, ((ph * 2.0).ceil()) as u32)
    };
    let page_tile_keys = |p: usize| -> Vec<(u32, u32)> {
        let (rows, cols) = tile_grid(bitmap2x(p), TILE_SIZE);
        (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (r, c)))
            .collect()
    };
    let drain_tiles = |worker: &PdfWorker, doc_id: DocId, p: usize| -> u64 {
        let rxs: Vec<_> = page_tile_keys(p)
            .iter()
            .map(|&(r, c)| {
                worker.request_tile(
                    doc_id,
                    crate::pdf::parser::TileRequest {
                        page: p,
                        scale: 2.0,
                        tile_size: TILE_SIZE,
                        row: r,
                        col: c,
                    },
                    0,
                    0,
                )
            })
            .collect();
        let mut px = 0u64;
        for rx in rxs {
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("瓦片渲染应成功")
                .expect("瓦片结果应为 Some");
            px += res.w as u64 * res.h as u64;
        }
        px
    };
    let t_tile = Instant::now();
    let mut tile_px = 0u64;
    for p in 0..n {
        tile_px += drain_tiles(&worker, doc_id, p);
    }
    let tile_ms = t_tile.elapsed().as_secs_f64() * 1e3;
    let tile_mpxs = tile_px as f64 / 1e6 / (tile_ms / 1000.0);

    // ⑤ 每页中位：整页路径 vs 瓦片路径，同一 24 页，同窗交错 2 次。
    let mut full_per = Vec::new();
    let mut tile_per = Vec::new();
    for _round in 0..2 {
        for p in 0..n {
            let t = Instant::now();
            let rx = worker.request_render(
                doc_id,
                crate::pdf::parser::RenderRequest {
                    page: p,
                    scale: 2.0,
                },
                0,
                0,
            );
            let _ = rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("渲染应成功")
                .expect("渲染结果应为 Some");
            full_per.push(t.elapsed().as_secs_f64() * 1e3);
        }
        for p in 0..n {
            let t = Instant::now();
            let _ = drain_tiles(&worker, doc_id, p);
            tile_per.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }
    let mut sorted = full_per.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let full_med = sorted[sorted.len() / 2];
    sorted = tile_per.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let tile_med = sorted[sorted.len() / 2];

    // ⑥ 缓冲分配微测（指示性）：整页 8MB 一次清零 vs 12×~1MB 多次清零。
    let t = Instant::now();
    let mut buf_full: Vec<u8> = Vec::with_capacity(1191 * 1684 * 4);
    buf_full.resize(1191 * 1684 * 4, 0);
    let full_alloc_ms = t.elapsed().as_secs_f64() * 1e3;
    std::hint::black_box(&buf_full);
    let t = Instant::now();
    let mut bufs: Vec<Vec<u8>> = Vec::new();
    for _ in 0..12 {
        let mut v = vec![0u8; 512 * 512 * 4];
        std::hint::black_box(&mut v);
        bufs.push(v);
    }
    let tile_alloc_ms = t.elapsed().as_secs_f64() * 1e3;
    std::hint::black_box(&bufs);

    eprintln!(
        "STAGE-TIMINGS file_ms={file_ms:.1} open_ms={open_ms:.1} pages={pages} \
             first_frame_ms={first_frame_ms:.1} first_frame_px={fw0}x{fh0} \
             n{PAGES}p_ms={n_ms:.1} n{PAGES}p_mpxs={n_mpxs:.2} full_px_sum={pixels} \
             tile{PAGES}p_ms={tile_ms:.1} tile_mpxs={tile_mpxs:.2} tile_px_sum={tile_px} \
             per_page_med_full_ms={full_med:.1} per_page_med_tile_ms={tile_med:.1} \
             alloc_full_8mb_ms={full_alloc_ms:.2} alloc_tiles_12mb_ms={tile_alloc_ms:.2} \
             grid{GRID_CARDS}_ms={g_ms:.1} grid_mpxs={g_mpxs:.2}"
    );
}

/// 长档（`target/pdf测试长.pdf`，242 页、image 型：0 glyph/0 link）重锚分阶段基线。
/// 与 87 页档同口径（open / first-frame / tile24p / grid 首屏带），再补长档特有项：
/// 首段 vs 中段 tile24p（首 24 页是否代表全档）、布局 O(N) wall（`compute_layout` 主线程）、
/// `grid_layout` 单帧成本、网格首屏带卡数如实打桩、尾段→回首段粗测 cache 驱逐重栅。
/// `--ignored` 手动跑（同 `pdf_open_stage_timings`）；只打桩、无硬断言。
#[test]
#[ignore]
fn pdf_long_stage_timings() {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    use std::time::Instant;

    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    const TILE_SIZE: u32 = 512;
    const GRID_CARD_WIDTH: f32 = 140.0;
    const GRID_GAP: f32 = 12.0;
    const GRID_PADDING: f32 = 16.0;
    const VIEW_W: f32 = 1500.0;
    const VIEW_H: f32 = 900.0;
    const BAND: usize = 24;

    let t_file = Instant::now();
    let bytes = std::fs::read(&long).expect("读取长档应成功");
    let file_ms = t_file.elapsed().as_secs_f64() * 1e3;
    let t_open = Instant::now();
    let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开长档应成功");
    let open_ms = t_open.elapsed().as_secs_f64() * 1e3;
    let pages = dims.len();

    // first-frame：第 0 页整页 @2x。
    let t_ff = Instant::now();
    let rx = worker.request_render(
        doc_id,
        crate::pdf::parser::RenderRequest {
            page: 0,
            scale: 2.0,
        },
        0,
        0,
    );
    let res0 = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("首封渲染应成功")
        .expect("渲染结果应为 Some");
    let first_frame_ms = t_ff.elapsed().as_secs_f64() * 1e3;
    let (fw0, fh0) = (res0.width, res0.height);

    let tile_grid = crate::pdf::layout::tile_grid;
    let bitmap2x = |p: usize| {
        let (pw, ph) = dims[p];
        (((pw * 2.0).ceil()) as u32, ((ph * 2.0).ceil()) as u32)
    };
    let page_tile_keys = |p: usize| -> Vec<(u32, u32)> {
        let (rows, cols) = tile_grid(bitmap2x(p), TILE_SIZE);
        (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (r, c)))
            .collect()
    };
    let drain_tiles = |worker: &PdfWorker, doc_id: DocId, p: usize| -> u64 {
        let rxs: Vec<_> = page_tile_keys(p)
            .iter()
            .map(|&(r, c)| {
                worker.request_tile(
                    doc_id,
                    crate::pdf::parser::TileRequest {
                        page: p,
                        scale: 2.0,
                        tile_size: TILE_SIZE,
                        row: r,
                        col: c,
                    },
                    0,
                    0,
                )
            })
            .collect();
        let mut px = 0u64;
        for rx in rxs {
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("瓦片渲染应成功")
                .expect("瓦片结果应为 Some");
            px += res.w as u64 * res.h as u64;
        }
        px
    };
    let tile_band =
        |worker: &PdfWorker, doc_id: DocId, start: usize, count: usize| -> (f64, f64, u64) {
            let t = Instant::now();
            let mut px = 0u64;
            for p in start..start + count {
                px += drain_tiles(worker, doc_id, p);
            }
            let ms = t.elapsed().as_secs_f64() * 1e3;
            (ms, px as f64 / 1e6 / (ms / 1000.0), px)
        };

    // tile24p：首段 0..24 vs 中段（页数/2 起）——首 24 页是否代表全档。
    let (tile0_ms, tile0_mpxs, tile0_px) = tile_band(&worker, doc_id, 0, BAND);
    let mid_start = (pages / 2).min(pages.saturating_sub(BAND));
    let (tile_mid_ms, tile_mid_mpxs, _mid_px) = tile_band(&worker, doc_id, mid_start, BAND);

    // 布局 O(N) wall（主线程）与 grid_layout 单帧成本。
    let t = Instant::now();
    let _layout = compute_layout(&dims, PAGE_WIDTH);
    let layout_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let gl = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, VIEW_W);
    let grid_layout_ms = t.elapsed().as_secs_f64() * 1e3;

    // 网格首屏可视带：如实打桩 列数 × 可见行 卡数，实际渲染该带。
    let cols = gl.cols;
    let grid_rows = gl.rows;
    let mut band_cards = 0usize;
    for r in 0..gl.rows {
        if gl.row_top[r] >= VIEW_H {
            break;
        }
        let s = gl.row_page_start[r];
        let e = gl.row_page_start[r + 1];
        band_cards += (e - s).min(cols);
    }
    let t_g = Instant::now();
    let grxs: Vec<_> = (0..band_cards)
        .map(|p| worker.request_grid(doc_id, p, GRID_CARD_WIDTH, 1.0, 0, 0))
        .collect();
    let mut gpix = 0u64;
    for rx in grxs {
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("网格卡渲染应成功")
            .expect("网格卡结果应为 Some");
        gpix += res.width as u64 * res.height as u64;
    }
    let grid_band_ms = t_g.elapsed().as_secs_f64() * 1e3;

    // 滚动重栅粗测：尾段 → 回首段（cache 被远页驱逐后首屏重栅是否变慢）。
    let tail_start = pages.saturating_sub(BAND);
    let _tail = tile_band(&worker, doc_id, tail_start, BAND);
    let (tile_back_ms, tile_back_mpxs, _back_px) = tile_band(&worker, doc_id, 0, BAND);

    eprintln!(
        "LONG-TIMINGS file_ms={file_ms:.1} open_ms={open_ms:.1} pages={pages} \
             first_frame_ms={first_frame_ms:.1} first_frame_px={fw0}x{fh0} \
             tile_band24_ms={tile0_ms:.1} tile_band24_mpxs={tile0_mpxs:.2} tile0_px={tile0_px} \
             tile_mid24_ms={tile_mid_ms:.1} tile_mid24_mpxs={tile_mid_mpxs:.2} \
             layout_N_ms={layout_ms:.3} grid_layout_single_ms={grid_layout_ms:.3} \
             grid_cols={cols} grid_rows={grid_rows} grid_band_cards={band_cards} \
             grid_band_ms={grid_band_ms:.1} grid_band_mpxs={:.2} \
             tail_then_back_ms={tile_back_ms:.1} tail_then_back_mpxs={tile_back_mpxs:.2}",
        gpix as f64 / 1e6 / (grid_band_ms / 1000.0),
    );
}
