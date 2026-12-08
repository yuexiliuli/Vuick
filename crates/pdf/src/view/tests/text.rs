use super::*;

/// C9：双击选词 —— 单击点位选中（1 字符）→ 同点双击（count=2）→ 选中整词（同行内左右
/// 连续非空白；期望 = `page_segment_text(词区间)`，与 `selected_text` 同一装配）。
/// 判别（撤点击计数分支即红）：双击退回点位选中 → 1 字符 ≠ 整词。
#[gpui::test]
async fn double_click_selects_word(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);

    // 页 0（标题页）取第一个干净词（≥3 字），期望词文本从真实字符数据推导（K177）。
    let (word_lo, word_hi, expected) = cx.update(|_w, cx| {
        let _ = holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(0));
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let t = v.text_pages.get(&0).expect("页 0 文本应已缓存");
        let words = clean_words(t);
        assert!(!words.is_empty(), "页 0 应含干净词（>3 字连续非空白段）");
        let (lo, hi) = words[0];
        let expected = page_segment_text(t, lo, hi);
        assert!(
            expected.chars().count() >= 3,
            "词应 ≥3 字（判别力），实际 {expected:?}"
        );
        (lo, hi, expected)
    });
    let ci = (word_lo + word_hi) / 2;
    let at = c9_char_window(&holder, &mut cx, 0, ci);

    // ① 单击 = 点位选中（既有语义不回归）：selected_text 仅 1 字符，非整词。
    simulate_multi_click(&mut cx, at, &[1]);
    let single = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).selected_text());
    assert_eq!(
        single.as_ref().map(|s| s.chars().count()),
        Some(1),
        "单击应为点位选中（1 字符），实际 {single:?}"
    );

    // ② 同点双击 → 选中整词（判别：撤计数分支退回点位 = 1 字符 ≠ 词 → 红）。
    simulate_multi_click(&mut cx, at, &[1, 2]);
    let got = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).selected_text());
    assert_eq!(got.as_deref(), Some(expected.as_str()), "双击应选中整词");
}

/// C9：三击选行 —— 找一行含 ≥2 个干净词（词 span < 行 span，如标题页标签/值对行
/// 「研  究  方  向   农业信息技术」）的词 → 三击（count=1,2,3）→ 选中整行（同一行分桶
/// 全部字符；期望 = `page_segment_text(行区间)` 含行内首尾字符、无内部换行时单行）。
/// 判别：①撤计数分支 → 三击退回点位（1 字符 ≠ 行）红；②三击误用双击（词）语义 → 词串 ≠
/// 行串且选区 span 不盖整行 = 红。
#[gpui::test]
async fn triple_click_selects_full_line(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);

    // 页 0 找一个「行 span 严格大于词 span」的干净词（标签/值对行才有）。
    let (word_lo, word_hi, rlo, rhi, expected_line) = cx.update(|_w, cx| {
        let _ = holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(0));
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let t = v.text_pages.get(&0).expect("页 0 文本应已缓存");
        let (lo, hi) = clean_words(t)
            .iter()
            .copied()
            .find(|&(lo, hi)| {
                let (rl, rh) = row_of(t, lo);
                rh - rl > hi - lo
            })
            .expect("页 0 应含「行 span > 词 span」的干净词（标签/值行）");
        let (rl, rh) = row_of(t, lo);
        let expected = page_segment_text(t, rl, rh);
        (lo, hi, rl, rh, expected)
    });
    assert!(
        rhi - rlo > word_hi - word_lo,
        "行 span 应严格大于词 span（三击 ≠ 双击语义的判别前提）"
    );
    let ci = (word_lo + word_hi) / 2;
    let at = c9_char_window(&holder, &mut cx, 0, ci);

    // 三击 → 选中整行。
    simulate_multi_click(&mut cx, at, &[1, 2, 3]);
    let (got, range) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.selected_text(), v.selection())
    });
    assert_eq!(
        range,
        Some(((0, rlo), (0, rhi))),
        "三击选区应精确覆盖整行（K138 对位量）"
    );
    assert_eq!(
        got.as_deref(),
        Some(expected_line.as_str()),
        "三击应选中整行文本"
    );
}

/// 包1 1c 探针（正式计数，打印无硬断言）：直接调用 `update_tile_budget_and_degrade`（本机
/// pdfium 不可跑时唯一可执行的几何重消费方——不要求 worker），读 [`tiles::geom_evals`]
/// 计数，报告单次 budget 调用内 `page_visible_rect`/`page_tile_window` 求值次数。
/// 判别（1c）：同参去重生效 = 每可见页 `page_tile_window` 从 2-3 次(逐页循环+钉住循环
/// 重复求值) 降到 1 次。before/after 同窗对比见战役记录。
/// `#[cfg(debug_assertions)]`：`geom_evals` 计数仅 debug 编译（release 测试构建不存在）。
#[cfg(debug_assertions)]
#[gpui::test]
async fn geom_eval_probe_budget_call(cx: &mut TestAppContext) {
    let (holder, vcx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 8]);
    for _ in 0..6 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    for _ in 0..3 {
        vcx.update(|window, cx| {
            let binding = holder.borrow();
            let v = binding.as_ref().unwrap();
            v.update(cx, |v, _cx| {
                let vh = f32::from(v.scroll.bounds().size.height);
                let sy = f32::from(-v.scroll.offset().y);
                let pw = v.page_width();
                let sf = window.scale_factor();
                let n = v.dims.len();
                // 强制健康预算（不触顶 → 走「全钉住」分支）：该分支对每可见页 2 次重复
                // `page_tile_window`（逐页 loop1 + 钉住枚举 loop2），是 1c 去重的目标路径。
                v.tile_budget_cap_override = Some(1 << 40);
                crate::pdf::view::tiles::geom_evals::reset();
                // 包2 2a 后 budget 自管理可见 span（不再由调用方传；allow=false = 全量重推）。
                let _ = v.update_tile_budget_and_degrade(0, n - 1, sy, vh, pw, sf, false, window);
                let r = crate::pdf::view::tiles::geom_evals::rect();
                let t = crate::pdf::view::tiles::geom_evals::tile_win();
                let pinned = v
                    .tile_budget_state
                    .as_ref()
                    .map(|s| s.pinned.len())
                    .unwrap_or(0);
                eprintln!(
                    "[GEOM-PROBE] budget-call pages={n} pinned_cells={pinned}: page_visible_rect={r} page_tile_window={t}"
                );
            });
        });
    }
}

/// 包2 2a 判别：预算**几何缓存复用**——同参静态帧（key 命中 + allow_geom_reuse=true）
/// 直接复用上帧缓存：`page_visible_rect`/`page_tile_window` 计数**归零**（=0，判别核心），
/// 且输出（tile_budget_state）与全量重推**逐字节恒等**（K153）；非静态帧（key 变，如滚动）
/// 计数非 0（照常重推，不误跳）。合成 viewer（无 pdfium）+ 强制健康预算走「全钉住」分支。
#[cfg(debug_assertions)]
#[gpui::test]
async fn budget_geom_reuse_skips_geometry_and_output_identical(cx: &mut TestAppContext) {
    let (holder, vcx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 8]);
    for _ in 0..6 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    for _ in 0..3 {
        vcx.update(|window, cx| {
            let binding = holder.borrow();
            let v = binding.as_ref().unwrap();
            v.update(cx, |v, _cx| {
                let vh = f32::from(v.scroll.bounds().size.height);
                let sy = f32::from(-v.scroll.offset().y);
                let pw = v.page_width();
                let sf = window.scale_factor();
                let n = v.dims.len();
                v.tile_budget_cap_override = Some(1 << 40);
                // ① 首算全量（allow=false）→ 几何计数 > 0，记输出快照。
                crate::pdf::view::tiles::geom_evals::reset();
                let _ = v.update_tile_budget_and_degrade(0, n - 1, sy, vh, pw, sf, false, window);
                let r0 = crate::pdf::view::tiles::geom_evals::rect();
                let t0 = crate::pdf::view::tiles::geom_evals::tile_win();
                let s0 = v.tile_budget_state.clone();
                // ② 同参静态复用（allow=true，key 命中）→ 计数归零 + 输出恒等。
                crate::pdf::view::tiles::geom_evals::reset();
                let _ = v.update_tile_budget_and_degrade(0, n - 1, sy, vh, pw, sf, true, window);
                let r1 = crate::pdf::view::tiles::geom_evals::rect();
                let t1 = crate::pdf::view::tiles::geom_evals::tile_win();
                let s1 = v.tile_budget_state.clone();
                assert_eq!(
                    (r1, t1),
                    (0, 0),
                    "静态复用帧预算几何计数必须归零（2a 判别：full rect={r0} tilewin={t0} vs reuse rect={r1} tilewin={t1}）"
                );
                let (a, b) = (s0.as_ref(), s1.as_ref());
                assert_eq!(a.map(|s| &s.budget), b.map(|s| &s.budget), "预算输出恒等");
                assert_eq!(a.map(|s| &s.center), b.map(|s| &s.center), "中心输出恒等");
                assert_eq!(a.map(|s| &s.pinned), b.map(|s| &s.pinned), "钉住集输出恒等");
                assert_eq!(a.map(|s| &s.mid_rows), b.map(|s| &s.mid_rows), "mid_rows 输出恒等");
                // ③ 非静态（key 变：scroll_y 扰动）→ 照常重推（计数非 0，不误跳）。
                crate::pdf::view::tiles::geom_evals::reset();
                let _ = v.update_tile_budget_and_degrade(0, n - 1, sy - 1.0, vh, pw, sf, true, window);
                let r2 = crate::pdf::view::tiles::geom_evals::rect();
                let t2 = crate::pdf::view::tiles::geom_evals::tile_win();
                assert!(
                    r2 > 0,
                    "非静态帧（滚动）必须重推几何（key 变化 → 不误跳）：rect={r2}"
                );
                eprintln!(
                    "[GEOM-PROBE2a] pages={n} full: rect={r0} tilewin={t0} | static-reuse: rect={r1} tilewin={t1} | moved: rect={r2} tilewin={t2}"
                );
            });
        });
    }
}
