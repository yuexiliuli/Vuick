use super::*;

#[gpui::test]
async fn grid_enter_renders_container_with_derived_virtualized_cards(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let pdf_path = test_util::test_pdf_paths()[1].clone(); // pdf测试2.pdf：长文多页
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应在 600 帧内加载完成");
    enter_grid(&holder, cx);

    // 手算期望（渲染同口径）：网格滚动容器布局 bounds + 同常量 + 同纯函数
    let ((start, end), expect_count, n) = { expected_grid_band(&holder, cx, 0.0) };
    assert!(n > 120, "夹具应足量页（pdf测试2.pdf），实际 {n}");
    assert!(
        expect_count < n,
        "行带虚拟化：物化卡数应远小于总页数（{expect_count} < {n}）"
    );

    // 容器在 DOM，物化区间/卡数 == GridLayout 派生值
    assert!(cx.debug_bounds("pdf-grid").is_some(), "网格容器应渲染");
    assert!(
        cx.debug_bounds("pdf-grid-scroll").is_some(),
        "网格滚动容器应渲染"
    );
    let (range, drawn) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.obs.grid_last_range.get(), v.obs.grid_last_drawn.get())
    });
    assert_eq!(
        range,
        (start, end),
        "可视带应等于 GridLayout 派生区间 {start}..={end}"
    );
    assert_eq!(
        drawn, expect_count,
        "物化卡数应等于 GridLayout 派生数（首屏可视行 +±1 缓冲）"
    );
    // 带内卡在 DOM、可视带外页不物化（静态选择器：页 100 恒在带外）
    assert!(
        cx.debug_bounds("pdf-grid-item-0").is_some(),
        "带内首卡应在场"
    );
    assert!(
        cx.debug_bounds("pdf-grid-item-100").is_none(),
        "可视带外页（100）不应物化任何 DOM（虚拟化）"
    );
}

#[gpui::test]
async fn grid_double_click_card_exits_and_jumps_to_page(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let pdf_path = test_util::test_pdf_paths()[1].clone();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(&holder, cx);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());

    // 双击「第 2 张卡」（页下标 1）中心 → 退出网格 + 单列跳转到该页（wave3 跳页语义迁到双击）
    let c1 = cx
        .debug_bounds("pdf-grid-item-1")
        .expect("带内第 2 卡应在场")
        .center();
    // Path-K B6（P1）：退出网格**保留**缩略图缓存（紧凑不清空）——先等网格缩略图就位、
    // 记退出前缓存槽数，退出后断言「不减少（保留）」且仅在途清空。
    pump_until(&holder, cx, 120, |v| !v.grid_thumbs.is_empty());
    let thumbs_before =
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_thumbs.len());
    assert!(thumbs_before > 0, "前置：网格缩略图应已入槽");
    simulate_grid_double_click(cx, c1);
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let (mode, cur) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_mode(), v.current_page())
    });
    assert!(!mode, "双击卡应退出网格模式");
    assert_eq!(
        cur,
        Some((2, n)),
        "双击第 2 张卡（0 基 1）后单列首见页应为 1 基 2，实际 {cur:?}"
    );
    // Path-K B6（P1）语义翻转：退出**保留**缓存（重入零重派）、仅在途请求清空。异步
    // worker 期间新缩略图仍可陆续入槽 → 断言「不减少」而非相等。
    let (thumbs, pending) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_thumbs.len(), v.pending_grid.len())
    });
    assert!(
        thumbs >= thumbs_before,
        "退出网格应保留网格缩略图缓存（B6 P1；恢复清空 = 红，重入必重派）thumbs={thumbs} before={thumbs_before}"
    );
    assert_eq!(pending, 0, "退出网格应清空在途网格请求");
}

/// 普通**单击**卡（无修饰、click_count==1）→ 切换该页选中态且**留在网格**（不退出、
/// 不跳页）；再单击同卡 → 取消选中（toggle）。对应「单击选中」交互契约。
#[gpui::test]
async fn grid_single_click_selects_card_stays_in_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let pdf_path = test_util::test_pdf_paths()[1].clone();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(&holder, cx);
    // 普通单击卡 1（0 基）中心 → 选中该页 + 仍网格模式（不退出、不跳页）
    let c1 = cx
        .debug_bounds("pdf-grid-item-1")
        .expect("带内卡应在场")
        .center();
    cx.simulate_click(c1, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, count, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(1), v.grid_selected_count(), v.grid_mode())
    });
    assert!(selected, "普通单击应选中页 1");
    assert_eq!(count, 1, "选中计数应为 1");
    assert!(mode, "普通单击不应退出网格（留在网格）");
    // 再普通单击同卡 → 取消选中（toggle），仍网格模式
    cx.simulate_click(c1, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, count, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(1), v.grid_selected_count(), v.grid_mode())
    });
    assert!(!selected, "再次普通单击应取消选中（toggle）");
    assert_eq!(count, 0, "取消后计数为 0");
    assert!(mode, "取消选中后仍应在网格模式");
}

/// item 3：网格缩放——卡宽由**独立网格缩放 `grid_zoom`** 派生（`GRID_CARD_WIDTH ×
/// grid_zoom`），**与阅读 `self.zoom` 互不影响**。程序化 `set_grid_zoom(×2)` → 卡宽/列数
/// 按新 grid_zoom 变化、`self.zoom` **不变**、仍停留网格模式、可视页集合随新布局更新、
/// 旧分桶缩略图保留作桥、按新分桶重取替换（R-C）。反向：网格内 `set_zoom`（阅读缩放）
/// 不联动卡宽（卡宽仍按 grid_zoom）。期望值用「渲染同口径」手算（K177）：目标布局 =
/// `grid_layout(dims, GRID_CARD_WIDTH×grid_zoom, …)` 同公式推导（放大 ⇒ 列数减少），
/// 不自揣测。
#[gpui::test]
async fn grid_zoom_resizes_cards_and_refetches_thumbnails(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (vw, vh, n, dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        (
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            v.dims.len(),
            v.dims.clone(),
        )
    });
    assert!(n > 120, "夹具应足量页（pdf测试2.pdf），实际 {n}");
    // 前置：初始卡宽 = 140×grid_zoom（grid_zoom 默认 1.0），阅读 self.zoom 独立为 1.0。
    let (gz0, rz0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_zoom, v.zoom)
    });
    assert!(
        (gz0 - 1.0).abs() < 1e-6 && (rz0 - 1.0).abs() < 1e-6,
        "前置：grid_zoom/阅读 zoom 初始均 1.0：grid={gz0} read={rz0}"
    );
    // 手算目标几何（K177）：grid_zoom=2.0 ⇒ 卡宽 280，列数 = floor((vw-2·pad+gap)/(280+gap)) < 基线列数。
    let grid_zoom = 2.0f32;
    let target_w = GRID_CARD_WIDTH * grid_zoom;
    let layout_before = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, vw);
    let layout_after = grid_layout(&dims, target_w, GRID_GAP, GRID_PADDING, vw);
    assert_ne!(layout_after.cols, layout_before.cols, "×2 缩放后列数应变化");
    assert!(
        layout_after.cols < layout_before.cols,
        "放大后列数应变少（卡变宽）"
    );
    let band_after = grid_visible_range(&layout_after, 0.0, vh).expect("缩放后首屏应有可视带");

    // 网格模式程序化缩放：set_grid_zoom(×2)（doc(hidden) 测试面）→ 卡宽派生 + 跨桶
    // 清旧缩略图（下一帧 ensure_window_grid 按新卡宽重取）；阅读 self.zoom 不变。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_zoom(grid_zoom, cx);
        });
    });
    // 等渲染带收敛：headless 重绘经 park 异步落到 render 帧（`grid_last_range` 由
    // render_pdf_grid 每帧按当前卡宽写），轮询至数值稳定 = 新布局真正接管。
    let mut got_band = false;
    for _ in 0..60 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let band = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .grid_last_range
                .get()
        });
        if band == band_after {
            got_band = true;
            break;
        }
    }
    assert!(
        got_band,
        "缩放后网格渲染带应收敛到新布局派生区间 {band_after:?}"
    );
    let (card_w, mode, vis_range, gz1, rz1) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_card_width(),
            v.grid_mode(),
            v.obs.grid_last_range.get(),
            v.grid_zoom,
            v.zoom,
        )
    });
    assert!(
        (card_w - target_w).abs() < 1e-3,
        "缩放后卡宽应 = 140×2=280，实际 {card_w}"
    );
    assert!(mode, "网格缩放应停留网格模式（不退出、不跳页）");
    assert_eq!(vis_range, band_after, "缩放后可视页集合 = 新布局派生区间");
    assert!(
        (gz1 - grid_zoom).abs() < 1e-4,
        "set_grid_zoom 应改 grid_zoom：{gz1}"
    );
    assert!(
        (rz1 - 1.0).abs() < 1e-6,
        "网格 set_grid_zoom 不得改阅读 zoom（独立缩放）：{rz1}"
    );
    // 效果断言：跨桶缩放**保留旧桶缩略图作桥**（不清空），下一帧按新分桶重取
    // **替换**桥——轮询直到出现当前桶图（bucket == grid_bucket_width(280) = 288）。
    // 不确定 worker 时序 → 推进虚拟时钟 + 少量真实等待轮询，与既有缩略图测试同姿势。
    let bucket_new = grid_bucket_width(target_w);
    let mut got = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        got = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_thumbs
                .values()
                .any(|t| t.bucket == bucket_new)
        });
        if got {
            break;
        }
    }
    assert!(
        got,
        "缩放后缩略图应按新分桶重取替换桥（bucket == {bucket_new}）"
    );

    // 反向独立性：网格内程序化改**阅读** zoom（set_zoom）×1.5 → 卡宽仍按 grid_zoom
    // （不变）、仅 self.zoom 变化、仍停留网格（卡宽不被阅读缩放联动）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.set_zoom(1.5);
        });
    });
    let (card_after_read, read_after, mode2) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_card_width(), v.zoom, v.grid_mode())
    });
    assert!(
        (read_after - 1.5).abs() < 1e-3,
        "set_zoom 应改阅读 zoom：{read_after}"
    );
    assert!(
        (card_after_read - target_w).abs() < 1e-3,
        "阅读 set_zoom 不应联动网格卡宽（仍按 grid_zoom）：{card_after_read}"
    );
    assert!(mode2, "阅读 set_zoom 不应退出网格");
}

/// item 3b：网格 **Ctrl+滚轮** 交互分支（input.rs `on_scroll_wheel` 网格臂）——真实
/// 输入路径（非程序化 `set_grid_zoom`）。gpui 测试平台可派发真实 `ScrollWheelEvent`（带 ctrl
/// 修饰键，同单列 `pdf_ctrl_wheel_zooms_in_out`）。断五件事：
/// 1) 卡宽按 **grid_zoom** 步进派生（`GRID_CARD_WIDTH × grid_zoom`，140×1.12 手算）；
/// 2) **独立性**：`self.zoom`（阅读缩放）**不变**——网格缩放与阅读缩放解耦；
/// 3) `grid_scroll` 偏移按 `ratio = new_card/old_card` **同比重锚**（offset×ratio）；
/// 4) 网格模式保持（不退出、不跳页）；
/// 5) 普通（无 ctrl）滚轮不缩放（grid_zoom/阅读 zoom/卡宽都不变）且照常垂直滚动（未被拦截）。
#[gpui::test]
async fn grid_ctrl_wheel_zooms_cards_reanchors_scroll_and_keeps_mode(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：给网格一个非零滚动偏移（滚到第 3 行顶），供缩放重锚断言（offset × ratio 同比）。
    let off_target = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        layout.row_top[2]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll
                .set_offset(gpui::point(px(0.), px(-off_target)));
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (gz0, read0, card0, off0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_zoom,
            v.zoom,
            v.grid_card_width(),
            v.grid_scroll.offset(),
        )
    });
    let sy0 = f32::from(-off0.y);
    assert!(
        sy0 > 0.0,
        "前置：网格应处于非零滚动（滚到第 3 行顶），实际 {sy0}"
    );
    assert!(
        (gz0 - 1.0).abs() < 1e-6,
        "前置：grid_zoom 初始应为 1.0，实际 {gz0}"
    );
    assert!(
        (read0 - 1.0).abs() < 1e-6,
        "前置：阅读 zoom 初始应为 1.0，实际 {read0}"
    );

    // Ctrl+向上滚一档（delta_y=240 → factor=1+ZOOM_STEP=1.12）→ grid_zoom 步进衍生卡宽、
    // 滚动同比重锚；阅读 zoom **保持不变**（独立性）。
    cx.simulate_event(grid_zoom_wheel(true, 240.0));
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (gz1, read1, card1, off1, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_zoom,
            v.zoom,
            v.grid_card_width(),
            v.grid_scroll.offset(),
            v.grid_mode(),
        )
    });
    let ratio = card1 / card0;
    assert!(gz1 > gz0, "Ctrl+向上滚应放大 grid_zoom：{gz0} → {gz1}");
    assert!(
        (card1 - GRID_CARD_WIDTH * gz1).abs() < 1e-3,
        "缩放后卡宽应 = 140×grid_zoom，实际 {card1}"
    );
    assert!(
        (read1 - read0).abs() < 1e-6,
        "网格 Ctrl+滚轮不得改阅读 zoom（独立缩放）：{read0} → {read1}"
    );
    let exp_sy = sy0 * ratio;
    let got_sy = f32::from(-off1.y);
    assert!(
        (got_sy - exp_sy).abs() < 2.0,
        "Ctrl 缩放后网格滚动应同比重锚（offset×ratio）：{sy0}×{ratio:.3}={exp_sy:.1}，实际 {got_sy:.1}"
    );
    assert!(mode, "Ctrl 缩放应停留网格模式（不退出、不跳页）");

    // 普通滚轮（无 Ctrl）→ 不缩放（grid_zoom/阅读 zoom/卡宽都不变），且照常垂直滚动（不拦截）。
    let (gz_before, read_before, card_before) = (gz1, read1, card1);
    let off_before = f32::from(-off1.y);
    cx.simulate_event(grid_zoom_wheel(false, -120.0));
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (gz2, read2, card2, off2) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_zoom,
            v.zoom,
            v.grid_card_width(),
            v.grid_scroll.offset(),
        )
    });
    assert!(
        (gz2 - gz_before).abs() < 1e-6,
        "普通滚轮不应缩放 grid_zoom：{gz_before} → {gz2}"
    );
    assert!(
        (read2 - read_before).abs() < 1e-6,
        "普通滚轮不应改阅读 zoom：{read_before} → {read2}"
    );
    assert!(
        (card2 - card_before).abs() < 1e-3,
        "普通滚轮不应改卡宽：{card_before} → {card2}"
    );
    assert!(
        f32::from(-off2.y) > off_before,
        "普通滚轮应垂直下滚（未被缩放拦截）：{off_before} → {}",
        f32::from(-off2.y)
    );
}

/// item 3b'：**网格缩放列数钳制**（K167 本线）——Ctrl+滚轮把 `grid_zoom` 推到当前视口
/// 宽的钳界（[z_min, z_max]，见 `grid_zoom_limits_for_cols`）即**停止**：放大极限恒 2 列
/// （不可能到 1）、缩小极限恒 9 列（不可能到 10+）。期望列数用「渲染同口径」公式自洽
/// 推导（K177：钳界来自同口径纯函数；列数 = `grid_layout` 同公式）。
#[gpui::test]
async fn grid_ctrl_wheel_clamps_columns_to_two_and_nine(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：渲染同口径 vw（与 render/tiles/set_grid_zoom 同一来源 = grid_scroll bounds 宽）。
    let (vw, gz0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_scroll.bounds().size.width.as_f32(), v.grid_zoom)
    });
    assert!(vw > 100.0, "前置：网格视口宽应有效：{vw}");
    let (z_min, z_max) = grid_zoom_limits_for_cols(
        GRID_CARD_WIDTH,
        GRID_GAP,
        GRID_PADDING,
        vw,
        GRID_MAX_COLS,
        GRID_MIN_COLS,
    );
    assert!(z_min < z_max, "前置：钳区间应有效：[{z_min}, {z_max}]");
    assert!(
        (gz0 - 1.0).abs() < 1e-6,
        "前置：grid_zoom 初始应为 1.0：{gz0}"
    );

    // ① 放大：连滚大档（factor=1+ZOOM_STEP=1.12）直到 grid_zoom 不再增长（钳到 z_max）。
    let wheel_until_stable = |cx: &mut VisualTestContext, delta: f32| {
        let mut prev = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_zoom);
        let mut gz = prev;
        for _ in 0..200 {
            cx.simulate_event(grid_zoom_wheel(true, delta));
            for _ in 0..3 {
                let _ = cx.refresh();
                cx.run_until_parked();
            }
            let next = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_zoom);
            gz = next;
            if (next - prev).abs() < 1e-6 {
                break;
            }
            prev = next;
        }
        gz
    };
    let gz_up = wheel_until_stable(cx, 240.0);
    assert!(
        (gz_up - z_max).abs() < 1e-3,
        "放大应钳到 z_max={z_max}，实际 {gz_up}"
    );
    // 列数按「渲染同口径」= 2（不可能到 1 列）。
    let cols_up = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_layout(&v.dims, v.grid_card_width(), GRID_GAP, GRID_PADDING, vw).cols
    });
    assert_eq!(cols_up, 2, "放大极限应恒 2 列（不可能到 1 列）：{cols_up}");
    // 再滚一档放大也不应变化（已钉在上限）。
    let before = gz_up;
    cx.simulate_event(grid_zoom_wheel(true, 240.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let after = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_zoom);
    assert!(
        (after - before).abs() < 1e-6,
        "钉上限后放大不应变化：{before} → {after}"
    );

    // ② 缩小：连滚小档（factor=1/(1+ZOOM_STEP)）直到 grid_zoom 不再减少（钳到 z_min）。
    let gz_down = wheel_until_stable(cx, -240.0);
    assert!(
        (gz_down - z_min).abs() < 1e-3,
        "缩小应钳到 z_min={z_min}，实际 {gz_down}"
    );
    let cols_down = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_layout(&v.dims, v.grid_card_width(), GRID_GAP, GRID_PADDING, vw).cols
    });
    assert_eq!(
        cols_down, 9,
        "缩小极限应恒 9 列（不可能到 10 列）：{cols_down}"
    );
    // 再滚一档缩小也不应变化（已钉在下限）。
    let before = gz_down;
    cx.simulate_event(grid_zoom_wheel(true, -240.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let after = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_zoom);
    assert!(
        (after - before).abs() < 1e-6,
        "钉下限后缩小不应变化：{before} → {after}"
    );

    // 全程未退出网格 / 未跳页。
    let mode = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode());
    assert!(mode, "列数钳缩放应停留网格模式");
}

/// item 3b''：**视口宽变化归一化**（R4）——宽视口把网格缩放到放大上限后拉窄窗口
/// （新列数钳界收窄）→ `grid_zoom` 超标，下一帧经 `set_grid_zoom` 归一化回新界内
/// （同比重锚/跨桶桥随路生效），列数随新视口重收为 2。走真实 resize → render 路径。
#[gpui::test]
async fn grid_viewport_shrink_normalizes_zoom_to_new_column_bounds(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：宽视口（≈1500）下把 grid_zoom 推到列数钳上限 z_max(wide)=2.6。
    let vw_wide = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_scroll
            .bounds()
            .size
            .width
            .as_f32()
    });
    let (_, z_max_wide) = grid_zoom_limits_for_cols(
        GRID_CARD_WIDTH,
        GRID_GAP,
        GRID_PADDING,
        vw_wide,
        GRID_MAX_COLS,
        GRID_MIN_COLS,
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_zoom(100.0, cx); // 100 超上限 → 钳到 z_max(wide)
        });
    });
    let gz_before = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_zoom);
    assert!(
        (gz_before - z_max_wide).abs() < 1e-3,
        "前置：宽视口 set_grid_zoom(100) 应钳到 z_max(wide)={z_max_wide}，实际 {gz_before}"
    );
    // 拉窄窗口（800×900）：新列数钳界收窄（z_max(narrow) < z_max(wide)）。
    cx.simulate_resize(gpui::size(px(800.), px(900.)));
    // 轮询直到归一化 settle：resize → render(narrow) → set_grid_zoom → notify →
    // 下一帧 render 的链在 headless 需多拍收敛（每次轮询多刷几帧）。
    let mut vw_narrow = 1500.0;
    let mut gz_after = gz_before;
    let mut z_max_narrow = z_max_wide;
    for _ in 0..30 {
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        (vw_narrow, gz_after) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.grid_scroll.bounds().size.width.as_f32(), v.grid_zoom)
        });
        let (_, z_max) = grid_zoom_limits_for_cols(
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            vw_narrow,
            GRID_MAX_COLS,
            GRID_MIN_COLS,
        );
        z_max_narrow = z_max;
        if (gz_after - z_max).abs() < 1e-3 {
            break;
        }
    }
    assert!(
        z_max_narrow < gz_before - 1e-3,
        "前置：拉窄后钳上限应收窄：z_max(narrow)={z_max_narrow} < 原 grid_zoom={gz_before}"
    );
    assert!(
        (gz_after - z_max_narrow).abs() < 1e-3,
        "视口拉窄后 grid_zoom 应归一化到新 z_max(narrow)={z_max_narrow}，实际 {gz_after}"
    );
    // 列数随新视口重收为 2（不可能到 1）。
    let cols = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw_narrow,
        )
        .cols
    });
    assert_eq!(cols, 2, "视口拉窄归一化后列数应 2：{cols}");
    // 网格模式保持（归一化不退出网格）。
    let mode = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode());
    assert!(mode, "视口拉窄归一化应停留网格模式");
}

/// item 3c：**阅读缩放与网格卡宽双向独立**——起始在单列阅读模式 `set_zoom(1.5)`
/// （程序化阅读缩放）→ `self.zoom=1.5`；随后进入网格 → `grid_card_width()` 仍按
/// **独立 grid_zoom**（默认 1.0）= 140（**不是** 140×1.5），`self.zoom` 保持 1.5；
/// 退出网格回单列阅读 → `self.zoom` 仍 1.5（网格缩放不串读阅读）。
#[gpui::test]
async fn reading_zoom_independent_of_grid_card_width(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    // 不用 open_grid_host_fixture（它会自动进网格）；先留在单列阅读模式改阅读 zoom。
    let pdf_path = test_util::test_pdf_paths()[1].clone();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    assert!(
        !cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "前置：应在单列阅读模式"
    );
    // 单列阅读缩放到 1.5（程序化 set_zoom，等同阅读 Ctrl+滚轮改 self.zoom）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.set_zoom(1.5);
        });
    });
    let (read_z0, card_reading) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.zoom, v.grid_card_width())
    });
    assert!(
        (read_z0 - 1.5).abs() < 1e-3,
        "set_zoom 应改阅读 zoom：{read_z0}"
    );
    assert!(
        (card_reading - GRID_CARD_WIDTH).abs() < 1e-3,
        "阅读 set_zoom 不应改网格卡宽（grid_zoom 默认 1.0）：{card_reading}"
    );
    // 进入网格：卡宽应仍按独立 grid_zoom（默认 1.0）= 140，而非 140×1.5=210。
    enter_grid(&holder, cx);
    let (card, grid_z, read_z1, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_card_width(), v.grid_zoom, v.zoom, v.grid_mode())
    });
    assert!(
        (card - GRID_CARD_WIDTH).abs() < 1e-3,
        "阅读缩放后进网格，卡宽应仍按 grid_zoom（默认 1.0）=140，实际 {card}（不是 140×阅读zoom）"
    );
    assert!(
        (grid_z - 1.0).abs() < 1e-6,
        "grid_zoom 初始应为 1.0：{grid_z}"
    );
    assert!(
        (read_z1 - 1.5).abs() < 1e-3,
        "进网格不改阅读 zoom：{read_z1}"
    );
    assert!(mode, "应在网格模式");
    // 退出网格回阅读：self.zoom 仍 1.5（网格缩放不串读阅读）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(false, cx);
        });
    });
    let read_z2 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
    assert!(
        (read_z2 - 1.5).abs() < 1e-3,
        "退出网格后阅读 zoom 应保持 1.5：{read_z2}"
    );
}

/// item 3（同桶复用裁决 + 跨桶保桥）：网格缩放按 `grid_bucket_width` GRID_BUCKET_PX=32
/// 量化分桶缓存。断言两翼：
/// ① **同桶内**缩放（factor=1.012 → 卡宽 140→141.68，手算 141.68/32=4.4275→round 4→128，
///    与 140 同 128 桶）→ 已入槽缩略图**保留**（不清、不闪占位）；
/// ② **跨桶**缩放（factor=1.12 → 卡宽 156.8 → 160 桶 ≠ 128）→ 旧分桶缩略图**保留作桥**
///   （清在途不清图，整屏不落占位白闪；R-A），随后按新分桶重取**替换**桥（R-C/R-D）。
#[gpui::test]
async fn grid_ctrl_wheel_same_bucket_reuses_thumbs_cross_bucket_keeps_bridge(
    cx: &mut TestAppContext,
) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：等待至少一张缩略图入槽（worker 真实栅格返回，K37 效果断言；同桶复用断言
    // 需有「已入槽缓存」可观察）。
    let mut primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            !holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_thumbs
                .is_empty()
        });
        if primed {
            break;
        }
    }
    assert!(
        primed,
        "前置：网格缩略图应已入槽（同桶复用断言需有缓存可观察）"
    );
    let bucket0 = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_bucket_width(v.grid_card_width())
    });
    assert_eq!(
        bucket0, 128,
        "前置：卡宽 140 应落 128 桶（140/32=4.375→round 4）"
    );

    // ① 同桶内缩放：delta_y=0.10 → factor=1+0.10×0.12=1.012 → 卡宽 283.36，仍在 288 桶
    //    → 缩略图缓存与在途请求保留（不清）。
    cx.simulate_event(grid_zoom_wheel(true, 0.10));
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (card_mid, bucket_mid, thumbs_mid) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_card_width(),
            grid_bucket_width(v.grid_card_width()),
            !v.grid_thumbs.is_empty(),
        )
    });
    assert_eq!(bucket_mid, bucket0, "小步缩放应仍落在同一分桶（{bucket0}）");
    assert!(
        (card_mid - GRID_CARD_WIDTH * (1.0 + 0.10 * ZOOM_STEP)).abs() < 1e-3,
        "同桶缩放卡宽应 = 140×(1+0.10×ZOOM_STEP)，实际 {card_mid}"
    );
    assert!(thumbs_mid, "同桶缩放不应清空已入槽缩略图（同桶复用）");

    // ② 跨桶缩放：delta_y=240 → factor=1.12 → 卡宽 313.6 → 320 桶 ≠ 288。
    cx.simulate_event(grid_zoom_wheel(true, 240.0));
    // 紧接事件后的同步窗口：旧分桶缩略图**保留作桥**（R-A；不再即时清空——旧图拉伸
    // 顶住新卡盒防整屏占位白闪）；此刻调度重派尚未发生，已入槽图应仍属旧桶 128（全
    // 部 stale）。
    let (thumbs_kept, all_stale, bucket_after) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let bucket = grid_bucket_width(v.grid_card_width());
        let buckets: Vec<u32> = v.grid_thumbs.values().map(|t| t.bucket).collect();
        let all_stale = !buckets.is_empty() && buckets.iter().all(|&b| b != bucket);
        (!v.grid_thumbs.is_empty(), all_stale, bucket)
    });
    assert_ne!(
        bucket_after, bucket_mid,
        "跨桶缩放应换桶：{bucket_mid} → {bucket_after}"
    );
    assert!(thumbs_kept, "跨桶缩放应保留旧分桶缩略图作桥（不清空，R-A）");
    assert!(
        all_stale,
        "跨桶缩放后旧桶缩略图应全部 stale（bucket != 当前桶）"
    );
    // 随后按新分桶重取**替换桥**（R-D：调度对 stale 页照常重派；R-C：新桶图回填后
    // bucket == 当前桶）。worker 真实栅格，同既有缩略图测试轮询姿势。
    let mut replaced = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        replaced = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_thumbs
                .values()
                .any(|t| t.bucket == bucket_after)
        });
        if replaced {
            break;
        }
    }
    assert!(
        replaced,
        "跨桶缩放后应重取当前桶缩略图替换桥（bucket == {bucket_after}）"
    );
}

/// R-B「跨桶缩放无占位增长」：跨桶后旧分桶缩略图保留作桥 → 可见带卡**不再落占位**。
/// 前置把**当前可视带**全部页缩略图打满（调度每帧 ≤[`config::pdf::GRID_PREFETCH_INFLIGHT`]
/// 枚，600 帧内可达）；记录 `grid_placeholder_hits` 基线 → 跨桶缩放 → 直到某张新桶图
/// 替换桥为止，**逐帧渲染断言占位计数不增长**——桥图顶上；缩放后卡变大带收敛为旧带
/// 子集，无「新入带无图页」混入。K173：断言的是「画的是桥/图而非占位」的真实机制
/// （渲染路径计数），非宽松 is_empty 断言。
#[gpui::test]
async fn grid_ctrl_wheel_cross_bucket_no_placeholder_growth(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：把当前可视带逐页缩略图全部打满（调度每帧 ≤2 枚）。带内页全部就位后跨桶
    // 缩放才不会因「带内新增无图页」误计入占位。
    let (band, _, _) = expected_grid_band(&holder, cx, 0.0);
    let (band_start, band_end) = band;
    let mut band_primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        band_primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (band_start..=band_end).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if band_primed {
            break;
        }
    }
    assert!(
        band_primed,
        "前置：可视带全部页缩略图应打满（{band_start}..={band_end}）"
    );
    // 跨桶缩放基线：跨桶事件前最后一次渲染已把带内页就位图渲染为图/桥，计数已稳定。
    let baseline = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    cx.simulate_event(grid_zoom_wheel(true, 240.0));
    let bucket_after = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_bucket_width(v.grid_card_width())
    });
    // 跨桶事件到新桶图替换桥为止：逐帧渲染，占位计数必须不增长（桥图顶上，R-B）。
    let mut replaced = false;
    for _ in 0..600 {
        let _ = cx.refresh();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (hits, now_replaced) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.obs.grid_placeholder_hits.get(),
                v.grid_thumbs.values().any(|t| t.bucket == bucket_after),
            )
        });
        assert!(
            hits <= baseline,
            "跨桶缩放后占位计数不应增长（桥图顶上）：baseline={baseline} got={hits}"
        );
        if now_replaced {
            replaced = true;
            break;
        }
    }
    assert!(
        replaced,
        "跨桶缩放后新桶缩略图应替换桥（bucket == {bucket_after}）"
    );
}

#[gpui::test]
async fn grid_scroll_moves_band_and_releases_old_cards(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let pdf_path = test_util::test_pdf_paths()[1].clone();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(&holder, cx);
    let ((old_start, old_end), _, _) = expected_grid_band(&holder, cx, 0.0);
    // 前置：把旧可视带逐页缩略图全部打满（调度每帧 ≤GRID_PREFETCH_INFLIGHT 枚），
    // 使后面「保活窗内保留 / 超窗逐出」断言可确定性判定（页是否真有图可保留）。
    let mut old_primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        old_primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (old_start..=old_end).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if old_primed {
            break;
        }
    }
    assert!(
        old_primed,
        "前置：旧可视带全部页缩略图应打满（{old_start}..={old_end}）"
    );
    // 滚到第 6 行顶（内容坐标系 y = row_top[5]）并推进渲染帧
    let offset = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        layout.row_top[5]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(-offset)));
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }

    // 新可视带 = 同口径派生的第 6 行带；断言明显下移
    let ((new_start, new_end), new_count, _) = expected_grid_band(&holder, cx, offset);
    assert!(
        new_start >= old_start + 4,
        "滚到第 6 行后可视带应明显下移：{old_start} → {new_start}"
    );
    let (range, drawn) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.obs.grid_last_range.get(), v.obs.grid_last_drawn.get())
    });
    assert_eq!(
        range,
        (new_start, new_end),
        "滚动后可视带应跟随网格滚动偏移"
    );
    assert_eq!(drawn, new_count, "滚动后物化卡数仍应等于派生带宽");

    // C 保活窗：保留窗（= 带再外扩 GRID_KEEP_ROWS 行）内可持有 + 超保留窗逐「最远者」
    // ——grid_thumbs / pending_grid 不得残留保留窗外的页（确定性，不依赖 worker 时序）；
    // 带外但在保留窗内（旧行 1..2 的页）应被**保留**（滚回即显，C 替代硬驱逐）。
    let ((k_start, k_end), _) = expected_grid_keep(&holder, cx, offset);
    assert!(
        k_start <= new_start && new_end <= k_end,
        "保留窗应覆盖可视带：[{k_start},{k_end}] 不包 [{new_start},{new_end}]"
    );
    let (thumbs_keys, pending_keys) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_thumbs.keys().copied().collect::<Vec<usize>>(),
            v.pending_grid.keys().copied().collect::<Vec<usize>>(),
        )
    });
    for p in thumbs_keys.iter().chain(pending_keys.iter()) {
        assert!(
            *p >= k_start && *p <= k_end,
            "滚动到第 6 行后旧带页 {p} 应被逐出（保留窗 [{k_start},{k_end}] 之外）"
        );
    }
    // 超保留窗逐「最远者」：旧带首行（行 0，页 {old_start}）已出保留窗 ⇒ 必被逐出。
    assert!(
        !thumbs_keys.contains(&old_start),
        "行 0 页 {old_start} 应在保留窗外被逐出（结构性有界）"
    );
    // 保留窗内保活：旧带行 1..2 的页（带外、仍在保留窗内）应被保留——滚动后带外
    // 卡不再立即释放，回看即显（C 保活替代硬驱逐；K138 锁真实对位量：行 1 首页 =
    // row_page_start[1] = old 带所在行页）。
    let boundary_page = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        layout.row_page_start[1]
    });
    assert!(
        thumbs_keys
            .iter()
            .any(|&p| p >= boundary_page && p < new_start),
        "带外但保留窗内的旧卡（页 {boundary_page}..）应被保留（滚回即显）"
    );
}

/// 本线滚动闪动回归（7a/7b + 7d 单格口径）：「滚下 1 行再滚回」→ 回看**零重载**——
/// 目标页缩略图仍在 `grid_thumbs`（滚回即显）、不再进 `pending_grid`（带宽内已有图
/// 不发新请求）、`grid_placeholder_hits` 在**回程**不增长（无占位渲染帧）。下行那一步
/// 新入带的行仍会首载（7d：单格滚动只首个新窗涨；回程零涨 = 不闪的可观测信号）。
#[gpui::test]
async fn grid_scroll_small_round_trip_keeps_thumbs_no_reload(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：把首屏可视带逐页缩略图打满，占位计数基线稳定。
    let (band, _, _) = expected_grid_band(&holder, cx, 0.0);
    let (band_start, band_end) = band;
    let mut primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (band_start..=band_end).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if primed {
            break;
        }
    }
    assert!(
        primed,
        "前置：首屏可视带全部页应有缩略图（{band_start}..={band_end}）"
    );
    // 滚下 1 行（offset = 行 1 顶，内容坐标系 y = row_top[1]）
    let down_offset = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        layout.row_top[1]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll
                .set_offset(gpui::point(px(0.), px(-down_offset)));
        });
    });
    // 下行边等新带打成满图（该步新入带的行必然首载，占位计数可涨——7d 口径单格首窗）
    let (band1, _, _) = expected_grid_band(&holder, cx, down_offset);
    let (b1_start, b1_end) = band1;
    let mut down_primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        down_primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (b1_start..=b1_end).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if down_primed {
            break;
        }
    }
    assert!(
        down_primed,
        "下行后新可视带全部页应有缩略图（{b1_start}..={b1_end}）"
    );
    let hits_down = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    // 目标页 = 旧带末页（离开可视 / 仍在带或保留窗内），滚回时应保留不重载
    let target = band_end;
    // 滚回顶部（offset 0）
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(0.)));
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // (7a) 回程零重载：占位计数不增长（回看页全有图可画）
    // (7b) 回看页不在 pending_grid（带宽内已有图不再发请求）
    let (hits_back, has_target, target_pending) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.grid_placeholder_hits.get(),
            v.grid_thumbs.get(&target).is_some(),
            v.pending_grid.contains_key(&target),
        )
    });
    assert!(
        hits_back == hits_down,
        "滚回零重载：回程占位计数不应增长（{hits_down} → {hits_back}）"
    );
    assert!(
        has_target,
        "目标页 {target} 纹理应仍存于 grid_thumbs（滚回即显，零重载）"
    );
    assert!(
        !target_pending,
        "目标页 {target} 回看不进 pending_grid（带宽内已有图不再发请求，7b）"
    );
}

/// 本线滚动闪动回归（7c + 7d 连滚口径）：「连滚数屏」（跳到第 7 行顶）后**结构性有界**
/// 成立——超保留窗（带 ±[`GRID_ROW_BUFFER`] 再外扩 [`GRID_KEEP_ROWS`] 行）的远卡被逐出、
/// `pending_grid` 同步收窄；保留窗内（含带外、上一帧带位）旧卡**保留**（保活替代硬驱逐）。
/// 7d：连滚数屏只有每帧新入带的行首载涨占位（远行从不预载，属固有分页语义），有界靠
/// `evict_grid_thumbs` 每帧收回、不随文档长度增长。
#[gpui::test]
async fn grid_scroll_far_evicts_beyond_keep_window(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (band, _, _) = expected_grid_band(&holder, cx, 0.0);
    let (band_start, band_end) = band;
    let mut primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (band_start..=band_end).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if primed {
            break;
        }
    }
    assert!(
        primed,
        "前置：首屏可视带全部页应有缩略图（{band_start}..={band_end}）"
    );
    // 连滚到第 7 行顶（offset = row_top[6]）：需夹具 ≥8 行（本地 pdf测试2.pdf 数十页级）
    let jump_offset = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        assert!(layout.rows > 7, "夹具需 ≥8 行网格，实际 {}", layout.rows);
        layout.row_top[6]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll
                .set_offset(gpui::point(px(0.), px(-jump_offset)));
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 新保留窗（同口径派生）：所有保留卡/在途必在窗内（结构性有界）
    let ((k_start, k_end), _) = expected_grid_keep(&holder, cx, jump_offset);
    let (thumbs_keys, pending_keys) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_thumbs.keys().copied().collect::<Vec<usize>>(),
            v.pending_grid.keys().copied().collect::<Vec<usize>>(),
        )
    });
    for p in thumbs_keys.iter().chain(pending_keys.iter()) {
        assert!(
            *p >= k_start && *p <= k_end,
            "连滚数屏后残留页 {p} 应被逐出（保留窗 [{k_start},{k_end}] 之外）"
        );
    }
    // 旧带首行（行 0，页 {band_start}）超保留窗 ⇒ 必被逐出；带外在保留窗内的旧卡保留
    assert!(
        !thumbs_keys.contains(&band_start),
        "行 0 页 {band_start} 应超保留窗逐出（结构性有界）"
    );
    let boundary_page = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let layout = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        layout.row_page_start[2]
    });
    let new_band = expected_grid_band(&holder, cx, jump_offset).0;
    assert!(
        thumbs_keys
            .iter()
            .any(|&p| p >= boundary_page && p < new_band.0),
        "带外但保留窗内的旧卡（页 {boundary_page}..）应被保留（保活替代硬驱逐）"
    );
}

/// 1/2：低清快速档「快滚落低清 → 停滚升级全清」全链。1) 快滚（每帧 +3 行带 ×5 帧）停滚
/// 后 ≤120 帧内**可见行**全部落图（低清算纹理、不再停「第 N 页」占位），bucket ∈
/// {低清, 全清}（或低清退化时仅全清）；2) 继续推进至 idle 后**可见带**全部升级
/// `bucket == 全清桶`、带内无低清残留（升级复用 idle 预算，不新增）。
#[gpui::test]
async fn grid_fast_scroll_quick_tier_lands_texture(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let qb_distinct = qb != fb;
    let _ = storm_scroll_frames(&holder, cx, 5);
    // (1a) 停滚后可见行全落图：循环上限从 120 收紧到 72 帧（本机快档实测 ~42 帧；
    // 帧数是粗时序界、随 worker 吞吐/口径波动，判别力主闸在 (1b)）。
    // (1b) 判别力主闸（K173 反假绿）：带内首内容期间须**确实出现过低清桶纹理**——快档
    // 存在 ⇒ 必现（风暴期只派低清）；撤档 ⇒ 恒无（全清桶直达，等同测试 2/4 判别形态）。
    let mut frame = 0u32;
    let mut saw_quick = false;
    for frame_i in 0..120u32 {
        frame = frame_i + 1;
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        if qb_distinct
            && cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let b = v.grid_scroll.bounds();
                let l = grid_layout(
                    &v.dims,
                    GRID_CARD_WIDTH,
                    GRID_GAP,
                    GRID_PADDING,
                    b.size.width.as_f32(),
                );
                let off = f32::from(-v.grid_scroll.offset().y);
                let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
                (s..=e).any(|p| v.grid_thumbs.get(&p).is_some_and(|t| t.bucket == qb))
            })
        {
            saw_quick = true;
        }
        if grid_visible_all_textured(&holder, cx) {
            break;
        }
    }
    assert!(
        frame <= 72,
        "停滚后可见行应在合理帧数内全落图（本机快档实测 ~42 帧，评审更乐观 ~28-33；72 = 宽松时序界，判别力主闸是 saw_quick，见上）"
    );
    if qb_distinct {
        assert!(
            saw_quick,
            "带内首内容期间应出现过低清桶纹理（快档生效；撤档后恒无，K173）"
        );
    }
    eprintln!("DIAG_GRID|quick_tier_lands frames={frame} saw_quick={saw_quick} qb={qb} fb={fb}");
    // bucket ∈ {低清, 全清}（低清退化时 qb==fb 仍 ∈ 集合）
    let non_tier = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let off = f32::from(-v.grid_scroll.offset().y);
        let mut n = 0usize;
        if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
            for p in s..=e {
                if let Some(t) = v.grid_thumbs.get(&p) {
                    if t.bucket != qb && t.bucket != fb {
                        n += 1;
                    }
                }
            }
        }
        n
    });
    assert_eq!(
        non_tier, 0,
        "落图 bucket 应 ∈ {{低清={qb}, 全清={fb}}}（异常桶 {non_tier} 张）"
    );
}

/// 2/2：低清快速档「idle 升级到全清」——快滚停滚 idle 后可见带全部 `bucket == 全清桶`
/// （低清被升级替换、无低清残留）；升级走 idle 预算 `GRID_PREFETCH_INFLIGHT`=4/帧 +
/// 中心优先，不新增预算常量。
#[gpui::test]
async fn grid_idle_upgrade_reaches_full_bucket(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：确证低清/全清分桶可区分（默认卡宽 140 一定可区分；退化则跳过判别）
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let qb_distinct = qb != fb;
    let _ = storm_scroll_frames(&holder, cx, 5);
    // 加强：升级到全清期间须**确实出现过低清桶纹理**——快档风暴期只派低清、停滚前后
    // 低清先落地、idle 才升全清；撤档则带内恒为全清桶、恒无低清（K173 反假绿，判别
    // 力闸）。与「最后全为全清桶」机制断言并用。
    let mut all_full = false;
    let mut saw_quick = false;
    for _ in 0..240 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (full_now, quick_now) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let fb = grid_bucket_width(v.grid_card_width());
            let mut all_full = true;
            let mut quick_now = false;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    match v.grid_thumbs.get(&p) {
                        Some(t) => {
                            if t.bucket != fb {
                                all_full = false;
                            }
                            if t.bucket == qb {
                                quick_now = true;
                            }
                        }
                        None => all_full = false,
                    }
                }
            }
            (all_full, quick_now)
        });
        if qb_distinct && quick_now {
            saw_quick = true;
        }
        if full_now {
            all_full = true;
            break;
        }
    }
    assert!(
        all_full,
        "停滚 idle 后 240 帧内可见带应全部升级到全清桶（无低清残留）"
    );
    if qb_distinct {
        assert!(
            saw_quick,
            "升级到全清前带内应出现过低清桶纹理（快档生效；撤档恒无，K173）"
        );
    }
}

/// 批G1 P0：网格首屏「低清铺满 → 升级」判别式（行为断言、不测请求数，K201）。
/// **不滚不风暴**：静止直接进入网格 idle（`open_grid_host_fixture` 只进网格、无滚动）。
/// - 判别力主闸（K173 反假绿）：首内容期必须出现**低清桶纹理**——本线把 idle 改成
///   「段A 低清铺满 → 段B 全清升级」，静止进网格先落低清；**撤掉本线** → idle 只派
///   全清、带内恒无低清 → `saw_quick` 恒 false → 断言红；
/// - 收敛：≤300 帧内可视带全部升级为**全清桶**（无低清残留）。
/// 退化（低清与全清同桶，`grid_test_buckets` 判）时跳过判别主闸（既有姿势）。
#[gpui::test]
async fn grid_first_screen_lowres_fill_then_upgrade(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let qb_distinct = qb != fb;
    let mut saw_quick = false;
    let mut all_full = false;
    for _ in 0..300 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (full_now, quick_now) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let fb = grid_bucket_width(v.grid_card_width());
            let mut all_full = true;
            let mut quick_now = false;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    match v.grid_thumbs.get(&p) {
                        Some(t) => {
                            if t.bucket != fb {
                                all_full = false;
                            }
                            if t.bucket == qb {
                                quick_now = true;
                            }
                        }
                        None => all_full = false,
                    }
                }
            }
            (all_full, quick_now)
        });
        if qb_distinct && quick_now {
            saw_quick = true;
        }
        if full_now {
            all_full = true;
            break;
        }
    }
    if qb_distinct {
        assert!(
            saw_quick,
            "静止进网格 idle 首内容期应出现低清桶纹理（低清铺满生效；撤档 → idle 只派全清、恒无低清 → 红）"
        );
    }
    assert!(
        all_full,
        "静止进网格 idle 后 300 帧内可视带应全部升级到全清桶（无低清残留）"
    );
    eprintln!(
        "DIAG_GRID_G1|discriminant saw_quick={saw_quick} all_full={all_full} qb={qb} fb={fb} qb_distinct={qb_distinct}"
    );
}

// ---- A5：网格 QUICK 守卫（进网格不降档）——读侧 cover 已服务网格卡密度时不派 QUICK ----

/// **A5 判别（idle 段A，K201/反假绿）**：真实 PDF 宿主进网格前给「首带前 9 页」注入 cover
/// （cover_scale = `render_scale(grid_card_width(), sf, dim)`，网格卡密度、期望值现推）++
/// 一次更新内清空读侧底图链（确定性冷热化）→ 进网格 idle ≤240 帧：这些页 `grid_thumbs`
/// **从不出现 quick 桶**、终为 **full 桶**（段B FULL 直建缓存）；带内其余冷页照常出现 quick
/// 桶（证明快档管线在跑 = 判别力闸，防「撤守卫后也不派 QUICK」的空跑假绿 K173）。
/// 判别 = 撤 idle 段A 守卫 → 注入页被派 QUICK → qb 桶出现 → 红。
#[gpui::test]
async fn grid_idle_skips_quick_when_cover_serves_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_reading_fixture(&holder, cx, 1);
    // 用真实宿主几何（同一 grid_layout/grid_visible_range 口径）推导「进网格首带」：
    // 阅读态 grid_scroll.bounds()=0（容器未渲）→ 回落窗口宽 1500（open_reading_fixture 的
    // resize 1500×900，与进入网格首帧 grid_viewport 回退同源）。
    let (bs, be, sf) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let layout = grid_layout(&v.dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, 1500.0);
        let (s, e) = grid_visible_range(&layout, 0.0, 900.0).expect("网格首屏应存在可见带");
        (s, e, v.scale_factor.max(1.0))
    });
    let inject_end = (bs + 8).min(be).max(bs); // 首带前 9 页注入（其余冷页作判别对照）
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let qb_distinct = qb != fb;
    let cover = render_image_from_bgra(vec![0x41; 4 * 8 * 8], 8, 8).expect("测试位图");
    // 一次更新内：清读侧底图链 → 前段页注入 cover（cover_scale=网格卡密度，A5 守卫成立）→ 进网格。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            for slot in v.slots.iter_mut() {
                slot.cover = None;
                slot.cover_scale = 0.0;
                slot.prev_cover = None;
                slot.prefetch_cover = None;
                slot.prefetch_cover_scale = 0.0;
                slot.thumb = None;
                slot.mid = None;
            }
            for p in bs..=inject_end {
                v.slots[p].cover = Some(cover.clone());
                v.slots[p].cover_scale = render_scale(GRID_CARD_WIDTH, sf, v.dims[p].0);
            }
            v.set_grid_mode(true, cx);
        });
    });
    // 进入网格后首 7 帧（对齐 enter_grid 姿势）；随后 idle 泵 ≤240 帧。
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let mut injected_never_quick = true;
    let mut saw_quick = false;
    let mut all_injected_full = false;
    for _ in 0..240 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (never_q, saw_q, full_ok) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let fb = grid_bucket_width(v.grid_card_width());
            let mut never_q = true;
            let mut saw_q = false;
            let mut full_ok = true;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    if p >= bs && p <= inject_end {
                        match v.grid_thumbs.get(&p) {
                            Some(t) => {
                                if t.bucket == qb {
                                    never_q = false;
                                }
                                if t.bucket != fb {
                                    full_ok = false;
                                }
                            }
                            None => full_ok = false,
                        }
                    } else if v.grid_thumbs.get(&p).is_some_and(|t| t.bucket == qb) {
                        saw_q = true;
                    }
                }
            }
            (never_q, saw_q, full_ok)
        });
        if !never_q {
            injected_never_quick = false;
        }
        if saw_q {
            saw_quick = true;
        }
        if full_ok {
            all_injected_full = true;
            break;
        }
    }
    if qb_distinct {
        assert!(
            injected_never_quick,
            "注入 cover 页 idle 期不得出现 quick 桶（撤 A5 idle 段A 守卫 = 红，进网格降档）"
        );
        assert!(
            saw_quick,
            "冷页应出现 quick 桶（快档管线在跑，判别力闸；K173 防撤守卫后空跑假绿）"
        );
    }
    assert!(
        all_injected_full,
        "注入 cover 页 idle 后应升级为全清桶（段B FULL 建网格缓存；撤段B 桥修正 = 跳过页永不进缓存 = 红）"
    );
}

/// **A5 判别（风暴分支）**：先滚 5 帧触发风暴（复用既有风暴姿势 + 几何实算落点）——底部
/// 2 行页注入 cover（cleared 底图链后确定性注入，且在首带带外 → enter idle 不 pre-fill）→
/// 风暴期内这些「桥页」**从不出现 quick 桶**；滚动路径上的冷页风暴期出现 quick 桶（证明
/// 风暴 QUICK 管线真在跑，判别力闸 K173）。判别 = 撤风暴守卫 → 桥页被派 QUICK 降档 → 红。
#[gpui::test]
async fn grid_storm_skips_quick_when_cover_serves_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_reading_fixture(&holder, cx, 1);
    // 底部 2 行页区间（注入 cover 的「风暴落点必含」区域）：网格卡行距 ~198+12≈210px、
    // 视口 ~900 → 末 2 行在 scroll 到 rows-2 行的风暴窗（可视±2 行）内必可见。
    // 首带（offset 0，可视±2 行）不含末 2 行 → enter idle 不 pre-fill 这些注入页（判别干净）。
    let (bottom_start, n, sf, rows) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = grid_layout(&v.dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, 1500.0);
        (
            l.row_page_start[l.rows.saturating_sub(2)],
            v.dims.len(),
            v.scale_factor.max(1.0),
            l.rows,
        )
    });
    assert!(rows >= 4, "前置：夹具网格需 ≥4 行判别风暴（实际 {rows}）");
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let qb_distinct = qb != fb;
    let cover = render_image_from_bgra(vec![0x42; 4 * 8 * 8], 8, 8).expect("测试位图");
    // 一次更新内：清底图链 → 底部 2 行页注入 cover → 进网格（首 7 帧 idle 只处理首带）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            for slot in v.slots.iter_mut() {
                slot.cover = None;
                slot.cover_scale = 0.0;
                slot.prev_cover = None;
                slot.prefetch_cover = None;
                slot.prefetch_cover_scale = 0.0;
                slot.thumb = None;
                slot.mid = None;
            }
            for p in bottom_start..n {
                v.slots[p].cover = Some(cover.clone());
                v.slots[p].cover_scale = render_scale(GRID_CARD_WIDTH, sf, v.dims[p].0);
            }
            v.set_grid_mode(true, cx);
        });
    });
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 风暴滚动：每帧下滚 ~2 行（相邻帧 offset 差 ≥ GRID_STORM_CHANGE_PX=1 → 必入风暴态），
    // 落点 = rows-2（底部注入页必进风暴窗）。
    let offsets: Vec<f32> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = grid_layout(&v.dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, 1500.0);
        (1..l.rows.saturating_sub(1))
            .step_by(2)
            .map(|r| l.row_top[r])
            .collect()
    });
    for off in offsets {
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // 事后泵（风暴尾 10 idle 帧 + idle 段A/B）：注入页从不 quick 桶、风暴期冷页出现 quick。
    let mut injected_never_quick = true;
    let mut storm_saw_quick = false;
    for _ in 0..80 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (never_q, saw_q) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let mut never_q = true;
            let mut saw_q = false;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    if p >= bottom_start && p < n {
                        if v.grid_thumbs.get(&p).is_some_and(|t| t.bucket == qb) {
                            never_q = false;
                        }
                    } else if v.grid_thumbs.get(&p).is_some_and(|t| t.bucket == qb) {
                        saw_q = true;
                    }
                }
            }
            (never_q, saw_q)
        });
        if !never_q {
            injected_never_quick = false;
        }
        if saw_q {
            storm_saw_quick = true;
        }
    }
    if qb_distinct {
        assert!(
            injected_never_quick,
            "注入 cover 页风暴期不得出现 quick 桶（撤 A5 风暴守卫 = 降档 = 红）"
        );
        assert!(
            storm_saw_quick,
            "风暴期冷页应出现 quick 桶（风暴 QUICK 管线在跑，判别力闸；K173）"
        );
    }
}

/// 本线 A 判别（T-G1）：进网格「以当前阅读页为焦点」——从阅读中后段滚到某页再进网格，
/// `grid_scroll` 顶偏移 ≈ 该页所在行居中后的 off（>0，且目标页在首可见行内）；从页 0 进
/// 仍 ≈0（与既有归零一致）。判别 = 改回 `set_grid_mode` 的 `set_offset(0,0)` → 进网格偏移
/// 恒 0 → 红。
#[gpui::test]
async fn t_grid_entry_focuses_reading_page(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_reading_fixture(&holder, cx, 1);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    assert!(n > 40, "夹具需 >40 页，实际 {n}");
    // 滚到文档中后某页（非末页，留足下滚空间让居中偏移 > 0）。
    let target = (n / 3 + 5).min(n.saturating_sub(10));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll_to_page(target);
        });
    });
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let rp = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .map(|p| p.0)
            .expect("滚动后应有阅读进度")
    });
    assert!(
        rp.abs_diff(target) <= 1,
        "前置：阅读进度应到目标页附近（{target} → {rp}）"
    );
    // 进网格：不再无条件滚顶，pending 目标页 = 当前阅读页（A）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.set_grid_mode(true, vcx);
        });
    });
    // 等 pending 消费（网格滚动容器布局就绪 `grid_scroll.bounds().h > 0` 后首帧）。
    let mut consumed = false;
    for _ in 0..80 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        consumed = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_pending_entry_page
                .is_none()
        });
        if consumed {
            break;
        }
    }
    assert!(consumed, "pending 目标页应在网格布局就绪后消费");
    // 期望 off = 目标页所在行居中（与 `grid_entry_scroll_off` 同一公式；此处用真实几何）。
    let (got_off, want_off, vh, target_visible) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let vw = b.size.width.as_f32();
        let vh = b.size.height.as_f32();
        let layout = grid_layout(&v.dims, v.grid_card_width(), GRID_GAP, GRID_PADDING, vw);
        let r = (target / layout.cols).min(layout.rows.saturating_sub(1));
        let row_top = layout.row_top[r];
        let s = layout.row_page_start[r];
        let e = layout.row_page_start[r + 1];
        let row_h = layout.cell_h[s..e].iter().copied().fold(0.0f32, f32::max);
        let want =
            (row_top + row_h / 2.0 - vh / 2.0).clamp(0.0, (layout.total_height - vh).max(0.0));
        let got = f32::from(-v.grid_scroll.offset().y);
        let vis = grid_visible_range(&layout, got, vh)
            .map(|(a, b)| a <= target && target <= b)
            .unwrap_or(false);
        (got, want, vh, vis)
    });
    assert!(
        (got_off - want_off).abs() < 1.0,
        "进网格应以阅读页 {target} 所在行居中：got {got_off:.1} want {want_off:.1}（vh {vh:.0}）"
    );
    assert!(
        got_off > 0.0,
        "中后页进网格偏移应 > 0（判别：改回 set_offset(0,0) → 恒 0 → 红）"
    );
    assert!(
        target_visible,
        "目标页 {target} 应在首可见行内（居中后仍可见）"
    );
}

/// 本线 B 判别（T-G2）：网格入场态填充按**页升序**（自上而下、行内左→右）——进入网格后
/// 记录各页**首次**出现在 `obs.grid_dispatch_order` 的先后顺序，断言非降（配合 worker
/// 单线程 FIFO 与 `collect_grid_results` 到即上屏 → 确定性级联波）。判别 = 改回距中心
/// 排序 → 首次派发序不单调（先中心后两侧）→ 红。
/// ⚠️ 观测姿势：pending 消费脱离后（该帧跳过派发）**直接调 `schedule_grid_thumbs`** 逐次
/// 取单次派发序——经 `refresh` 观测会被 worker 完成 + notify 连锁在同一刷新内多次调度、
/// obs 只剩末次（序失真）。直接调用让每次 obs 恰为一次 batched 派发（段 A/B 各自升序）。
#[gpui::test]
async fn t_grid_dispatch_fills_ascending_page_order(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_reading_fixture(&holder, cx, 1);
    // 禁用动画/覆盖层（reduce_motion → 切换覆盖层不建；无 on_next_frame 续拍帧干扰直接调度观测）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |_v, vcx| {
            vcx.set_reduce_motion(true);
        });
    });
    // 进网格（阅读页 0 → pending=Some(0)）。等 pending 消费（网格滚动容器布局就绪后首帧，
    // 该帧跳过派发 → 此刻 pending_grid / grid_thumbs 皆空 = 观测起点干净）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.set_grid_mode(true, vcx);
        });
    });
    let mut consumed = false;
    for _ in 0..40 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        consumed = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_pending_entry_page
                .is_none()
        });
        if consumed {
            break;
        }
    }
    assert!(consumed, "pending 目标页应在网格布局就绪后消费");
    let range_full = |seen: &std::collections::HashSet<usize>, (s, e): (usize, usize)| -> bool {
        (s..=e).all(|p| seen.contains(&p))
    };
    let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut first_seen: Vec<usize> = Vec::new();
    // 网格布局在入场消费后稳定（偏移恒 0）→ 一次性标定可视带，供终止判定。
    let band: Option<(usize, usize)> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let off = f32::from(-v.grid_scroll.offset().y);
        grid_visible_range(&l, off, b.size.height.as_f32())
    });
    for _ in 0..400 {
        // 一次性直接调度（obs 只含本次 batch 的派发序）。
        cx.update(|window, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.schedule_grid_thumbs(window);
            });
        });
        let order = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .grid_dispatch_order
                .clone()
        });
        for &p in &order {
            if seen.insert(p) {
                first_seen.push(p);
            }
        }
        if band.is_some_and(|band| range_full(&seen, band)) {
            break;
        }
        // 派发不再产出新页（带内已全派发/无桥）→ 终止。
        if order.is_empty() {
            break;
        }
    }
    // 断言：首次派发序 = 页升序（带内 top→bottom、行内左→右）。
    assert!(
        first_seen.len() >= 4,
        "应已派发多个页（首次出现序 {first_seen:?}）"
    );
    assert!(
        first_seen.windows(2).all(|w| w[0] <= w[1]),
        "网格卡按页升序级联填充（首次派发/入槽序非降）：{first_seen:?}——改回距中心排序 = 红"
    );
}

/// 批G1 P0：网格首屏带**墙钟探针**（`#[ignore]` 手动跑，只打桩 `DIAG_GRID_G1|`、无硬断言
/// 防 flaky）。沿**真实调度路径**静止进入网格（不经风暴、不经同步 request_grid），测：
/// - `vis_first_content`：进入网格到**首屏可见行**（`first_visible_grid_row` 直接行区间，
///   = 用户真看到的那几行，与基线「15 卡」同口径）全部有图（任意档 low/全清）的墙钟与
///   帧数——此前 image 长档基线 ~565ms/15 卡（idle 全清 4/帧）；本线低清铺满目标 ≤150ms；
/// - `band_first_content`：含 ±2 缓冲行的整带（`grid_visible_range` 物化全集合）全部有图
///   （口径更严，供参考）；
/// - `first_quick_frame`：首个低清桶纹理落图帧序（低清先落 = 铺满机制生效）；
/// - `vis_all_full`：首屏可见行全部升级到全清桶（升级收敛，诊断用）。
/// 帧泵 = `advance_clock(16ms)+refresh+park+2ms 真实 sleep`（worker pdfium 真处理）；时序
/// = `Instant::now` 真实墙钟外包。
#[gpui::test]
#[ignore]
async fn grid_first_screen_band_timing_g1(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        if vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded()) {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档应加载完成");
    // 清尾：读侧首屏在途封面/瓦片落定，排除进入网格瞬间读侧调度噪声（读侧已在闲）。
    for _ in 0..120 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let n = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 同步微基准（ground truth，诊断用）：低清 vs 全清**同步栅格带**成本——不经调度
    // 路径，直接 `worker.request_grid` 串行 recv（对齐 `pdf_long_stage_timings` 的
    // `grid_band_ms=577.8/15 卡` 全清口径），给「低清档实际栅格成本」真值，判首屏
    // 理论下限（面积 1/4 ⇒ ~9-10ms/卡）在本机/本夹具是否成立（image 档解码可能不随
    // 出图尺寸线性缩——`低清卡也触发整图解码`）。
    let (sync_full_ms, sync_quick_ms, sync_cards) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let w = v.worker.clone().expect("worker 应就绪");
        let doc_id = v.doc_id;
        let sc = v.scale_factor.max(1.0);
        let full_card = v.grid_card_width();
        let quick_card = grid_quick_target_px(full_card * sc) / sc;
        let cards = 15usize;
        let run = |card: f32| {
            let t = std::time::Instant::now();
            for p in 0..cards {
                let rx = w.request_grid(doc_id, p, card, sc, 0, 0);
                let _ = rx
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .expect("网格卡同步渲染应成功");
            }
            t.elapsed().as_secs_f64() * 1e3
        };
        (run(full_card), run(quick_card), cards)
    });
    let t0 = std::time::Instant::now();
    vcx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
        });
    });
    let (fb, qb) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let sc = v.scale_factor.max(1.0);
        (
            grid_bucket_width(v.grid_card_width()),
            grid_bucket_width(grid_quick_target_px(v.grid_card_width() * sc) / sc),
        )
    });
    let qb_distinct = qb != fb;
    let mut vis_first_content: Option<(usize, f64)> = None;
    let mut band_first_content: Option<(usize, f64)> = None;
    let mut first_quick_frame: Option<usize> = None;
    let mut vis_all_full: Option<(usize, f64)> = None;
    for fi in 0..900usize {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let frame = fi + 1;
        // K138 锁真实对位量：可见行 = `first_visible_grid_row` 直接行区间（= 用户首屏
        // 真看到的那几行，与基线「15 卡」同口径）；带 = `grid_visible_range`（含 ±2 缓冲
        // 行，物化全集合）。分别报「首屏可见有内容」与「整带铺满」两个墙钟。
        let (vis_textured_all, band_textured_all, vis_full_all, any_quick) =
            vcx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let b = v.grid_scroll.bounds();
                let l = grid_layout(
                    &v.dims,
                    GRID_CARD_WIDTH,
                    GRID_GAP,
                    GRID_PADDING,
                    b.size.width.as_f32().max(1.0),
                );
                let off = f32::from(-v.grid_scroll.offset().y);
                let (vis_s, vis_e) = l
                    .first_visible_grid_row(off, b.size.height.as_f32().max(1.0))
                    .map(|(r0, r1)| {
                        (
                            l.row_page_start[r0],
                            l.row_page_start[r1 + 1].saturating_sub(1),
                        )
                    })
                    .unwrap_or((0, 0));
                let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32().max(1.0))
                else {
                    return (false, false, false, false);
                };
                let mut vis_textured = 0usize;
                let mut vis_full = 0usize;
                let mut band_textured = 0usize;
                let mut quick = false;
                for p in s..=e {
                    if let Some(t) = v.grid_thumbs.get(&p) {
                        band_textured += 1;
                        if t.bucket == qb {
                            quick = true;
                        }
                        if p >= vis_s && p <= vis_e {
                            vis_textured += 1;
                            if t.bucket == fb {
                                vis_full += 1;
                            }
                        }
                    }
                }
                (
                    vis_textured == vis_e.saturating_sub(vis_s) + 1,
                    band_textured == e - s + 1,
                    vis_full == vis_e.saturating_sub(vis_s) + 1,
                    quick,
                )
            });
        if vis_first_content.is_none() && vis_textured_all {
            vis_first_content = Some((frame, t0.elapsed().as_secs_f64() * 1e3));
        }
        if band_first_content.is_none() && band_textured_all {
            band_first_content = Some((frame, t0.elapsed().as_secs_f64() * 1e3));
        }
        if first_quick_frame.is_none() && qb_distinct && any_quick {
            first_quick_frame = Some(frame);
        }
        if vis_all_full.is_none() && vis_textured_all && vis_full_all {
            vis_all_full = Some((frame, t0.elapsed().as_secs_f64() * 1e3));
            break;
        }
    }
    eprintln!(
        "DIAG_GRID_G1|sync full={sync_full_ms:.0}ms quick={sync_quick_ms:.0}ms / {sync_cards}卡（全清 vs 低清同步栅格带真值）| vis_first_content={:?} | band_first_content={:?} | vis_all_full={:?} | first_quick_frame={:?} (qb={qb} fb={fb} distinct={qb_distinct}) | pages={n}",
        vis_first_content.map(|(f, ms)| format!("{f}({ms:.0}ms)")),
        band_first_content.map(|(f, ms)| format!("{f}({ms:.0}ms)")),
        vis_all_full.map(|(f, ms)| format!("{f}({ms:.0}ms)")),
        first_quick_frame,
    );
}

/// 3：低清快速档「风暴占位有界」——`grid_placeholder_hits` 是渲染路径**每帧每无图卡**计
/// 一次的脉冲计数（语义不随本线改；风暴泵 notify 会多叠渲染帧 ⇒ 实际 delta ≈ Σ帧×无图
/// 卡数，本机 ≈25 卡×~2.7 渲染/帧×5 帧 = 3xx，旧值 213/5 帧同口径）。本测试断有意义的
/// 两态 + 一界：① 快滚风暴确置 `grid_storm=true`（分支选择器生效）；② 风暴期 delta
/// **线性有界**（`≤ 带卡数×风暴帧数×6`——若风暴把卡反复逐出重载、每帧病态多级渲染无图
/// 卡，计数将远超此界）；③ 纹理落地后计数**停止增长**（可见带全有图 → 不再渲染占位 →
/// 快滚不再一路闪「第 N 页」，本线真可观测收益）+ 停滚 idle 后 `grid_storm` 复位 false。
#[gpui::test]
async fn grid_storm_placeholder_delta_bounded(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (_, band_count_0, _) = expected_grid_band(&holder, cx, 0.0);
    let band_count = band_count_0 as u64;
    let hits_before = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let _ = storm_scroll_frames(&holder, cx, 5);
    // ① 风暴态生效：快滚最后一帧后 grid_storm 应为 true（分支选择器走低清派发）。
    let storm_engaged = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_storm);
    assert!(
        storm_engaged,
        "快滚风暴应置 grid_storm=true（低清分支生效）"
    );
    let hits_after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let delta = hits_after - hits_before;
    // ② 线性有界（无病态放大）；实际值随 worker 吞吐/渲染帧数波动，故界取 ×6（脉冲
    // 计数口径：每帧每卡一次 + 泵 notify 叠加渲染），不按旧值 213/5 帧作硬上限。
    let bound = band_count * 5 * 6;
    assert!(
        delta <= bound,
        "风暴占位 delta {delta} 应线性有界 ≤ {bound}（带卡数 {band_count} ×5 帧 ×6）"
    );
    eprintln!("DIAG_GRID|placeholder_bounded storm_delta={delta} band={band_count} bound={bound}");
    // ③ 尾部收敛：推进到可见带全有纹理（记录帧数）后再采样 5 帧，占位计数不再增长。
    let mut settle_frames = 0usize;
    let mut ready = false;
    for settle_frame in 0..120 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        ready = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if ready {
            settle_frames = settle_frame + 1;
            break;
        }
    }
    // ④ 收益判别（快档存在才可达）：**停滚后可见带全有纹理 ≤ N 帧**。快档低清图面积
    // ↓4× 栅格快、先落位 ⇒ 重连帧数明显少于全清-only（评审同夹具实测 ratio 33→41 ≈
    // +24%；本机快档实测 ~48 帧 ⇒ 全清-only ≈ 59）。界 = 56（快档余量 ~17%、全清-only
    // 超界），撤档后 settle 全按全清慢栅格重渲、帧数显著超界（判别）；校准自 debug
    // scale_factor=2 本夹具 + 87 页 pdf测试2.pdf。占位脉冲增量 = Σ帧×无图卡数，与帧数
    // 强相关（本机快档 settle 脉冲 ≈2360），按帧数断言更稳定、免脉冲 sum 抖动。
    const QUICK_SETTLE_FRAMES_BOUND: usize = 56;
    assert!(
        settle_frames > 0 && settle_frames <= QUICK_SETTLE_FRAMES_BOUND,
        "停滚后可见带应在 {QUICK_SETTLE_FRAMES_BOUND} 帧内全有纹理（快档收益判别；实测 {settle_frames}）"
    );
    eprintln!(
        "DIAG_GRID|placeholder_settle_frames={settle_frames} bound={QUICK_SETTLE_FRAMES_BOUND}"
    );
    assert!(ready, "停滚后可见带应全有纹理（低清/全清顶上）");
    let storm_after = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_storm);
    assert!(
        !storm_after,
        "停滚 idle（连续 ≥GRID_STORM_IDLE_FRAMES 帧几乎静止）后 grid_storm 应复位 false"
    );
    let hits_conv = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    for _ in 0..5 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let hits_tail = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    assert_eq!(
        hits_tail, hits_conv,
        "纹理落地后占位计数应停止增长（{hits_conv} → {hits_tail}，低清/全清顶上）"
    );
}

/// 4：低清快速档「升级保桥」——idle 升级全清在途期间 `grid_thumbs.get(i)` 恒不空窗
/// （低清/旧桶桥到全清替换之间从不消失：collect 只在 Full 到达后原子换槽 + 旧图转
/// `pending_drops`，`evict` 保留窗内不删）。逐帧断言「上一帧带内有图的页本帧仍有图」，
/// 且确实走过「低清桶图被升级」的真实路径（K173 防假绿）。
#[gpui::test]
async fn grid_upgrade_keeps_thumb_bridge(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (fb, qb) = grid_test_buckets(&holder, cx);
    let _ = storm_scroll_frames(&holder, cx, 5);
    let band_state = |v: &PdfViewer| -> (std::collections::HashSet<usize>, bool, bool) {
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let off = f32::from(-v.grid_scroll.offset().y);
        let mut present = std::collections::HashSet::new();
        let mut any_quick = false;
        let mut all_full = true;
        if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
            for p in s..=e {
                match v.grid_thumbs.get(&p) {
                    Some(t) => {
                        present.insert(p);
                        if t.bucket == qb {
                            any_quick = true;
                        }
                        if t.bucket != fb {
                            all_full = false;
                        }
                    }
                    None => all_full = false,
                }
            }
        }
        (present, any_quick, all_full)
    };
    let (mut prev, mut saw_quick, _) =
        cx.update(|_w, cx| band_state(holder.borrow().as_ref().unwrap().read(cx)));
    let mut all_full = false;
    for _ in 0..240 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (present, any_quick, full_now) =
            cx.update(|_w, cx| band_state(holder.borrow().as_ref().unwrap().read(cx)));
        // 桥不变式：上一帧带内有图的页本帧必须仍有图（升级替换不空窗）。
        for lost in prev.difference(&present) {
            assert!(false, "升级期 thumb 空窗：页 {lost} 上一帧有图、本帧消失");
        }
        if any_quick {
            saw_quick = true;
        }
        prev = present;
        if full_now {
            all_full = true;
            break;
        }
    }
    assert!(
        saw_quick,
        "应先观察到低清桶图被升级（低清桥路径真实被走，非全清直达假绿）"
    );
    assert!(all_full, "idle 升级最终应使带内全为全清桶");
}

/// 诊断（只读 + 测试代码，不改生产）：快滚「仍看到加载」绑定约束实测——三路机制
/// 贡献分账（①补图时延 = view 派发预算 × worker 串行栅格；②快滚逐出 = 保留窗盖不住；
/// ③低桶快速填充）。输出走 `DIAG_GRID|` 前缀 stderr、无硬时序断言（只断言几何前提），
/// 供主 agent 核对与四个配置变体（EXP1..EXP4）复用同一条测试。快滚 = 真实
/// `grid_scroll` 句柄 `set_offset` 每帧前进 `STEP` 行带（K185 真实宿主，不 mock 简化）；
/// 停滚后用 gpui 时钟/墙钟采样「可见行 / 整带」补齐帧数与毫秒。
#[gpui::test]
async fn grid_fast_scroll_flash_bound_diagnostic(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 几何/布局：真实 grid_scroll bounds → 与渲染/调度同一几何（K177）。
    let (rows, cols, pages) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        (l.rows, l.cols, v.dims.len())
    });
    // 前置：首屏可视带打满（同既有 grid_scroll 骨架）。
    let (band0, band0_count, _) = expected_grid_band(&holder, cx, 0.0);
    let (s0, e0) = band0;
    let mut primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (s0..=e0).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if primed {
            break;
        }
    }
    assert!(primed, "前置：首屏可视带应打满（{s0}..={e0}）");
    // 快滚目标行：行 1, 1+STEP, …（每帧 +STEP 行带），≤ rows-4 留出带外保留窗空间。
    const STEP: usize = 3;
    let targets: Vec<f32> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let mut t = Vec::new();
        let mut r = 1usize;
        while r + 4 < l.rows && t.len() < 8 {
            t.push(l.row_top[r]);
            r += STEP;
        }
        t
    });
    if targets.len() < 3 {
        eprintln!("DIAG_GRID|SKIP 夹具行数不足做快滚 rows={rows}");
        return;
    }
    let hits_base = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    eprintln!(
        "DIAG_GRID|CONFIG inflight={} keep_rows={} bucket_px={} | doc_pages={} cols={} rows={} band0=({s0},{e0}) n={band0_count} scroll_frames={}",
        config::pdf::GRID_PREFETCH_INFLIGHT,
        GRID_KEEP_ROWS,
        config::pdf::GRID_BUCKET_PX,
        pages,
        cols,
        rows,
        targets.len()
    );
    // 快滚帧采样：每帧 off → (unloaded_visible, prev_band_kept, prev_band_evicted, hits_cum)。
    let mut prev_band = (s0, e0);
    let scroll_t0 = std::time::Instant::now();
    let mut rows_out: Vec<(f32, usize, usize, usize, u64)> = Vec::new();
    for off in targets {
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (unloaded, kept, evicted, hits) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let band = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            let unloaded = (band.0..=band.1)
                .filter(|p| !v.grid_thumbs.contains_key(p))
                .count();
            let mut kept = 0usize;
            let mut evicted = 0usize;
            for p in prev_band.0..=prev_band.1 {
                if v.grid_thumbs.contains_key(&p) {
                    kept += 1;
                } else {
                    evicted += 1;
                }
            }
            (unloaded, kept, evicted, v.obs.grid_placeholder_hits.get())
        });
        rows_out.push((off, unloaded, kept, evicted, hits));
        prev_band = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0))
        });
    }
    let scroll_wall = scroll_t0.elapsed();
    let last = rows_out.last().unwrap();
    let (stop_off, last_unloaded, hits_at_stop) = (last.0, last.1, last.4);
    eprintln!(
        "DIAG_GRID|SCROLL wall_ms={:.1} hits_delta={} stop_unloaded={}",
        scroll_wall.as_secs_f64() * 1000.0,
        hits_at_stop - hits_base,
        last_unloaded
    );
    for r in &rows_out {
        eprintln!(
            "DIAG_GRID|frame off={:.0} unloaded_visible={} prev_band_kept={} prev_band_evicted={} hits_cum={}",
            r.0, r.1, r.2, r.3, r.4
        );
    }
    // 停滚结算：推进真实帧直到「可见行」/「整带」全部缩略图就绪，记录帧数 + 墙钟，
    // 并统计每帧新就绪数（= 停滚后 worker 出图吞吐，判定派发独闸 vs worker 串行）。
    let settle_t0 = std::time::Instant::now();
    let mut frames_vis: Option<usize> = None;
    let mut frames_band: Option<usize> = None;
    let mut ready_per_frame: Vec<usize> = Vec::new();
    let mut prev_ready =
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_thumbs.len());
    for it in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (vis_ok, band_ok, ready_now) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let vis_ok = match l.first_visible_grid_row(stop_off, b.size.height.as_f32()) {
                None => true,
                Some((r0, r1)) => {
                    let s = l.row_page_start[r0];
                    let e = l.row_page_start[r1 + 1].saturating_sub(1);
                    (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
                }
            };
            let band_ok = match grid_visible_range(&l, stop_off, b.size.height.as_f32()) {
                None => true,
                Some((s, e)) => (s..=e).all(|p| v.grid_thumbs.contains_key(&p)),
            };
            (vis_ok, band_ok, v.grid_thumbs.len())
        });
        ready_per_frame.push(ready_now.saturating_sub(prev_ready));
        prev_ready = ready_now;
        if frames_vis.is_none() && vis_ok {
            frames_vis = Some(it + 1);
        }
        if frames_band.is_none() && band_ok {
            frames_band = Some(it + 1);
            break;
        }
    }
    let settle_wall = settle_t0.elapsed();
    let hits_after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    eprintln!(
        "DIAG_GRID|SETTLE vis_frames={:?} band_frames={:?} wall_ms={:.1} hits_growth={} ready/new_per_frame={:?}",
        frames_vis,
        frames_band,
        settle_wall.as_secs_f64() * 1000.0,
        hits_after - hits_at_stop,
        ready_per_frame
    );
}

/// 带宽预熟（诊断版，本线重订）：不 panic，返回完成度 + 墙钟 + 末态缓存条目数。门控 =
/// 「近+中带窗口刷齐 且连续多轮稳定」——**不再整本补齐**（长文档整本两档 242p 超 256MB
/// cap → LRU 滑动窗/永不完成负资产正是本模型根治对象；窗口固定几十 MB 有界常驻）。
/// 诊断口径：`done` = 当前窗口刷齐用时；`len` = 末态缓存条目数（≈ 近带×2 + 中带，远小于
/// 整本页数——用作「整本不再驻留」的 242p 对照证据）。墙钟预算 16000×2ms ≈ 32s 余量。
async fn diag_prewarm_full(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> (crate::pdf::PdfWorker, u64, usize, bool, f64, usize) {
    for _ in 0..20 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (worker, doc_id, page_count) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.worker.clone().expect("已打开文档应已连 worker"),
            v.doc_id,
            v.dims.len(),
        )
    });
    let (near, window, full_bucket, quick_bucket) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let (_, window, near, _, _) = v.grid_prewarm_pushed.expect("进入网格后应已推送带宽几何");
        let scale = v.scale_factor.max(1.0);
        let full_card = v.grid_card_width();
        (
            near,
            window,
            grid_bucket_width(full_card * scale),
            grid_bucket_width(crate::pdf::view::grid_quick_target_px(full_card * scale)),
        )
    });
    let done_ok = |entries: &[(usize, u32)]| -> bool {
        let near_ok = (near.0..=near.1).all(|p| {
            entries.iter().any(|(e, b)| *e == p && *b == full_bucket)
                && entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
        });
        let mid_ok = (window.0..=window.1).all(|p| {
            if p >= near.0 && p <= near.1 {
                return true;
            }
            entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
        });
        near_ok && mid_ok
    };
    let t0 = std::time::Instant::now();
    let mut prev = false;
    let mut last = 0usize;
    let mut steady = 0u32;
    let mut done = false;
    for _ in 0..16000 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        last = worker.grid_cache_len(doc_id);
        let ok = done_ok(&worker.grid_cache_buckets(doc_id));
        if ok && prev {
            steady += 1;
            if steady >= 3 {
                done = true;
                break;
            }
        } else {
            steady = 0;
        }
        prev = ok;
    }
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if !done {
        // 诊断留痕（禁当回归）：打印窗口完成度缺口，供人工核「门控为何未触发」。
        let ent = worker.grid_cache_buckets(doc_id);
        let missing_near: Vec<usize> = (near.0..=near.1)
            .filter(|p| {
                !(ent.iter().any(|(e, b)| e == p && *b == full_bucket)
                    && ent.iter().any(|(e, b)| e == p && *b == quick_bucket))
            })
            .collect();
        let missing_mid: Vec<usize> = (window.0..=window.1)
            .filter(|p| {
                !(*p >= near.0 && *p <= near.1)
                    && !ent.iter().any(|(e, b)| e == p && *b == quick_bucket)
            })
            .collect();
        eprintln!(
            "DIAG_GRID_LONG|band_prewarm NOT-done near={near:?} window={window:?} missing_near={missing_near:?}({}) missing_mid={missing_mid:?}({}) entries={}",
            missing_near.len(),
            missing_mid.len(),
            ent.len()
        );
    }
    (worker, doc_id, page_count, done, wall_ms, last)
}

/// 单一夹具快滚诊断主流程（长/短共用）：打印 `DIAG_GRID_LONG|<label>|...` 行。
async fn diag_scroll_flow(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    label: &str,
) {
    use std::time::Instant;
    // ① 页数/几何/满档字节估算 → 整本驻留覆盖比（scale_factor=2、默认卡宽）。
    let (pages, sf, card_px, bucket, aspect) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let full_card = v.grid_card_width();
        let sf = v.scale_factor.max(1.0);
        let bucket = grid_bucket_width(full_card * sf);
        let (pw, ph) = v.dims[0];
        (
            v.dims.len(),
            sf as f64,
            full_card as f64,
            bucket as f64,
            (ph / pw) as f64,
        )
    });
    let w = bucket; // 当前桶（卡宽×scale 量化）
    let h = (w * aspect).round();
    let bytes_full_card = (w * h * 4.0) as u64;
    let pages_256mb = (256u64 * 1024 * 1024) as f64 / bytes_full_card as f64;
    let coverage = pages as f64 / pages_256mb;
    eprintln!(
        "DIAG_GRID_LONG|{label}|pages={pages} sf={sf} card_px={card_px} bucket={bucket} bytes/full-card={bytes_mb:.2}MB pages_in_256MB={pages_256mb:.0} coverage_ratio={coverage:.2} (full_doc_est={est_mb:.0}MB vs 256MB cap)",
        label = label,
        pages = pages,
        sf = sf,
        card_px = card_px,
        bucket = bucket,
        bytes_mb = bytes_full_card as f64 / (1024.0 * 1024.0),
        pages_256mb = pages_256mb,
        coverage = coverage,
        est_mb = pages as f64 * bytes_full_card as f64 * 1.25 / (1024.0 * 1024.0),
    );
    // ② 带宽预熟（计时 + 完成度 + 末态条目；**窗口固定几十 MB，不做整本补齐**——242p
    //    整本两档 535MB 超 256MB cap 的 LRU 滑动窗/永不完成即被本模型根治，见 242p 对照）。
    let (worker, doc_id, page_count, prewarm_done, prewarm_ms, prewarm_len) =
        diag_prewarm_full(holder, cx).await;
    eprintln!(
        "DIAG_GRID_LONG|{label}|band_prewarm done={prewarm_done} wall_ms={prewarm_ms:.0} cache_len={prewarm_len} (whole_doc_pages={page_count}; band_resident={band_est}MB)",
        label = label,
        prewarm_done = prewarm_done,
        prewarm_ms = prewarm_ms,
        prewarm_len = prewarm_len,
        page_count = page_count,
        band_est = (prewarm_len as f64 * bytes_full_card as f64 * 2.0 / 3.0) / (1024.0 * 1024.0),
    );
    // ③ 快滚：每帧 +3 行带 × 多帧（跨多屏），采样 (off, unloaded_visible, hits)。
    let targets: Vec<f32> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let mut t = Vec::new();
        let mut r = 1usize;
        while r + 4 < l.rows && t.len() < 8 {
            t.push(l.row_top[r]);
            r += 3;
        }
        t
    });
    let hits_base = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let cache_before = worker.grid_cache_len(doc_id);
    let scroll_t0 = Instant::now();
    let mut prev_band = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        grid_visible_range(&l, 0.0, b.size.height.as_f32()).unwrap_or((0, 0))
    });
    let mut rows_out: Vec<(f32, usize, usize, usize, u64)> = Vec::new();
    for off in &targets {
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (unloaded, kept, evicted, hits) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let band = grid_visible_range(&l, *off, b.size.height.as_f32()).unwrap_or((0, 0));
            let unloaded = (band.0..=band.1)
                .filter(|p| !v.grid_thumbs.contains_key(p))
                .count();
            let mut kept = 0usize;
            let mut evicted = 0usize;
            for p in prev_band.0..=prev_band.1 {
                if v.grid_thumbs.contains_key(&p) {
                    kept += 1;
                } else {
                    evicted += 1;
                }
            }
            (unloaded, kept, evicted, v.obs.grid_placeholder_hits.get())
        });
        rows_out.push((*off, unloaded, kept, evicted, hits));
        prev_band = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            grid_visible_range(&l, *off, b.size.height.as_f32()).unwrap_or((0, 0))
        });
    }
    let scroll_wall = scroll_t0.elapsed();
    let last = rows_out.last().unwrap();
    let (stop_off, _, hits_at_stop) = (last.0, last.1, last.4);
    eprintln!(
        "DIAG_GRID_LONG|{label}|scroll_frames={frames} scroll_wall_ms={wall_ms:.1} hits_delta={hits_delta} stop_unloaded={stop_unloaded}",
        label = label,
        frames = rows_out.len(),
        wall_ms = scroll_wall.as_secs_f64() * 1000.0,
        hits_delta = hits_at_stop - hits_base,
        stop_unloaded = last.1,
    );
    for r in &rows_out {
        eprintln!(
            "DIAG_GRID_LONG|{label}|frame off={off:.0} unloaded_visible={unloaded} prev_band_kept={kept} prev_band_evicted={evicted} hits_cum={hits}",
            label = label,
            off = r.0,
            unloaded = r.1,
            kept = r.2,
            evicted = r.3,
            hits = r.4,
        );
    }
    // ④ 停滚结算：可见带全有纹理需多少帧/ms + 每帧新就绪（worker 串行出图吞吐）。
    let settle_t0 = Instant::now();
    let mut frames_vis: Option<usize> = None;
    let mut frames_band: Option<usize> = None;
    let mut ready_per_frame: Vec<usize> = Vec::new();
    let mut prev_ready =
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_thumbs.len());
    for it in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (vis_ok, band_ok, ready_now) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = stop_off;
            let vis_ok = match l.first_visible_grid_row(off, b.size.height.as_f32()) {
                None => true,
                Some((r0, r1)) => {
                    let s = l.row_page_start[r0];
                    let e = l.row_page_start[r1 + 1].saturating_sub(1);
                    (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
                }
            };
            let band_ok = match grid_visible_range(&l, off, b.size.height.as_f32()) {
                None => true,
                Some((s, e)) => (s..=e).all(|p| v.grid_thumbs.contains_key(&p)),
            };
            (vis_ok, band_ok, v.grid_thumbs.len())
        });
        ready_per_frame.push(ready_now.saturating_sub(prev_ready));
        prev_ready = ready_now;
        if frames_vis.is_none() && vis_ok {
            frames_vis = Some(it + 1);
        }
        if frames_band.is_none() && band_ok {
            frames_band = Some(it + 1);
            break;
        }
    }
    let settle_wall = settle_t0.elapsed();
    let hits_after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let cache_after = worker.grid_cache_len(doc_id);
    eprintln!(
        "DIAG_GRID_LONG|{label}|settle vis_frames={frames_vis:?} band_frames={frames_band:?} wall_ms={wall_ms:.1} hits_growth={hits_growth} ready/new_per_frame={ready_per_frame:?}",
        label = label,
        frames_vis = frames_vis,
        frames_band = frames_band,
        wall_ms = settle_wall.as_secs_f64() * 1000.0,
        hits_growth = hits_after - hits_at_stop,
        ready_per_frame = ready_per_frame,
    );
    let dropped = cache_before.saturating_sub(cache_after);
    eprintln!(
        "DIAG_GRID_LONG|{label}|evict cache_len_before={cache_before} cache_len_after={cache_after} dropped={dropped} ({cache_after}/2pages={two_pages})",
        label = label,
        cache_before = cache_before,
        cache_after = cache_after,
        dropped = dropped,
        two_pages = 2 * page_count,
    );
}

/// 长文档（`target/pdf测试长.pdf`，16MB）快滚诊断：整本预熟 → 快滚 → 结算 → 逐出判。
#[gpui::test]
async fn grid_diag_long_doc_fast_scroll(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let long = manifest.join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP: missing target/pdf测试长.pdf（长文档夹具未装配，本线不判）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_path(&holder, cx, long);
    diag_scroll_flow(&holder, cx, "long").await;
}

/// 短文档（87 页 pdf测试2.pdf）同场景对照（同一 diag 主流程，供长 vs 短表）。
#[gpui::test]
async fn grid_diag_short_doc_fast_scroll(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    diag_scroll_flow(&holder, cx, "short87").await;
}

// ---- 本批「以视口为中心的水平带宽预熟 + 常驻」（M1+T6）验收 ----

/// 等 worker 把当前文档**以视口中心为核心的带宽**预熟补齐：近带（[`GridPrewarmGeom::near`]）
/// 全清+低清双档、中带（`window`\`near`）仅低清、更远不预熟。门控 = 「近带页都有全清与
/// 低清、中带页都有低清 且 连续多轮稳定」——`grid_cache_buckets` 是同步查询，worker 必在
/// 回答前把在飞的那页渲完，连续 3 轮计数不变即预熟完成（向外扫描过窗口、无更多页在飞）。
/// K194 预存白名单：夹具 259 页、断言用动态 `dims.len()` 与几何窗口；栅格真实走 worker
/// （每页近带两档 ~10-20ms debug），轮询上限 ~4000 帧 × 2ms ≈ 8s+ 墙钟余量。
/// 返回 `(worker, doc_id, page_count, near, window, full_bucket, quick_bucket)`——带宽
/// 区间取 **view 确实下发（`grid_prewarm_pushed`）** 的几何（非重算），断言锁真实对位量。
async fn grid_prewarm_band_done(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> (
    crate::pdf::PdfWorker,
    u64,
    usize,
    (usize, usize),
    (usize, usize),
    u32,
    u32,
) {
    // 先泵几帧确保进入网格后的首帧已把带宽几何推送（set_grid_mode 无 Window 路径在首帧
    // 可能因容器未布局而 None，靠下帧 ensure_window_grid(Some(window)) 补推）。
    for _ in 0..20 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (worker, doc_id, page_count, center, near, window, full_bucket, quick_bucket) =
        cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let (center, window, near, _logical_bucket, _storm) =
                v.grid_prewarm_pushed.expect("进入网格后应已推送带宽几何");
            let scale = v.scale_factor.max(1.0);
            let full_card = v.grid_card_width();
            (
                v.worker.clone().expect("已打开文档应已连 worker"),
                v.doc_id,
                v.dims.len(),
                center,
                near,
                window,
                grid_bucket_width(full_card * scale),
                grid_bucket_width(crate::pdf::view::grid_quick_target_px(full_card * scale)),
            )
        });
    assert!(page_count > 8, "夹具需多页，实际 {page_count}");
    let _ = center;
    let done_ok = |entries: &[(usize, u32)]| -> bool {
        // 近带页：全清 + 低清双档；中带页（window 内 beyond near）：仅低清。
        let near_ok = (near.0..=near.1).all(|p| {
            entries.iter().any(|(e, b)| *e == p && *b == full_bucket)
                && entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
        });
        let mid_ok = (window.0..=window.1).all(|p| {
            if p >= near.0 && p <= near.1 {
                return true; // 近带已在前面上文覆盖
            }
            entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
        });
        near_ok && mid_ok
    };
    let mut filled = false;
    let mut prev = false;
    let mut steady = 0u32;
    for _ in 0..4000 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ok = done_ok(&worker.grid_cache_buckets(doc_id));
        if ok && prev {
            steady += 1;
            if steady >= 3 {
                filled = true;
                break;
            }
        } else {
            steady = 0;
        }
        prev = ok;
    }
    assert!(
        filled,
        "带宽预熟应把当前窗口刷齐（近带双档 + 中带低清）并停稳（near={near:?} window={window:?}）"
    );
    (
        worker,
        doc_id,
        page_count,
        near,
        window,
        full_bucket,
        quick_bucket,
    )
}

/// a（本批验收）：进入网格 → 空闲带宽预熟把当前窗口补进 worker 网格缓存（近带
/// `[near]` 全清+低清双档、中带 window\near 仅低清、`grid_cache_len` **≈窗口页数而非整本
/// 页数**——长文档整本不再驻留）→ 随后整文档快滚（下 + 回），worker 带宽缓存往返前后
/// 仍驻留、停滚后可见带纹理就绪。直击旧「整本预熟 242p 超 256MB cap → LRU 滑动窗弃首带
/// → 回看整带重渲 + 整本永不完成」负资产根治。
#[gpui::test]
async fn grid_prewarm_fills_and_scroll_cached(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    let (worker, doc_id, page_count, near, _window, full_bucket, quick_bucket) =
        grid_prewarm_band_done(&holder, cx).await;
    // ① 带宽预熟补齐：近带页双档、中带仅低清（`grid_prewarm_band_done` 已断言）；这里再
    // 复核「不整本两档补齐」——近带仅 45 页×2 档 + 中带单档（87p 夹具窗口覆盖整本，条目
    // ≈ 132 仍 **< 2×87=174**；242p 长文档窗口条目远小于整本两档——见 grid_band_residency
    // 与 242p DIAG 对照），而非旧整本 2×页数补满。
    let len_before = worker.grid_cache_len(doc_id);
    assert!(
        len_before < 2 * page_count,
        "带宽预熟后缓存条目应 < 整本两档 2×页数 {twice}（不整本两档补齐；实际 {len_before}，87p 夹具窗口覆盖整本 → 近带双档 + 中带单档，仍 < 2× 页数）",
        twice = 2 * page_count
    );
    assert!(
        len_before >= 2,
        "带宽预熟后至少近带 2+ 条目（实际 {len_before}）"
    );
    // ② 整文档快滚「下 → 回」：worker 带宽缓存往返前后仍驻留（旧整本 LRU 会把远端逐出、
    //     回程整本重栅）；停滚后可见带纹理就绪（缓存命中下的快就绪；K138 锁整带真实几何）。
    let (_deep_off, _) = storm_scroll_frames(&holder, cx, 6);
    let mut settled = false;
    for _ in 0..300 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if settled {
            break;
        }
    }
    assert!(
        settled,
        "快滚到深部后可见带应有纹理（view 按需派发/风暴低清兜底）"
    );
    // 回程：回滚到顶部，推进到顶部带全有纹理（顶部带 = 原近带仍驻留 worker → 缓存命中）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(0.)));
        });
    });
    let mut back_settled = false;
    for _ in 0..300 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        back_settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if back_settled {
            break;
        }
    }
    assert!(
        back_settled,
        "回程后顶部可见带应全有纹理（近带缓存命中，零重载）"
    );
    // ③ 带宽常驻：往返后原近带（顶部）在 worker 缓存仍双档驻留（不逐出）。
    let entries = worker.grid_cache_buckets(doc_id);
    let near_ok = (near.0..=near.1).all(|p| {
        entries.iter().any(|(e, b)| *e == p && *b == full_bucket)
            && entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
    });
    assert!(
        near_ok,
        "往返滚动后原近带 {near:?} 双档仍驻留 worker 缓存（不回退到 LRU 滑动窗弃首带）"
    );
}

/// b（本批验收「窗口内滚回零重渲 + 常驻有界」，旧「远返永驻留」重订为带宽语义
/// 【K191 照新语义】）：整本驻留已按新模型废弃——快滚出窗口后远带按 LRU 兜底逐出属设计（回
/// 旧带天然重渲，6b 已注释）；本测试锁 **窗口内** 往返：预熟**以视口为中心的带宽** →
/// 窗口内前滚 → 滚回顶部带 → `grid_placeholder_hits` 回程 ~0（在窗口内命中缓存不重渲——
/// 旧整本 242p 超 256MB cap → LRU 滑动窗弃首带 → 回程整本重渲数百脉冲，基线 873），且
/// worker 缓存**有界**（`< 2×页数`，不整本两档补齐）+ 顶部近带常驻不逐出。fixture 用
/// `pdf测试2.pdf` + `set_grid_zoom(×4)`（2 列 → 窗口 ±10 行 ×2 ≈42 页 < 87 页，窗口语义
/// 可观测；文本渲染快，回程队列不压在扫描件串行吞吐墙上——242p 扫描件吞吐墙由 6e DIAG 取证）。
#[gpui::test]
async fn grid_keep_all_no_reevap_on_far_return(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 缩至 2 列（140×4=560）→ 窗口 ±10 行 ×2 ≈42 页 < 87 页（窗口与远带都可观测）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_zoom(4.0, cx);
        });
    });
    pump_grid_frames(cx, 30);
    let (worker, doc_id, page_count, near, window, full_bucket, quick_bucket) =
        grid_prewarm_band_done(&holder, cx).await;
    // 常驻有界：worker 缓存条目 < 整本两档 2×页数（窗口带宽远小于整本——不整本补齐）。
    let len_before = worker.grid_cache_len(doc_id);
    assert!(
        len_before < 2 * page_count,
        "带宽常驻应 < 整本两档 2×页数 {twice}（整本不再补齐；实际 {len_before}，窗口 §近带双档+中带单档≈{win_est}）",
        twice = 2 * page_count,
        win_est = (near.1 - near.0 + 1) * 2 + (window.1 - window.0 + 1) - (near.1 - near.0 + 1)
    );
    // 窗口内前滚 2 帧（×3 行 = 6 行 → 仍在顶部窗口行 0..11 内，已预熟缓存）。
    let (_fwd_off, _) = storm_scroll_frames(&holder, cx, 2);
    let mut settled = false;
    for _ in 0..300 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if settled {
            break;
        }
    }
    assert!(settled, "窗口内前滚落点可见带应有纹理");
    let hits_before = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    // 回滚到顶部（原近带仍驻留 → 缓存命中）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(0.)));
        });
    });
    let mut back_settled = false;
    for _ in 0..400 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        back_settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if back_settled {
            break;
        }
    }
    assert!(back_settled, "回程后顶部可见带应全有纹理");
    let hits_after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let return_delta = hits_after - hits_before;
    eprintln!("DIAG_GRID|far_return placeholder_delta={return_delta}");
    // 回程占位 ~0：顶部近带仍在 worker 带宽缓存 → 回滚命中缓存，占位只来自 1-2 帧前缘；
    // 旧整本语义重栅数百脉冲（242p 基线 hits≈873）。界取 160（可见带 ~25 卡 × 1-2 前缘帧；
    // K173 不锁假绿：即使 0 也是真零重载——近带双档仍驻留已单独断言）。
    assert!(
        return_delta <= 160,
        "回程占位 delta {return_delta} 应 ~0（窗口带宽缓存命中零重栅）"
    );
    // 窗口常驻硬证：往返后顶部原近带**双档**仍驻留 worker 缓存（窗口内不逐出）。
    let entries = worker.grid_cache_buckets(doc_id);
    let near_ok = (near.0..=near.1).all(|p| {
        entries.iter().any(|(e, b)| *e == p && *b == full_bucket)
            && entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
    });
    assert!(
        near_ok,
        "往返后原近带 {near:?} 双档仍驻留 worker 缓存（窗口内常驻不逐出）"
    );
    eprintln!("DIAG_GRID|far_return placeholder_delta={return_delta}");
}

/// 6a（本线新验收「带宽驻留分层」）：推进带宽预熟后按 `worker.grid_cache_buckets` 逐页
/// 断言——**近带页具双档**（全清桶 + 低清桶）、**中带页仅低清**（无全清桶——「中带仅
/// 低清」的内存验证，K181 式正反双向：同一输入中带页有 low 必无 full）、**远带页无预熟
/// 缓存**（直到按需）。**用长文档 `pdf测试长.pdf`（242p，5 列 49 行）**——窗口 ±10 行
/// ≈42 页 < 242p，远带才有意义（87p 夹具窗口覆盖整本、无远带可断）。期望区间取 view
/// 真实下发几何 `grid_prewarm_pushed`（K177 对位量）。缺长夹具 → SKIP（K66 路径口径）。
#[gpui::test]
async fn grid_band_residency_near_full_mid_low_far_none(cx: &mut TestAppContext) {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let long = manifest.join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP: missing target/pdf测试长.pdf（长文档夹具未装配，远带驻留断言不判）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_path(&holder, cx, long);
    let (worker, _doc_id, page_count, near, window, full_bucket, quick_bucket) =
        grid_prewarm_band_done(&holder, cx).await;
    let entries = worker.grid_cache_buckets(_doc_id);
    // ① 近带页：全清 + 低清双档都到位。
    for p in near.0..=near.1 {
        let has_full = entries.iter().any(|(e, b)| *e == p && *b == full_bucket);
        let has_quick = entries.iter().any(|(e, b)| *e == p && *b == quick_bucket);
        assert!(
            has_full && has_quick,
            "近带页 {p}（near={near:?}）应具全清({full_bucket}) + 低清({quick_bucket}) 双档"
        );
    }
    // ② 中带页（window \ near）：仅低清，**无全清桶**（内存验证：worker 不会给中带渲全清）。
    for p in (window.0..=window.1).filter(|p| *p < near.0 || *p > near.1) {
        let has_full = entries.iter().any(|(e, b)| *e == p && *b == full_bucket);
        let has_quick = entries.iter().any(|(e, b)| *e == p && *b == quick_bucket);
        assert!(
            has_quick,
            "中带页 {p}（window={window:?} \\ near）应已有低清桶"
        );
        assert!(
            !has_full,
            "中带页 {p} 不应被预熟全清桶（中带仅低清，内存验证被击穿）"
        );
    }
    // ③ 远带页（window 外、文档深处）无预熟缓存：取「窗口外且距窗口 ≥1 行」的末页断言
    //    两档都无条目（未被整本预熟扫到；直到 view 按需派发才有）。
    let far_page = (window.1 + 5).min(page_count.saturating_sub(1));
    let far_full = entries
        .iter()
        .any(|(e, b)| *e == far_page && *b == full_bucket);
    let far_quick = entries
        .iter()
        .any(|(e, b)| *e == far_page && *b == quick_bucket);
    assert!(
        !far_full && !far_quick,
        "远带页 {far_page}（窗口 {window:?} 外）不应有预熟缓存（整本预熟已取消）"
    );
    eprintln!(
        "DIAG_GRID|band_residency near={near:?} window={window:?} far_none_page={far_page} entries={}",
        entries.len()
    );
}

/// 6b（本线新验收「滚动重定中心 + 窗口内滚回命中缓存」）：预熟定心于**中段页** → 窗口内
/// 快滚若干屏（不越出原窗口）→ **滚回原近/中带** → 回程 `grid_placeholder_hits` ~0（在
/// 当前窗口内命中缓存不重渲——对比旧整本 242p 基线回程 hits≈873：整本两档 535MB 超 256MB
/// cap → LRU 滑动窗弃首带 → 整带重渲；新模型窗口固定几十 MB 有界常驻，滚回当前窗口内
/// 命中零重栅）。**fixture 选 pdf测试2.pdf（87 页文本型、渲染快）+ `set_grid_zoom(×4)`
/// 使 2 列** → 窗口 ±10 行 ≈42 页 < 87 页（窗口语义可观测），且文本渲染快 → 回程队列
/// 不压在旧整本语义的串行增面重渲上（长扫描件 242p 的 worker 串行吞吐墙是既有物理墙，
/// 用 6e 的 242p DIAG 单独取证；本测试 B 只锁「窗口内命中零重渲」的回归语义）。
#[gpui::test]
async fn grid_scroll_recenters_band_cached_rollback(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 缩至 2 列（140×4=560）→ 窗口 ±10 行 ×2 ≈42 页 < 87 页，窗口语义可观测。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_zoom(4.0, cx);
        });
    });
    pump_grid_frames(cx, 30);
    // 预熟定心于中段行（row 12，留足上下窗口空间；87p 2 列 ≈44 行）。
    let mid_off = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        assert!(l.cols == 2, "grid_zoom=4 应给 2 列，实际 cols={}", l.cols);
        assert!(l.rows > 20, "夹具需 >20 行网格，实际 {}", l.rows);
        l.row_top[12]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(-mid_off)));
        });
    });
    let (worker, doc_id, _page_count, near, _window, full_bucket, quick_bucket) =
        grid_prewarm_band_done(&holder, cx).await;
    // 窗口内快滚 3 帧（×3 行 = 9 行 → row 21，仍在原窗口行 2..22 内，全部已预熟缓存）。
    let (_fwd_off, _) = storm_scroll_frames(&holder, cx, 3);
    // 停滚：推进到当前可见带全有纹理（缓存命中快就绪；不退回 05c1506 前空白）。
    let mut settled = false;
    for _ in 0..300 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if settled {
            break;
        }
    }
    assert!(settled, "窗口内前滚落点可见带应有纹理");
    let hits_before = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    // 回滚到中段原近带（直接落到中段行顶，单帧跳变——中间无逐行穿行带）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(-mid_off)));
        });
    });
    let mut back_settled = false;
    for _ in 0..400 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        back_settled = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let (s, e) = grid_visible_range(&l, off, b.size.height.as_f32()).unwrap_or((0, 0));
            (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if back_settled {
            break;
        }
    }
    assert!(back_settled, "滚回原中段可见带应全有纹理");
    let hits_after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .grid_placeholder_hits
            .get()
    });
    let return_delta = hits_after - hits_before;
    eprintln!("DIAG_GRID|recenter_rollback placeholder_delta={return_delta}");
    // 窗口内回程 ~0：原带宽（含近带）仍驻留 worker 缓存 → 滚回命中零重栅；旧整本语义
    // 242p 基线回程 hits≈873（滑动窗弃首带 → 整带重渲）。界取 160（可见带 ~25 卡 × 各 1-2
    // 无纹理前缘帧 + 缓存命中的往返前缘，远小于重栅量级；K173 不锁假绿：即使 0 也是真
    // 零重载——近带双档仍驻留已单独断言）。
    assert!(
        return_delta <= 160,
        "窗口内回滚占位 delta {return_delta} 应 ~0（对比旧基线 873 hits）"
    );
    // worker 缓存未逐出：原中段近带双档仍驻留（窗口常驻，无 LRU 滑动窗弃带）。
    let entries = worker.grid_cache_buckets(doc_id);
    let near_ok = (near.0..=near.1).all(|p| {
        entries.iter().any(|(e, b)| *e == p && *b == full_bucket)
            && entries.iter().any(|(e, b)| *e == p && *b == quick_bucket)
    });
    assert!(
        near_ok,
        "滚回后原中段近带 {near:?} 双档仍驻留 worker 缓存（滚动重定中心不逐出旧带宽）"
    );
}

/// 6c（本线新验收「可视带永不失图不变式」）：带宽预熟 + 滚动重定中心期间，**可视带 +
/// 保留窗恒有图**——两次快滚（下/回不同方向）落点停稳后，当前可视带（`first_visible_grid_row`
/// 直接行区间，K138 锁真实对位量）逐页在 `grid_thumbs` 有纹理；不退回 05c1506 之前空白。
/// 既有 `evict_grid_thumbs` keep_range 保纹理不被窗口预熟破坏（K153/K191 照既定机制）。
#[gpui::test]
async fn grid_visible_band_invariant_kept(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    grid_prewarm_band_done(&holder, cx).await;
    // ① 初始可视带已全有纹理（进入网格 + 预熟窗口后）。
    assert!(
        grid_visible_all_textured(&holder, cx),
        "初始可视带应全有纹理"
    );
    // ② 下滚风暴到文档中部 → 停稳，可视带恒有纹理。
    let (_mid_off, _) = storm_scroll_frames(&holder, cx, 4);
    pump_grid_frames(cx, 300);
    assert!(
        grid_visible_all_textured(&holder, cx),
        "下滚落点可视带应全有纹理"
    );
    // ③ 上滚风暴回顶部 → 停稳，可视带仍恒有纹理（回看近带缓存命中零重载）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(0.)));
        });
    });
    pump_grid_frames(cx, 300);
    assert!(
        grid_visible_all_textured(&holder, cx),
        "回滚顶部可视带应全有纹理"
    );
}

/// 探针 `grid_dispatch_order`（风暴分支按「超前中心 = 中心 + 滚动方向 × 2 行」排序，
/// 同方向内仍距超前中心近优先；落后方向页被排到预算外）。上滚为对称镜像（不重复测）。
#[gpui::test]
async fn grid_storm_direction_prefetch_ahead_first(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 前置：首屏带打满（已有图的页风暴不派，纯验证「新入带无图页」的派发序）。
    let (first_band, _, _) = expected_grid_band(&holder, cx, 0.0);
    let mut primed = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (first_band.0..=first_band.1).all(|p| v.grid_thumbs.contains_key(&p))
        });
        if primed {
            break;
        }
    }
    assert!(primed, "前置：首屏带应打满（{first_band:?}）");
    // 下跳 3 行带到文档中部（row_top[3]；非末部，超前中心有空间）：相邻帧偏移差远超
    // 风暴阈值 → 下一帧必入风暴态 dir=+1。取中部带保证超前中心（中心 + cols×2 页）
    // 不越文档末尾（87 页 5 列 ≈18 行，row_top[3] ≈ 页 15-20，超前 ≈ 25-30 < 87）。
    let jump_off = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        assert!(l.rows > 5, "夹具需 ≥6 行网格，实际 {}", l.rows);
        l.row_top[3]
    });
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.grid_scroll.set_offset(gpui::point(px(0.), px(-jump_off)));
        });
    });
    // 下跳后跑 **1** 个风暴帧即读派发序：预熟可能已让新入带 worker 缓存命中，风暴连续
    // 帧 8/帧把新带快速打满——第 2+ 帧再读序就全已就绪、序是空（无当年帧派发）。首帧
    // 一定还有「视图无图、缓存在 worker」的页（prewarm 只填 worker 不填 view grid_thumbs）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    let _ = cx.refresh();
    cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(2));
    // 读本帧派发序 + 风暴/方向/新带中心（与 `schedule_grid_thumbs` 同口径 `(s+e)/2`）。
    let (order, storm, dir, center, band) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (s, e) = grid_visible_range(&l, jump_off, b.size.height.as_f32()).unwrap_or((0, 0));
        (
            v.obs.grid_dispatch_order.clone(),
            v.grid_storm,
            v.grid_scroll_dir,
            (s + e) / 2,
            (s, e),
        )
    });
    assert!(storm, "下跳后应入风暴态（grid_storm=true）");
    assert_eq!(dir, 1, "下滚风暴方向应 = +1");
    assert!(
        !order.is_empty(),
        "风暴帧应有派发（新入带无图页）；带 {band:?} 中心 {center}，序 {order:?}"
    );
    eprintln!("DIAG_GRID|storm_direction order={order:?} center={center} dir={dir} band={band:?}");
    assert!(
        order.iter().all(|&p| p >= center),
        "下滚风暴派发应先覆盖方向前向：全部 {order:?} 应 ≥ 中心页 {center}（超前优先，落后仅保留窗）"
    );
}

#[gpui::test]
async fn grid_thumbnails_fetched_into_slots(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let pdf_path = test_util::test_pdf_paths()[1].clone();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        *holder.borrow_mut() = Some(pdf.clone());
        GridHost { pdf }
    });
    cx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        cx.run_until_parked();
        loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(&holder, cx);

    // 效果断言：网格缩略图经 request_grid（背景信道，每帧 ≤GRID_PREFETCH_INFLIGHT）
    // 真实拉取入槽——推进虚拟时钟驱动 16ms 泵 + 少量真实等待给 pdfium worker。
    let mut got = false;
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        got = cx.update(|_w, cx| {
            !holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_thumbs
                .is_empty()
        });
        if got {
            break;
        }
    }
    assert!(
        got,
        "网格缩略图应经 request_grid 拉取入 grid_thumbs（带内首屏）"
    );
}
