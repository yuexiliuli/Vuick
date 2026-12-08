use super::*;

/// 滚动位置显示出「目标页所在行」（单行可见）→ 封面窗 = 目标行页区间，恰 2 页。
#[test]
fn t2_jump_window_single_row_is_two_pages() {
    let l = paged_jump_window_fixture();
    assert_eq!(l.cols, 2);
    assert_eq!(l.rows, 100);
    // 行 20 = 页 40/41；滚动贴行 20 顶、视口 < 行高 → 仅行 20 可见。
    let r0 = 20usize;
    let scroll_y = -(l.row_top[r0] + 1.0);
    let (srange, _) = l.first_visible_row(scroll_y, 700.0).expect("有可见行");
    if srange == r0 {
        // 单行可见路径：窗 = 行页区间 [row_page_start[r0], row_page_start[r0+1]-1]。
        let win = paged_jump_cover_window(&l, 1.0, 40, scroll_y, 700.0, 200).unwrap();
        assert_eq!(win, (40, 41), "目标行 2 列 = 2 页");
    }
    // 结构性兜底：无论可见行数，窗必须含目标页且不超「可见行 × cols」。
    let win = paged_jump_cover_window(&l, 1.0, 40, scroll_y, 700.0, 200).unwrap();
    let (s, e) = win;
    assert!(s <= 40 && 40 <= e, "目标页 40 应在窗 [{s},{e}]");
    assert!(
        e - s + 1 <= 2 * l.cols,
        "窗页数 ≤ 可见行数×列数（buf_rows=0 不扩缓冲）"
    );
}

/// 半行压两行（自由滚动停在行中间）：首可见行 (r0, r0+1) 同时可见 → 窗 = 两行页区间
/// ≤ 2×cols = 4 页——**不缩水下可见页**（旧 [target±1] 在奇数目标只 2-3 页会漏半行页）。
#[test]
fn t2_jump_window_two_half_rows_keeps_visible() {
    let l = paged_jump_window_fixture();
    let r0 = 40usize;
    let h = l.row_height(r0);
    // 视口顶贴「行 r0 顶 + 行高一屏之内的下部」→ 行 r0 下部与 r0+1 上部同时可见（两半行）。
    let scroll_y = -(l.row_top[r0] + h * 0.6);
    assert_eq!(
        l.first_visible_row(scroll_y, 700.0).map(|(a, _)| a),
        Some(r0),
        "首可见行仍为 r0"
    );
    let target = r0 * 2 + 1; // 行 r0 的右页（奇数页）
    let win = paged_jump_cover_window(&l, 1.0, target, scroll_y, 700.0, 200).unwrap();
    let (s, e) = win;
    assert!(
        s <= target && target <= e,
        "目标页 {target} 应在窗 [{s},{e}]"
    );
    assert!(
        e - s + 1 <= 2 * l.cols,
        "半行压两行窗 ≤ 2 行×cols = 4 页（不缩水下可见页），实际 {}",
        e - s + 1
    );
    // 不缩水下可见页：窗必须覆盖当前可见行页区间（首可见行 r0 的页必在窗内）。
    assert!(s <= r0 * 2 && r0 * 2 <= e, "首可见行页应不缩水");
}

/// 滚动在途/滚过内容界（`first_visible_row` None）→ 退化为**目标页所在行**页区间，
/// 首页/末页 clamp 不越界。
#[test]
fn t2_jump_window_fallback_to_target_row_clamps() {
    let l = paged_jump_window_fixture();
    // 滚过内容底 → 滚动可见行 None → 目标行映射。
    let deep = -(l.total_height + 1000.0);
    assert!(l.first_visible_row(deep, 700.0).is_none());
    assert_eq!(
        paged_jump_cover_window(&l, 1.0, 197, deep, 700.0, 200).unwrap(),
        (196, 197),
        "目标 197 → 行 98 = 页 196/197"
    );
    // 末页（行 99 = 页 198/199）clamp 不越界。
    assert_eq!(
        paged_jump_cover_window(&l, 1.0, 199, deep, 700.0, 200).unwrap(),
        (198, 199),
        "末行 clamp 到文档内"
    );
    // 首页顶部滚动位置：滚动可见行=行 0 → 窗=首行页区间。
    assert_eq!(
        paged_jump_cover_window(&l, 1.0, 0, 0.0, 700.0, 200).unwrap(),
        (0, 1),
        "首页行 0 = 页 0/1"
    );
    // 空布局 / 空文档 → None（无可见行、无目标行）。
    let empty = paged_layout(
        &[],
        1000.0,
        700.0,
        2,
        PAGED_GAP_X,
        PAGED_GAP_Y,
        PAGE_PAD_X,
        true,
    );
    assert!(paged_jump_cover_window(&empty, 1.0, 0, 0.0, 700.0, 0).is_none());
}

/// 双页模式（Facing）：首行并排 2 页（y 相同、x 相邻 = 卡 0 左 + 卡 0 宽 + gap）；
/// 第二行只 1 卡（或视口未及则不物化，`.is_some() == 行 1 顶 < 视口底`）。
#[gpui::test]
async fn paged_facing_renders_two_per_row(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_page_mode(PageMode::Facing, cx);
        });
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let r0 = expected_paged_cell(&holder, cx, 2, 0).expect("页 0");
    let r1 = expected_paged_cell(&holder, cx, 2, 1).expect("页 1");
    let sc = cx.debug_bounds("pdf-scroll").expect("滚动容器应在场");
    let b0 = cx.debug_bounds("pdf-page-0").expect("首行卡 0 应在场");
    let b1 = cx.debug_bounds("pdf-page-1").expect("首行卡 1 应在场");
    let (x0, y0, w0) = (
        b0.left().as_f32() - sc.left().as_f32(),
        b0.top().as_f32() - sc.top().as_f32(),
        b0.size.width.as_f32(),
    );
    let (x1, y1) = (
        b1.left().as_f32() - sc.left().as_f32(),
        b1.top().as_f32() - sc.top().as_f32(),
    );
    assert!(
        (x0 - r0.0).abs() < 0.5 && (y0 - r0.1).abs() < 0.5,
        "卡 0 应按 cell_rect(0)"
    );
    assert!(
        (x1 - r1.0).abs() < 0.5 && (y1 - r1.1).abs() < 0.5,
        "卡 1 应按 cell_rect(1)"
    );
    assert!((y1 - y0).abs() < 0.5, "首行两卡 y 应相同（同行并排）");
    // 卡 1 左 = 卡 0 左 + 卡 0 宽 + gap（PAGED_GAP_X=1 × zoom=1）。
    assert!(
        (x1 - (x0 + w0) - PAGED_GAP_X).abs() < 0.5,
        "首行两卡相邻：卡1.x − (卡0.x+卡0.w) 应≈PAGED_GAP_X({PAGED_GAP_X})，实际 {}",
        x1 - (x0 + w0)
    );
    // 第二行只 1 卡：页 2 是否物化由**渲染窗**（全可见行 ±1 行缓冲）决定，不再按
    // 「行 1 顶 < 视口底」的旧 r0-only 口径。期望值从 `paged_render_window` 独立重算
    // （K177）——3 页文档共 2 行、顶端可见行 (0,0) + 缓冲到行 1 → 窗含页 2。
    let render_includes_p2 = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let zoom = v.zoom.max(0.01);
        let offset = f32::from(-v.scroll.offset().y).max(0.0);
        let vh = f32::from(v.scroll.bounds().size.height);
        let l = std::sync::Arc::clone(v.paged_layout_cell.borrow().as_ref().expect("分页快照"));
        paged_render_window(&l, -(offset / zoom), vh / zoom, v.dims.len(), 1)
            .is_some_and(|(s, e)| s <= 2 && 2 <= e)
    });
    let row1_visible = cx.debug_bounds("pdf-page-2").is_some();
    assert_eq!(
        row1_visible, render_includes_p2,
        "页 2 物化应与渲染窗含页 2 一致"
    );
    if row1_visible {
        let r2 = expected_paged_cell(&holder, cx, 2, 2).expect("页 2");
        let b2 = cx.debug_bounds("pdf-page-2").expect("页 2 应在场");
        assert!(
            (b2.left().as_f32() - sc.left().as_f32() - r2.0).abs() < 0.5
                && (b2.top().as_f32() - sc.top().as_f32() - r2.1).abs() < 0.5,
            "第二行单页应在 cell_rect(2)"
        );
    }
}

/// 问题 B 守门测试：Facing 分页快照**只在布局输入变化时重建**——同视口静止帧复用
/// 上帧快照（`paged_layout_rebuilds` 零增长）；resize 改变视口 → 指纹变化 → 重建一次。
/// 判别式（K201/K173 防假绿）：撤掉 ensure.rs 的指纹门（每帧无条件 `paged_layout`，
/// 即改回问题 B 前的行为）→ 同视口静止帧 `paged_layout_rebuilds` 也增长 → 本测试红。
/// 「resize 后必重建」又证明 ensure_window 真在跑（本测试非空转）。
#[gpui::test]
async fn paged_layout_rebuilds_only_on_fingerprint_change(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 3]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_page_mode(PageMode::Facing, cx);
        });
    });
    // 等 Facing 首帧重建 + 视口/滚动容器几何落定。
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let settled = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .paged_layout_rebuilds
    });
    assert!(
        settled >= 1,
        "Facing 首帧应至少重建一次分页快照（含 None→Some 分支），实际 {settled}"
    );
    // 同视口静止帧：指纹不变 → 复用上帧快照，零重建（问题 B 核心断言）。
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let still = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .paged_layout_rebuilds
    });
    let fp_before =
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).paged_fingerprint);
    assert_eq!(
        still, settled,
        "同视口静止帧不应重建分页布局（问题 B：纯滚动/静止零重建），{settled} -> {still}"
    );
    // 视口变化（resize）：指纹变 → 必须重建（判别式：非空转测试）。
    // resize 驱动的 scroll bounds 布局可能滞后 1-2 帧，轮询到计数增长为止。
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
    let mut resized = still;
    let mut fp_after = fp_before;
    for _ in 0..12 {
        let _ = cx.refresh();
        cx.run_until_parked();
        (resized, fp_after) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.paged_layout_rebuilds, v.paged_fingerprint)
        });
        if resized > still {
            break;
        }
    }
    assert!(
        fp_before != fp_after,
        "resize 后指纹应变化（判别式：确保视口真的变了）：before={fp_before:?} after={fp_after:?}"
    );
    assert!(
        resized > still,
        "视口 resize 后指纹变化应触发一次重建（判别式：非空转），{still} -> {resized}"
    );
}

/// 连续模式回归：page_mode=Continuous → 走既有 `render_pdf_pages`（每页左 0、宽
/// page_width、top = compute_layout）不回归，卡 debug_bounds 与连续布局一致。
#[gpui::test]
async fn paged_mode_off_uses_continuous_layout(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    // page_mode 默认 Continuous：保持连续渲染（不改任何模式）。
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (page_width, tops, disp_h0, vw) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let pw = v.page_width();
        (
            pw,
            v.page_tops.clone(),
            display_height((793.0, 1123.0), pw),
            f32::from(v.scroll.bounds().size.width),
        )
    });
    let sc = cx.debug_bounds("pdf-scroll").expect("滚动容器应在场");
    let b0 = cx.debug_bounds("pdf-page-0").expect("连续首卡应在场");
    // 连续页列：卡 0 左 = 居中偏移（容器宽 − 页宽)/2、顶 = PAGE_PAD_Y、宽 = page_width、
    // 高 = display_height（page_tops[0] 即 compute_layout 首行顶 = PAGE_PAD_Y）。
    let cx0 = (vw - page_width) / 2.0;
    let left0 = b0.left().as_f32() - sc.left().as_f32();
    let top0 = b0.top().as_f32() - sc.top().as_f32();
    assert!(
        (left0 - cx0).abs() < 1.0,
        "连续卡 0 应居中（左≈{cx0}），实际 {left0:.2}"
    );
    assert!(
        (top0 - tops[0]).abs() < 0.5,
        "连续卡 0 顶应≈PAGE_PAD_Y={}",
        tops[0]
    );
    assert!(
        (b0.size.width.as_f32() - page_width).abs() < 0.5,
        "连续卡 0 宽应=page_width"
    );
    assert!(
        (b0.size.height.as_f32() - disp_h0).abs() < 0.5,
        "连续卡 0 高应=display_height"
    );
    // 第 2 张连续卡：顶 = tops[1]（前缀页高 + PAGE_GAP），还在 DOM（MARGIN 缓冲）。
    let b1 = cx.debug_bounds("pdf-page-1").expect("连续第 2 卡应在场");
    let top1 = b1.top().as_f32() - sc.top().as_f32();
    assert!(
        (top1 - tops[1]).abs() < 0.5,
        "连续卡 1 顶应≈tops[1]={}",
        tops[1]
    );
}

/// R4': 双页模式普通滚轮 = **连续自由滚动**（不再是逐行步进翻页）：非 Ctrl 滚轮不拦截、
/// 交给滚动容器平滑滚动，可停在行中间看到上下两行。断言用**不可能触发的整行跳**不变式
/// ——`delta=-120` 后内容顶必须远小于行 1 顶（旧步进会直接落到 `row_top[1]`，必破）。
/// headless 下滚轮**确实推动 scroll**（gpui 源实证：`dispatch_event` 设 `mouse_position`
/// → `hit_test` 命中滚动容器 → 容器 handler 经共享 offset `RefCell` 做
/// `scroll_offset.y += delta_y`，`delta=-120` → 内容顶 +≈120px）；本断言锁「不跳整行」，
/// 对回归步进是真保护（旧步进落 703.25 会破 <367.625 上界）。
#[gpui::test]
async fn paged_facing_wheel_free_scroll_no_page_jump(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let row0_top = expected_paged_cell(&holder, cx, 2, 0).expect("页 0").1;
    let row1_top = expected_paged_cell(&holder, cx, 2, 2)
        .expect("页 2 应在行 1")
        .1;
    let row_h = paged_fit_layout(&holder, cx).row_height(0);
    assert!(
        (row1_top - row0_top).abs() > 200.0,
        "前置：双页行 1 顶应在行 0 顶之下"
    );
    // 演算（K177）：行 1 顶 705.04 − 半行 339.52 = 365.52。从未有一档 wheel（120px）能
    // 滚过半行以上 → 内容顶恒 < 365.52 即证明「未跳整行」（旧步进到 705.04 必破）。
    let jump_bound = row1_top - row_h / 2.0;

    // 向下滚：自由滚动（或 headless 不移动 = t0）都远在半行界内，绝无整行步进。
    cx.simulate_event(grid_zoom_wheel(false, -120.0));
    let t_down = paged_content_top(&holder, cx);
    assert!(
        t_down < jump_bound,
        "双页向下滚 = 自由滚动，未跳整行：content_top={t_down:.1} 应 < {jump_bound:.1}（旧步进到 {row1_top:.1}）"
    );
    // 上滚同理：只回滚小位移 / 停顶，不整行跳回、也不把内容推更向下。
    cx.simulate_event(grid_zoom_wheel(false, 120.0));
    let t_up = paged_content_top(&holder, cx);
    assert!(
        t_up < jump_bound,
        "双页向上滚 = 自由滚动，未跳整行：content_top={t_up:.1} 应 < {jump_bound:.1}"
    );
    assert!(
        t_up <= t_down + 1.0,
        "上滚不得把内容再向下推：t_up={t_up:.1} ≤ t_down+1={:.1}",
        t_down + 1.0
    );
}

/// R5': 双页模式停在行中 = **自由保持**（吸附机制已删）：滚动位设到行 0 中部
/// （row0_top + 行高/2）→ 泵帧停稳后内容顶原样保持，不吸顶/不吸底/不吸附。
/// Facing 几何（K177）：cols=2、3 页 A4 → 2 行；row_top=[20,705.04]、行高 679.04 →
/// 行中 = 20 + 339.52 = 359.52（该位在分页量程 704.08 内，无任何既有 clamp 会改写）。
#[gpui::test]
async fn paged_facing_mid_row_persists_no_snap(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let row0_top = expected_paged_cell(&holder, cx, 2, 0).expect("页 0").1;
    let l = paged_fit_layout(&holder, cx);
    // 行中位（K177）：row0_top=20 + 行高 679.04/2 = 359.52。
    let mid = row0_top + l.row_height(0) / 2.0;
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll.set_offset(gpui::point(px(0.), px(-mid)));
        });
    });
    // 泵帧停稳（吸附已删：无任何机制改写滚动位，位置应原样保持）。
    for _ in 0..12 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let t = paged_content_top(&holder, cx);
    assert!(
        (t - mid).abs() < 0.5,
        "行中停位应保持（不吸顶/不吸底/不吸附）：content_top={t:.1} 应 ≈ {mid:.1}"
    );
}

/// R6：`scroll_to_page(2)`（Facing）→ `r = 2/2 = 1` → 偏移 = `−row_top[1]×zoom`（行 1 顶
/// 对齐视口顶 = 页 2 所在行）；期望 = `cell_rect(2).y`。
#[gpui::test]
async fn paged_scroll_to_page_jumps_to_row(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let want_unclamped = expected_paged_cell(&holder, cx, 2, 2).expect("页 2").1;
    // 末行（行 1）顶 + 视口 700 超出文档底 → scroll_to_page 按分页量程夹（末行底对底）。
    let max_scroll = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.scroll.bounds();
        let l = paged_layout(
            &v.dims,
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            2,
            PAGED_GAP_X,
            PAGED_GAP_Y,
            PAGE_PAD_X,
            fit_width_enabled(),
        );
        (l.total_height - b.size.height.as_f32()).max(0.0)
    });
    let want = want_unclamped.min(max_scroll);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.scroll_to_page(2));
    });
    let t = paged_content_top(&holder, cx);
    assert!(
        (t - want).abs() < 0.5,
        "scroll_to_page(2)（Facing）应把行 1 顶对齐视口顶，got {t:.1} want {want:.1}"
    );
}

/// A3：`scroll_to_page_centered` 几何（**垂直居中**跳页，非顶对齐）——连续 + Facing
/// 各一臂。
/// 判别式：居中偏移 = `页上缘 −（视口高 − 页显示高)/2`，**≠** 顶对齐的「页上缘/行顶」；
/// 若去掉居中偏移（改回 `scroll_to_page` 顶对齐）→ `content_top == 页上缘` → 本断言红。
/// 页显示高恰等于视口高时居中 ≡ 顶对齐（几何恒等退化，本夹具不退化：A4 页显示高
/// ≈1189 > 视口高 700，居中偏移 = +(1189−700)/2 ≈ 244 ≠ 0）。
#[gpui::test]
async fn scroll_to_page_centered_geometry(cx: &mut TestAppContext) {
    // 5 页 A4（793×1123 pt），默认连续；目标 0 基第 3 页（中段，clamp 不生效）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 5]);
    let target = 2usize;
    let (top, disp_h, vh, total) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let top = v.page_tops[target];
        let disp_h = display_height(v.dims[target], v.page_width());
        let vh = f32::from(v.scroll.bounds().size.height);
        (top, disp_h, vh, v.total_height)
    });
    // 演算（K177）：居中 scroll_y = 页上缘 −（视口高 − 页显示高)/2，clamp [0, total]。
    let want = (top - (vh - disp_h) / 2.0).clamp(0.0, total);
    assert!(
        (want - top).abs() > 10.0,
        "前置：页显示高 ≠ 视口高（居中 ≠ 顶对齐），want={want:.2} top={top:.2}"
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll_to_page_centered(target);
        });
    });
    let got = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        f32::from(-v.scroll.offset().y)
    });
    assert!(
        (got - want).abs() < 0.5,
        "连续居中跳页：content_top={got:.2} 应 = {want:.2}（≠ 顶对齐 {top:.2}）"
    );

    // Facing（双列）：期望 = row_top[r]×zoom −（vh − cell_h[page]×zoom)/2，clamp 分页量程。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_page_mode(PageMode::Facing, cx);
        });
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (row_top, cell_h, vh2, max2) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let guard = v.paged_layout_cell.borrow();
        let l = guard.as_ref().expect("Facing 快照应在场");
        let r = (target / l.cols).min(l.rows.saturating_sub(1));
        let zoom = v.zoom.max(0.01);
        (
            l.row_top[r] * zoom,
            l.cell_h.get(target).copied().unwrap_or(0.0) * zoom,
            f32::from(v.scroll.bounds().size.height),
            v.paged_max_scroll(),
        )
    });
    let want2 = (row_top - (vh2 - cell_h) / 2.0).clamp(0.0, max2);
    assert!(
        (want2 - row_top).abs() > 5.0,
        "前置：Facing 页显示高 < 视口高（居中 ≠ 行顶对齐），want2={want2:.2} row_top={row_top:.2}"
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll_to_page_centered(target);
        });
    });
    let got2 = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        f32::from(-v.scroll.offset().y)
    });
    assert!(
        (got2 - want2).abs() < 0.5,
        "Facing 居中跳页：content_top={got2:.2} 应 = {want2:.2}（≠ 行顶 {row_top:.2}）"
    );
}

/// R3：Facing 命中——点左页（页 0）中心 → 页 0；点右页（页 1）中心 → 页 1；点行间沟槽
/// （纵向 gap 中点）→ None（无命中/无选区）。`window_to_pt` 直接取命中的页号（probe 取页，
/// 无需文本层）。
#[gpui::test]
async fn paged_hit_clicks_facing_right_page(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let r0 = expected_paged_cell(&holder, cx, 2, 0).expect("页 0（左页）");
    let r1 = expected_paged_cell(&holder, cx, 2, 1).expect("页 1（右页）");
    let c0 = paged_window_pos(&holder, cx, r0.0 + r0.2 / 2.0, r0.1 + r0.3 / 2.0);
    let c1 = paged_window_pos(&holder, cx, r1.0 + r1.2 / 2.0, r1.1 + r1.3 / 2.0);
    // 行间沟槽中点（纵向 gap）：列 0 中心 x，y = 行 0 底 + v_gap/2。
    let gap_y = r0.1 + r0.3 + PAGED_GAP_Y / 2.0;
    let cgap = paged_window_pos(&holder, cx, r0.0 + r0.2 / 2.0, gap_y);

    let hit0 = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .window_to_pt(w, c0)
    });
    let hit1 = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .window_to_pt(w, c1)
    });
    let hitgap = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .window_to_pt(w, cgap)
    });
    assert_eq!(hit0.map(|(p, _, _)| p), Some(0), "点左页中心应命中页 0");
    assert_eq!(hit1.map(|(p, _, _)| p), Some(1), "点右页中心应命中页 1");
    assert!(hitgap.is_none(), "点行间沟槽应 None（无命中/无选区）");
}

/// R5：双页模式滚到行 1 → zoom 2 档 → 首可见行仍 r0==1（不因缩放跳行）。
/// 期望（K177 演算）：5 页 A4 Facing 布局 rows=3（行高 679.04 + v_gap 6）→
/// row_top=[20,705.04,1390.08]、row_top[1]=705.04 非末行（末行顶 1390.08，量程
/// 1389.16 内不被夹）；滚到行 1 顶 → first_visible_row 首行 = 1；zoom→2.0 后精确锚
/// `zoom_rescroll_anchor_paged` 保持行内相对位置（行顶 0%）→ 新内容顶 =
/// row_top[1]×2 = 1410.08 → 首可见行仍 1（行号不随 zoom 变）。
#[gpui::test]
async fn paged_zoom_keeps_anchored_row_on_screen(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 5]);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let l1 = paged_fit_layout(&holder, cx);
    assert_eq!(l1.rows, 3, "Facing 5 页 → 3 行");
    // 滚到行 1 顶（内容顶 = row_top[1]，非末行不超量程）。
    let row1_top = l1.row_top[1];
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.scroll.set_offset(gpui::point(px(0.), px(-row1_top)));
        });
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 缩放前首可见行 = 1。
    let (r0_before, _) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = v.paged_layout_cell.borrow();
        let l = l.as_ref().unwrap();
        let zoom = v.zoom.max(0.01);
        let top = f32::from(-v.scroll.offset().y).max(0.0);
        let vh = f32::from(v.scroll.bounds().size.height) / zoom;
        l.first_visible_row(-(top / zoom), vh).unwrap()
    });
    assert_eq!(r0_before, 1, "缩放前首可见行应为 1");
    // zoom → 2.0（精确锚重锚）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_zoom_abs(2.0, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 缩放后首可见行仍 = 1。
    let (r0_after, content_top_after) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = v.paged_layout_cell.borrow();
        let l = l.as_ref().unwrap();
        let zoom = v.zoom.max(0.01);
        let top = f32::from(-v.scroll.offset().y).max(0.0);
        let vh = f32::from(v.scroll.bounds().size.height) / zoom;
        (l.first_visible_row(-(top / zoom), vh).unwrap().0, top)
    });
    assert_eq!(
        r0_after, 1,
        "缩放后首可见行仍应为 1（精确锚不跳行），实际 {r0_after}"
    );
    // 内容顶应 ≈ row_top[1]×2 = 1464（行内 0% 锚）。
    let l2 = paged_fit_layout(&holder, cx);
    let want_top = l2.row_top[1] * 2.0;
    assert!(
        (content_top_after - want_top).abs() < 2.0,
        "缩放后内容顶应≈{want_top}（行 1 顶×2），实际 {content_top_after}"
    );
}

/// R2/R3：分页阅读进度往返（Facing）——滚到行 0 中部 (page=0, frac=0.5) →
/// reading_progress 读 → set_restore_anchor + restore_pending 应用 → 重新
/// reading_progress ≈ 原值（往返误差小）。
#[gpui::test]
async fn paged_reading_progress_restore_roundtrip(cx: &mut TestAppContext) {
    const COLS: usize = 2;
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let l = paged_fit_layout(&holder, cx);
    // 滚到行 0 中部（frac=0.5）：行 0 满两页、非末行（行 1 是末行，中部会超
    // paged_max_scroll → 夹失真），故用行 0。
    let test_row = 0usize;
    let frac_target = 0.5f32;
    let sy = l.row_top[test_row] + l.row_height(test_row) * frac_target;
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.scroll.set_offset(gpui::point(px(0.), px(-sy)));
        });
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 读阅读进度（分页分支）。
    let (page, frac_read, zoom) = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("应读到进度")
    });
    // 演算（K177）：行 0 首页 = row_page_start[0] = 0 × cols = 0；frac ≈ 0.5。
    assert_eq!(page, test_row * COLS, "行 0 首页应 = 0, 实际 {page}");
    assert!(
        (frac_read - frac_target).abs() < 0.01,
        "frac 应≈0.5，实际 {frac_read}"
    );
    // 恢复：set_restore_anchor + 手动塞 restore_pending（测试夹具不走 apply_loaded）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.set_restore_anchor(page, frac_read, zoom);
            v.restore_pending = Some((page, frac_read));
            v.zoom = zoom;
        });
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 重新读 → 应 ≈ 原值（往返误差小）。
    let (page2, frac2, _) = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("恢复后应读到进度")
    });
    assert_eq!(page2, page, "恢复后 page 应不变：{page} vs {page2}");
    assert!(
        (frac2 - frac_read).abs() < 0.01,
        "恢复后 frac 应≈原值：{frac_read} vs {frac2}"
    );
}

/// 网格往返（Facing → 网格 → Continuous）保持阅读页码（2026-12-02 跳页根因判别，K177）：
/// `set_grid_mode(true)` 若在 `grid_mode` 翻转**后**才取 `reading_progress()`——翻转后
/// `paged_mode_active()` 为 false、走**连续分支**用 Facing 几何的阅读 scroll 反算页码
/// （Facing 行高远小于连续页高）→ 页码远小（单列 40 → 双页 39 → 网格 ≈9 → 单列 ≈10）。
/// 修复：`grid_entry_reading` 在翻转**前**捕获阅读锚（几何=当前阅读模式），网格态
/// `reading_progress/current_page` 直接返回它（阅读 scroll 网格内不移动）；退出网格 /
/// 结构性重载 / 关档清空（旋转重载保留）。**撤修复 = 红**：步骤 3/4 的页码断言全部
/// 落在 ≈9/10 而非 39/40。
///
/// 夹具说明：`open_paged_host_pages` 的 viewer `worker=None`，`ensure_window` 在
/// `worker.is_none()` 守卫早退 → `apply_restore_pending` 不自动跑（真实 app 有 worker 会
/// 自动落位）。故步骤 2/4 用同为真实 API 的 `scroll_to_page(39)` 复现 restore 的落点
/// （数学同式：r=page/cols、col=page%cols、行顶对齐，见 `scroll_to_page` 分页分支与
/// `apply_restore_pending`）；步骤 4 的关键红点改为断言 **`set_page_mode` 捕获进
/// `restore_pending` 的锚**——这正是真实 app 里决定「网格切回单列落哪页」的机制
/// （`set_page_mode` 先 `reading_progress()` 捕获、后 `set_grid_mode(false)`）。
#[gpui::test]
async fn grid_roundtrip_from_facing_preserves_reading_page(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 80]);
    // 步骤 1：Continuous（默认）定位到索引 39（第 40 页）顶对齐。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(39));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (p0, c0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.reading_progress().map(|x| x.0),
            v.current_page().map(|x| x.0),
        )
    });
    eprintln!("DIAG 步骤1 连续 page39: reading={p0:?} current={c0:?}");
    assert_eq!(
        p0,
        Some(39),
        "前置：连续 scroll_to_page(39) 后 reading_progress 应 = 39"
    );
    assert_eq!(c0, Some(40), "前置：连续 current_page 应 = 40（1 基）");

    // 步骤 2：切 Facing + 分页布局落位 → 用 scroll_to_page(39) 复现真实 restore 落点
    //（r=39/2=19、sticky col=1、行顶对齐）→ 记下 facing reading 页。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(39));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let facing = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.reading_progress(), v.current_page())
    });
    let (facing_page, facing_frac, _) = facing.0.expect("Facing 应读到进度");
    eprintln!(
        "DIAG 步骤2 Facing: reading=({facing_page}, {facing_frac:.3}) current={:?}",
        facing.1.map(|x| x.0)
    );
    assert_eq!(
        facing_page, 39,
        "Facing 应还原同一页 39（K177：r=39/2=19、sticky col=1 → row_page_start[19]+1=39）"
    );
    assert!(
        facing_frac < 0.01,
        "步骤2 顶对齐 frac 应≈0，实际 {facing_frac}"
    );

    // 步骤 3：进入网格（翻转前捕获阅读锚）。
    // `grid_pending_entry_page` 会被 `ensure_window_grid` 首帧消费清空 → 刷新前先读。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_grid_mode(true, cx));
    });
    let pending_before = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_pending_entry_page
    });
    eprintln!("DIAG 步骤3 网格 pending_before: {pending_before:?}");
    assert_eq!(
        pending_before,
        Some(39),
        "网格入口待定位页应为 39（翻转前捕获；撤修复 = 连续分支误读 Facing scroll ≈9 = 红）"
    );
    // 网格滚动不碰阅读 scroll → 阅读位置恒为入场锚；reading_progress/current_page 纯状态
    // 直读锚即可（再泵几帧确保布局稳定、无副作用）。
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (g_rp, g_cp) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.reading_progress(), v.current_page())
    });
    eprintln!(
        "DIAG 步骤3 网格态: reading={:?} current={:?}",
        g_rp.map(|x| x.0),
        g_cp.map(|x| x.0)
    );
    assert_eq!(
        g_rp.map(|x| x.0),
        Some(facing_page),
        "网格态 reading_progress 页应 = 入场 facing 页（{facing_page}）；撤修复 ≈9 = 红"
    );
    assert_eq!(
        g_cp.map(|x| x.0),
        Some(facing_page + 1),
        "网格态 current_page（1 基）应 = {}；撤修复 ≈10 = 红",
        facing_page + 1
    );

    // 步骤 4：网格态直接切 Continuous。关键红点 = `set_page_mode` 在 `set_grid_mode(false)`
    // **之前**用 reading_progress 捕获的 `restore_pending` 锚必须 = 网格入场锚 (39, ~0)——
    // 这正是真实 app 决定「切回单列落哪页」的机制（`apply_restore_pending` 按此锚落位）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Continuous, cx));
    });
    let pending_after = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.restore_pending
    });
    eprintln!("DIAG 步骤4 网格切出 restore_pending: {pending_after:?}");
    assert_eq!(
        pending_after.map(|x| x.0),
        Some(39),
        "网格→Continuous 捕获的 restore_pending 锚应 = 39（撤修复 = 网格态连续分支误读 ≈9 = 红）"
    );
    assert!(
        pending_after.is_some_and(|(_, f)| f < 0.01),
        "锚 frac 应≈0（入场顶对齐），实际 {pending_after:?}"
    );
    // 夹具 worker=None → ensure_window 不跑 apply_restore_pending；按其所用的同一逆公式
    //（连续：sy = tops[k] + frac·disp_h，frac≈0 → scroll_to_page(39) 顶对齐精确等效）手动
    // 落地，断言**可见症状** current_page 回 40。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(39));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (c1, r1) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.current_page().map(|x| x.0),
            v.reading_progress().map(|x| x.0),
        )
    });
    eprintln!("DIAG 步骤4 回单列: reading={r1:?} current={c1:?}");
    assert_eq!(
        c1,
        Some(40),
        "网格→Continuous 往返后 current_page 应回 40（撤修复 = ≈10 = 红）"
    );
    assert_eq!(
        r1,
        Some(39),
        "网格→Continuous 往返后 reading_progress 应回 39"
    );
}

/// P2 判别（K201，2026-11-30 用户反馈「重开 PDF 不保留上次缩放」修复）：`apply_restore_anchor`
/// 消费恢复锚时**只恢复阅读位置（页 + 页内进度）、zoom 重置为 1.0（fit-width 适配宽基准）**、
/// 存档 zoom 被忽略、锚被消费。撤掉修复（恢复读回 `self.zoom = 存档 zoom`）= 红（zoom==2.7）。
#[gpui::test]
async fn reopen_restore_anchor_resets_zoom_to_fit_width(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx); // 已加载（dims 非空）
    let (page, frac, saved_zoom) = (2usize, 0.42f32, 2.7f32);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.set_restore_anchor(page, frac, saved_zoom);
            v.apply_restore_anchor();
        });
    });
    let (zoom, pending, anchor) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.zoom, v.restore_pending, v.restore_anchor)
    });
    assert_eq!(
        zoom, 1.0,
        "重开 zoom 应重置为 fit-width 1.0（存档 {saved_zoom}）"
    );
    assert_eq!(pending, Some((page, frac)), "重开应恢复页 + 页内进度");
    assert!(anchor.is_none(), "恢复锚应已被消费");
}

/// P1 判别（K201/K173，2026-11-30 用户反馈「放大缩小不居中、滚动后才回中」修复）：
/// **非溢出档 Ctrl+滚轮缩放 = 视口中心锚**（Folio 语义）——页内容宽 ≤ 视口时不随鼠标
/// 平移：横向页列恒居中（`x_zoom_offset==0`、页中列对位视口中心）且纵向「视口中心对应的
/// 文档 y」缩放前后不动。鼠标屏位刻意离开**视口中心**（判别：若走鼠标锚则两者结果不同）。
/// 撤掉修复（恢复鼠标锚：非溢出横向带 x 偏移 + 纵向按鼠标 y）→ 红。
#[gpui::test]
async fn zoom_nonoverflow_center_anchor_recenters(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx); // 连续 3 页 A4，视口 1000×700，base_w=840
    // 基座：zoom=1（页宽 840 < 视口 1000 → 非溢出）+ 滚到第 1 页中段（上下留余量防 clamp）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_zoom_abs(1.0, cx);
            v.scroll_to_page(1);
            v.scroll_to_top_px(1450.0);
            cx.notify();
        });
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 前提取证：视口几何 + 鼠标屏位（页内偏右点，x/y 均离开视口中心 → 判别有意义）。
    let (page, dim, m, sy0, w0, tops0, dims0, left, top, vw, vh) = cx.update(|w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.scroll.bounds();
        let vw = b.size.width.as_f32();
        let vh = b.size.height.as_f32();
        let sy = f32::from(-v.scroll.offset().y).max(0.0);
        let page = first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
        let dim = v.dims[page];
        let m = v.pt_to_window(w, page, dim.0 * 0.7, dim.1 * (1.0 - 0.25));
        (
            page,
            dim,
            m,
            sy,
            v.page_width(),
            v.page_tops.clone(),
            v.dims.clone(),
            b.left().as_f32(),
            b.top().as_f32(),
            vw,
            vh,
        )
    });
    let m_x = m.x.as_f32();
    let m_y = m.y.as_f32();
    let cx_w = left + vw / 2.0;
    let cy_w = top + vh / 2.0;
    assert!(
        vw > 800.0 && (vh - 700.0).abs() < 30.0,
        "前提：视口应 ≈1000×700（实况 {vw:.0}×{vh:.0}）"
    );
    assert!(
        (m_x - cx_w).abs() > 60.0,
        "前提：鼠标 x 应离开视口中心（m_x={m_x:.1} center={cx_w:.1}）→ 判别有意义"
    );
    assert!(
        (m_y - cy_w).abs() > 40.0,
        "前提：鼠标 y 应离开视口中心（m_y={m_y:.1} center={cy_w:.1}）→ 判别有意义"
    );
    // 真实 Ctrl+滚轮放大一档（鼠标焦点路径）。
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: m,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(240.))),
        modifiers: gpui::Modifiers {
            control: true,
            ..Default::default()
        },
        ..Default::default()
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (z1, w1, xoff1, sy1, tops1, total1) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.zoom,
            v.page_width(),
            v.x_zoom_offset,
            f32::from(-v.scroll.offset().y).max(0.0),
            v.page_tops.clone(),
            v.total_height,
        )
    });
    assert!(z1 > 1.0 + 1e-4, "放大应生效 zoom=1 → {z1}");
    assert!(
        w1 + 2.0 * PAGE_PAD_X <= vw + 1e-3,
        "前提：一档后仍非溢出（页宽 {w1:.1} < 视口 {vw:.1}）"
    );
    // ① 页列居中：x_zoom_offset == 0（旧鼠标锚实现带 ≈(w1−w0)(fx−0.5)，红）。
    assert!(
        xoff1.abs() <= 1e-3,
        "非溢出缩放后页列应居中（x_zoom_offset==0）：off={xoff1:.3}"
    );
    // 页中列对位视口中心（K138 真实对位量，旧实现带 xoff → 偏）。
    let mid_x = cx.update(|w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.pt_to_window(w, page, dim.0 * 0.5, dim.1 * (1.0 - 0.25))
            .x
            .as_f32()
    });
    assert!(
        (mid_x - cx_w).abs() < 1.0,
        "非溢出缩放后页中列应居中（mid_x={mid_x:.1} center={cx_w:.1}）"
    );
    // ② 纵向视口中心锚：独立推导「视口中心所在页 K 的页内相对位置锚」→ 对拍实际 sy。
    let ratio = w1 / w0;
    let cy = sy0 + vh / 2.0;
    let k = first_visible_page(&dims0, &tops0, w0, cy);
    let top0 = tops0.get(k).copied().unwrap_or(0.0);
    let h0 = display_height(dims0[k], w0).max(f32::EPSILON);
    let frac = ((cy - top0) / h0).clamp(0.0, 1.0);
    let new_center = tops1.get(k).copied().unwrap_or(top0 * ratio) + frac * (h0 * ratio);
    let expected = (new_center - vh / 2.0).clamp(0.0, (total1 - vh).max(0.0));
    assert!(
        (sy1 - expected).abs() < 1.5,
        "非溢出纵向应锚视口中心：expected={expected:.2} actual={sy1:.2}（K={k} cy={cy:.1} f={frac:.2} r={ratio:.4}）"
    );
}

/// R6：分页缩放使 cell_w 变 → WindowSig 变化（静态帧门不早退）。
#[gpui::test]
async fn paged_window_sig_changes_on_cell_width(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let sig_before = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let pw = v.page_width();
        let vh = f32::from(v.scroll.bounds().size.height);
        WindowSig::of(v, f32::from(-v.scroll.offset().y), pw, 1.0, vh)
    });
    // 缩放 → cell_w 变 → sig 变。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_zoom_abs(2.0, cx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let sig_after = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let pw = v.page_width();
        let vh = f32::from(v.scroll.bounds().size.height);
        WindowSig::of(v, f32::from(-v.scroll.offset().y), pw, 1.0, vh)
    });
    assert_ne!(
        sig_before, sig_after,
        "缩放使 cell_w 变 → WindowSig 必变（静态帧门不早退）"
    );
    // 额外：paged_cell_w 维非 0（分页激活）。
    assert!(
        sig_after.paged_cell_w != 0,
        "分页激活时 paged_cell_w 应非 0"
    );
}

/// 双页模式（Facing）= 连续自由滚动：zoom 0.5 视口纵向同压行 0/行 1 → **页 0/1/2 全部
/// 物化**且位置 = 期望矩形（K177：矩形 = cell_rect×zoom 经 [`expected_display_rect`] 独立
/// 重算）。旧行为只渲首行两页、不露页 2（「绝不露下一行」），本测试锁新语义的反面。
/// 演算（K177）：zoom0.5 时 vh_fit = 700/0.5 = 1400 > 行 1 顶距（705.04−20=685.04）→
/// 行 1 真可见 → 渲染窗 = 全可见行 (0,1) ± 缓冲 → 页 2 物化。
#[gpui::test]
async fn paged_facing_free_scroll_materializes_both_rows(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_zoom_abs(0.5, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 三页全部物化（行 0 双页 + 行 1 单页），且各卡内容矩形 = 期望矩形。
    for page in 0usize..3 {
        let got = paged_card_content_rect(&holder, cx, page)
            .expect("双页 zoom0.5 连续自由滚动应物化页 {page}");
        let exp = expected_display_rect(&holder, cx, 2, page).expect("期望矩形");
        assert!(
            (got.0 - exp.0).abs() < 0.6
                && (got.1 - exp.1).abs() < 0.6
                && (got.2 - exp.2).abs() < 0.6
                && (got.3 - exp.3).abs() < 0.6,
            "页 {page} 渲染卡应 = paged_display_rect 期望 {exp:?}，实际 {got:?}"
        );
    }
}

/// R7-bug2：双页模式缩小到 zoom 0.5，整行两页应在视口内水平居中（spread 中心 ≈ 视口中心）。
#[gpui::test]
async fn paged_facing_zoom_out_centered(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_zoom_abs(0.5, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let vw = cx.update(|_w, cx| {
        f32::from(
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .scroll
                .bounds()
                .size
                .width,
        )
    });
    let e0 = expected_display_rect(&holder, cx, 2, 0).expect("页 0");
    let e1 = expected_display_rect(&holder, cx, 2, 1).expect("页 1");
    let g0 = paged_card_content_rect(&holder, cx, 0).expect("卡 0");
    let g1 = paged_card_content_rect(&holder, cx, 1).expect("卡 1");
    assert!(
        (g0.0 - e0.0).abs() < 0.6 && (g1.0 - e1.0).abs() < 0.6,
        "双页 zoom0.5 卡位应≈期望"
    );
    // 整行 spread 中心 = (左卡左 + 右卡右)/2 ≈ 视口中心。
    let spread_center = (g0.0 + (g1.0 + g1.2)) / 2.0;
    assert!(
        (spread_center - vw / 2.0).abs() < 1.0,
        "双页 zoom0.5 整行应水平居中 {:.1}，实际 {:.2}",
        vw / 2.0,
        spread_center
    );
}

/// R7-K153 封口：分页下渲染卡 debug_bounds 与 `paged_display_rect`（经 `expected_display_rect`
/// 独立重算）一致；且对该卡中心 simulate 命中 → 命中同页（render/hit 同源，防两路径分叉）。
#[gpui::test]
async fn paged_display_rect_matches_render_and_hit(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 缩小到 0.5 使几何与 zoom=1 明显不同（封口非平凡）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_zoom_abs(0.5, cx));
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    for page in 0usize..2 {
        let exp = expected_display_rect(&holder, cx, 2, page).expect("期望矩形");
        let got = paged_card_content_rect(&holder, cx, page).expect("卡应物化");
        assert!(
            (got.0 - exp.0).abs() < 0.6
                && (got.1 - exp.1).abs() < 0.6
                && (got.2 - exp.2).abs() < 0.6
                && (got.3 - exp.3).abs() < 0.6,
            "页 {page} 渲染卡应 = paged_display_rect 期望 {exp:?}，实际 {got:?}"
        );
        // 卡中心（内容坐标）→ 窗口坐标（逆 window_to_pt：加滚动容器原点与偏移）→ 命中。
        let center_cx = exp.0 + exp.2 / 2.0;
        let center_cy = exp.1 + exp.3 / 2.0;
        let (bl, bt, offx, offy) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.scroll.bounds();
            (
                b.left().as_f32(),
                b.top().as_f32(),
                f32::from(v.scroll.offset().x),
                f32::from(v.scroll.offset().y),
            )
        });
        let click = gpui::point(px(bl + center_cx + offx), px(bt + center_cy + offy));
        let hit = cx.update(|w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .window_to_pt(w, click)
        });
        assert_eq!(
            hit.map(|(p, _, _)| p),
            Some(page),
            "页 {page} 卡中心命中应为该页（render/hit 同源）"
        );
    }
}
