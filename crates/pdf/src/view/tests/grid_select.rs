use super::*;

// ---- 网格多选（wave5）：选中集 / checkbox / Ctrl+Shift / 工具栏 ----

/// wave5：勾选卡右上角 checkbox → 该页进入选中集 + 选中视觉（角标）出现；**不退出网格**
/// （checkbox 子元素 `stop_propagation` 独占，卡的本底单击「退出网格」不应触发）。
/// 期望由交互路径推导：checkbox 是卡内子元素，命中栈先于卡触发且拦截冒泡（K15）。
#[gpui::test]
async fn grid_checkbox_toggles_selection_with_visual(cx: &mut TestAppContext) {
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
    // 进入网格应清空选中集（一次会话语义）
    assert_eq!(
        cx.update(|_w, cx| holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selected_count()),
        0,
        "进入网格应清空选中集"
    );
    assert!(
        cx.debug_bounds("pdf-grid-badge-0").is_none(),
        "未选中时不应有选中角标"
    );
    // 勾选第 1 张卡（页 0）checkbox
    let c0 = cx
        .debug_bounds("pdf-grid-check-0")
        .expect("带内首卡 checkbox 应在场")
        .center();
    cx.simulate_click(c0, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, count, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(0), v.grid_selected_count(), v.grid_mode())
    });
    assert!(selected, "勾选该卡后页 0 应进入选中集");
    assert_eq!(count, 1, "选中计数应为 1");
    assert!(mode, "勾选 checkbox 不应退出网格");
    assert!(
        cx.debug_bounds("pdf-grid-badge-0").is_some(),
        "选中后应出现选中角标（选中视觉）"
    );
    // 再勾选一次 → 取消选中
    let c0 = cx.debug_bounds("pdf-grid-check-0").unwrap().center();
    cx.simulate_click(c0, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, count) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(0), v.grid_selected_count())
    });
    assert!(!selected, "再次勾选应取消选中");
    assert_eq!(count, 0, "取消后计数为 0");
}

/// wave5：Ctrl+单击卡 → 切换选中态（select→unselect）且**不退出网格**（Ctrl 分支不调
/// `set_grid_mode(false)`，行为表明文）。期望 = Ctrl 修饰键到达卡的 `on_mouse_down`。
#[gpui::test]
async fn grid_ctrl_click_toggles_selection_without_exit(cx: &mut TestAppContext) {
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
    let ctrl = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    // 第 1 张卡（页 0）Ctrl+单击 → 选中且不退出网格
    let c0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(c0, ctrl);
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(0), v.grid_mode())
    });
    assert!(selected, "Ctrl+单击应选中页 0");
    assert!(mode, "Ctrl+单击不应退出网格");
    // 同一位置再次 Ctrl+单击 → 取消选中且仍不退出网格
    cx.simulate_click(c0, ctrl);
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (selected, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(0), v.grid_mode())
    });
    assert!(!selected, "再次 Ctrl+单击应取消选中");
    assert!(mode, "取消选中后仍应在网格模式");
}

/// wave5：Shift+单击 → 从「锚点页」（上次 Ctrl 单选）到当前页**闭区间**选中（3 页断言
/// 具体集合），其它已选保持、锚点更新为该页，且不退出网格。锚点由 Ctrl+单击先建立。
#[gpui::test]
async fn grid_shift_click_selects_closed_range(cx: &mut TestAppContext) {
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
    // 锚点源：Ctrl+单击页 0（单选 → 锚点=0）
    let anchor_click = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        anchor_click,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert_eq!(
        cx.update(|_w, cx| holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selection_anchor()),
        Some(0),
        "Ctrl+单击后锚点应为页 0"
    );
    // Shift+单击页 2 → 闭区间 [0,2] 全部选中（含锚点与当前页）
    let range_click = cx.debug_bounds("pdf-grid-item-2").unwrap().center();
    cx.simulate_click(
        range_click,
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (actual, anchor, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_selected.clone(),
            v.grid_selection_anchor(),
            v.grid_mode(),
        )
    });
    let expected: HashSet<usize> = [0usize, 1, 2].into_iter().collect();
    assert_eq!(actual, expected, "Shift 范围应闭区间选中 {{0,1,2}}");
    assert_eq!(anchor, Some(2), "Shift+单击后锚点应更新为当前页 2");
    assert!(mode, "Shift+单击不应退出网格");
}

/// wave5：工具栏「全选」→ 选中计数 == 总页数；「清空选择」→ 计数 0（真实点击驱动，
/// 非直接调方法——验证按钮接线）。点击发生在可用态（-on 标记在场）。
#[gpui::test]
async fn grid_toolbar_select_all_and_clear(cx: &mut TestAppContext) {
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
    // 点「全选」→ 全部选中
    let sa = cx
        .debug_bounds("pdf-grid-tool-select-all-on")
        .expect("全选按钮应在场")
        .center();
    cx.simulate_click(sa, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let count = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selected_count()
    });
    assert_eq!(count, n, "全选应选中全部页 N={n}");
    // 点「清空选择」→ 计数 0
    let clr = cx
        .debug_bounds("pdf-grid-tool-clear-on")
        .expect("清空选择按钮应在场")
        .center();
    cx.simulate_click(clr, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let count = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selected_count()
    });
    assert_eq!(count, 0, "清空选择后应为 0");
}

/// wave5：工具栏「退出网格」→ `grid_mode=false` 且选中集/锚点清空（一次会话语义）。
#[gpui::test]
async fn grid_toolbar_exit_clears_selection(cx: &mut TestAppContext) {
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
    // 先选中页 1（Ctrl）
    let sel1 = cx.debug_bounds("pdf-grid-item-1").unwrap().center();
    cx.simulate_click(
        sel1,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (sel, count, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected(1), v.grid_selected_count(), v.grid_mode())
    });
    assert!(sel && count == 1 && mode, "前置：应处于选中 1 页的网格态");
    // 工具栏「退出网格」→ 退出且清选
    let exit = cx
        .debug_bounds("pdf-grid-tool-exit-on")
        .expect("退出网格按钮应在场")
        .center();
    cx.simulate_click(exit, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (mode, count, anchor) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_mode(),
            v.grid_selected_count(),
            v.grid_selection_anchor(),
        )
    });
    assert!(!mode, "工具栏退出网格应生效");
    assert_eq!(count, 0, "退出网格应清空选中集");
    assert_eq!(anchor, None, "退出网格应清空 Shift 锚点");
}

/// wave5：**双击**卡退出（跳页语义迁到双击后）+ 退出后选中集清空；再进入网格选中集仍空。
/// 与 `grid_double_click_card_exits_and_jumps_to_page` 互补：后者断「双击退出 + 跳页」，
/// 本条断「退出路径同样清选」（双击卡与 toggle 都经 `set_grid_mode(false)`）。
#[gpui::test]
async fn grid_click_card_exit_clears_selection(cx: &mut TestAppContext) {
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
    // 先选中页 0（Ctrl，带内可点）；随后**双击**卡 1 退出
    let sel0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        sel0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 双击卡 1 中心（checkbox 在右上角不干扰）→ 退出网格
    let plain1 = cx.debug_bounds("pdf-grid-item-1").unwrap().center();
    simulate_grid_double_click(cx, plain1);
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (mode, count) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_mode(), v.grid_selected_count())
    });
    assert!(!mode, "双击卡应退出网格");
    assert_eq!(count, 0, "双击卡退出路径同样清空选中集");
    // 再进入网格：仍为空（一次会话语义）
    enter_grid(&holder, cx);
    let count = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selected_count()
    });
    assert_eq!(count, 0, "再进入网格应从头开始（选中集空）");
}

/// wave5：工具栏页操作按钮 UI 呈现——无选中时 删除/拆分/提取/合并 **禁用**（`-off`
/// 标记在场、`-on` 不在），有选中时含计数变为**可用**（`-on` 在场）。只断 UI 呈现，
/// 不断 handler 行为（wave8 才接线）；计数 badge 文案由 `grid_selected_count` 派生。
#[gpui::test]
async fn grid_toolbar_action_buttons_state(cx: &mut TestAppContext) {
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
    assert!(
        cx.debug_bounds("pdf-grid-toolbar").is_some(),
        "网格顶栏应在场"
    );
    // 无选中：全部禁用（off 在场、on 不在）
    for (off, on) in [
        ("pdf-grid-tool-delete-off", "pdf-grid-tool-delete-on"),
        ("pdf-grid-tool-split-off", "pdf-grid-tool-split-on"),
        ("pdf-grid-tool-extract-off", "pdf-grid-tool-extract-on"),
        ("pdf-grid-tool-merge-off", "pdf-grid-tool-merge-on"),
    ] {
        assert!(cx.debug_bounds(off).is_some(), "{off} 应在场（无选中禁用）");
        assert!(cx.debug_bounds(on).is_none(), "{on} 不应对场（无选中禁用）");
    }
    // Ctrl+单击页 0 → 有选中
    let sel0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        sel0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 有选中：全部可用（on 在场、off 不在）；计数 badge 由计数派生
    for (off, on) in [
        ("pdf-grid-tool-delete-off", "pdf-grid-tool-delete-on"),
        ("pdf-grid-tool-split-off", "pdf-grid-tool-split-on"),
        ("pdf-grid-tool-extract-off", "pdf-grid-tool-extract-on"),
        ("pdf-grid-tool-merge-off", "pdf-grid-tool-merge-on"),
    ] {
        assert!(
            cx.debug_bounds(off).is_none(),
            "{off} 不应在场（有选中可用）"
        );
        assert!(cx.debug_bounds(on).is_some(), "{on} 应在场（有选中可用）");
    }
}

/// wave8：四操作按钮的 **handler 存在性静态核验**——有选中时逐个 `simulate_click`，
/// 断言 listener 已挂载、点击不 panic、模型不变（headless 无法真机弹对话框/文件框，
/// 测试构建下手 handler 是 no-op 桩；真实行为由 `grid_apply_*` seam 测试覆盖——把
/// 「接线存在」与「动作正确」分层验证，wave5 的 `grid_toolbar_action_buttons_state`
/// 只断 UI 呈现、本测试补「点击确实命中 handler」）。
#[gpui::test]
async fn grid_toolbar_action_buttons_handler_wired(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 0);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    assert!(n >= 2, "夹具页数需 ≥2，实际 {n}");
    // 勾选两页 → 四按钮全部可用（on）。
    let sel0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        sel0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    let sel1 = cx.debug_bounds("pdf-grid-item-1").unwrap().center();
    cx.simulate_click(
        sel1,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 逐个点击可用操作按钮：handler 命中（挂载 + 不 panic）；测试桩不改模型。
    for selector in [
        "pdf-grid-tool-delete-on",
        "pdf-grid-tool-split-on",
        "pdf-grid-tool-extract-on",
        "pdf-grid-tool-merge-on",
    ] {
        let c = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(c, gpui::Modifiers::default());
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let (count, mode) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.dims.len(), v.grid_mode())
        });
        assert_eq!(count, n, "点击 {selector}（测试桩）不应改变页数");
        assert!(mode, "点击 {selector}（测试桩）不应退出网格");
    }
}

// ---- wave6：网格拖拽重组——纯函数手算用例（K177：期望值先演算后落）----

/// `compute_insert_index` 手算用例：6 页 A4、vw=1500 → cols=5、cell_w=280（新语义跟随
/// 请求卡宽，不再按填满反算 284）、cell_h=280×792/612≈362.353、gap=12（纵向行距）、
/// padding=16、col_gap=17（C=1468、needed=(1468−5·280)/4=17 ≤ 36 不封顶 → 填满、left_pad=0）→
/// pitch=280+17=297、cell_rect x = 16 + c·297（卡 0=[16,296]、卡 1=313、卡 4=1204）、
/// row_top=[16, 16+362.353+12≈390.353]、total≈16+362.353+12+362.353+16≈768.706。
/// 期望插入位全部手写算式推导。
#[gpui::test]
fn compute_insert_index_hand_cases(_cx: &mut TestAppContext) {
    let dims: Vec<(f32, f32)> = vec![(612.0, 792.0); 6];
    let layout = grid_layout(&dims, 280.0, 12.0, 16.0, 1500.0);
    assert_eq!(layout.cols, 5, "6 页 1500 宽应 5 列");
    let (x0, y0, w0, h0) = layout.cell_rect(0).unwrap();
    let (x1, _, _, _) = layout.cell_rect(1).unwrap();
    let (x4, _, _, _) = layout.cell_rect(4).unwrap();
    let (_, y5, _, _) = layout.cell_rect(5).unwrap();
    // 卡 0 左上角（x 取左缘+4、y 取卡 0 内）：插到最前 → 线性位 0
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x0 + 4.0, y0 + 4.0),
        Some(0),
        "卡 0 左上角 → 线性位 0（最前）"
    );
    // 卡 1 右半：x = 313 + 0.8·280 = 537 → round((537−16)/297) = round(521/297) ≈ round(1.7542)
    //   = 2 → 线性位 2（卡间）
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x1 + w0 * 0.8, y0 + 2.0),
        Some(2),
        "卡 1 右半 → 线性位 2（卡 1 之后 / 卡 2 之前）"
    );
    // 卡 4（行 0 末卡）右半：x = 1204 + 224 = 1428 → round((1428−16)/297) = round(1412/297) ≈
    //   round(4.7542) = 5 → min(row_len=5) → 线性位 5
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x4 + w0 * 0.8, y0 + 2.0),
        Some(5),
        "行 0 末卡右半 → 线性位 5（行 1 首）"
    );
    // 行 1（卡 5）左半：行 r=1、col_slot=round((x−16)/297)=0 → base=row_page_start[1]=5 → 5
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x0 + 4.0, y5 + 4.0),
        Some(5),
        "卡 5 左半 → 线性位 5（行 1 首前）"
    );
    // 行间垂直 gap（y = 行 0 底与行 1 顶之中点）：r=0、y ≥ row_top[1]−gap →
    //   直接 = row_page_start[1] = 5（本行末 = 下一行首）
    let gap_y = (y0 + h0 + layout.row_top[1]) / 2.0;
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x0 + 4.0, gap_y),
        Some(5),
        "行间 gap → 线性位 5（行 1 首）"
    );
    // 顶 padding → 0；底 padding（y ≥ total − padding = 末行底）→ n=6
    assert_eq!(
        compute_insert_index(&layout, 1500.0, 500.0, 5.0),
        Some(0),
        "顶部 padding → 线性位 0"
    );
    assert_eq!(
        compute_insert_index(&layout, 1500.0, 500.0, layout.total_height - 5.0),
        Some(6),
        "底部 padding → 线性位 n=6（末尾）"
    );
    // 网格外：x 超出 vw / y 超出 total_height → None（松手即放弃）
    assert_eq!(
        compute_insert_index(&layout, 1500.0, 1505.0, y0 + 4.0),
        None,
        "x 超出内容宽 → None"
    );
    assert_eq!(
        compute_insert_index(&layout, 1500.0, x0 + 4.0, layout.total_height + 5.0),
        None,
        "y 超出总高 → None"
    );
}

/// `apply_reorder` 手算用例：语义 = 移除被拖组（升序原下标）整体插到「原序线性位
/// insert 所指槽」；插入位（rest 内下标）`pos = insert − count(dragging < insert)`。
#[gpui::test]
fn apply_reorder_hand_cases(_cx: &mut TestAppContext) {
    // 单卡前移：D=[0]、insert=3 → rest=[1,2,3,4,5]、pos=3−1=2 → [1,2,0,3,4,5]
    assert_eq!(apply_reorder(6, &[0], 3), vec![1, 2, 0, 3, 4, 5]);
    // 单卡后移到末尾：D=[1]、insert=6 → rest=[0,2,3,4,5]、pos=6−1=5 → [0,2,3,4,5,1]
    assert_eq!(apply_reorder(6, &[1], 6), vec![0, 2, 3, 4, 5, 1]);
    // 连续块后移：D=[1,2]、insert=5 → rest=[0,3,4,5]、pos=5−2=3 → [0,3,4,1,2,5]
    //   （块「1,2」移到原序位 5 所指槽 = 页 5 之前）
    assert_eq!(apply_reorder(6, &[1, 2], 5), vec![0, 3, 4, 1, 2, 5]);
    // 拖回原位（insert ∈ 块自身跨度）→ 序不变：D=[1,2]、insert=2 → rest=[0,3,4,5]、
    //   pos=2−2=0 → [1,2,0,3,4,5] = 原序（块又插回自身原位置，连续块 = 不变）
    assert_eq!(apply_reorder(6, &[1, 2], 2), vec![0, 1, 2, 3, 4, 5]);
    // 非连续组：D=[1,3]、insert=0（最前）→ rest=[0,2,4,5]、pos=0 → [1,3,0,2,4,5]
    assert_eq!(apply_reorder(6, &[1, 3], 0), vec![1, 3, 0, 2, 4, 5]);
    // 越界 insert 夹到 n：D=[0]、insert=99 → 等价 insert=6 → [1,2,3,4,5,0]
    assert_eq!(apply_reorder(6, &[0], 99), vec![1, 2, 3, 4, 5, 0]);
    // 空组 → 恒等；全选 → 恒等（整体平移）
    assert_eq!(apply_reorder(4, &[], 2), vec![0, 1, 2, 3]);
    assert_eq!(
        apply_reorder(4, &[0, 1, 2, 3], 2),
        vec![0, 1, 2, 3],
        "全选拖拽 = 整体平移 = 序不变"
    );
}

/// wave6：拖已选卡（Ctrl 预选）→ 位移超阈值进入拖拽 → drop 到行 1 卡 5 前 →
/// 调 `reorder_pages`（模型尺寸序列 = `apply_reorder` 预期、页数不变）；整链**不退出**
/// 网格（拖拽与点卡跳页互斥）；重排成功后 ghost/指示线撤下、选中清空。
#[gpui::test]
async fn grid_drag_drop_reorders_page_order(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host(&holder, cx);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    assert!(n > 8, "夹具页数需 >8，实际 {n}");
    // Ctrl+单击卡 0 预选（wave5 路径，此刻仍是网格内）
    let p0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        p0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert_eq!(
        cx.update(|_w, cx| holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_selected_count()),
        1,
        "前置：应选择页 0"
    );
    // 拖拽：按下卡 0 → 位移 6px（>2px 阈值）建立拖拽 → 移动指针到卡 5 中心
    // （行 1 左半 → 线性位 5）→ 松手提交。
    let target = cx.debug_bounds("pdf-grid-item-5").unwrap().center();
    cx.simulate_mouse_down(p0, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        gpui::point(p0.x + px(0.), p0.y + px(6.)),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 拖拽建立：ghost 在场；模型已进入拖拽态（且未触发跳页/仍网格）。插入指示线须
    // 待首个 on_drag_move（指针进网格算出 insert）后才在场——此处移动尚为阈值越界，
    // insert 仍 None，故不 assert 指示线（见下方目标移动后断言）。
    assert!(
        cx.debug_bounds("pdf-grid-ghost").is_some(),
        "拖拽中 ghost 应在场"
    );
    let dragging = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_drag
            .as_ref()
            .map(|d| d.dragging.clone())
    });
    assert_eq!(dragging, Some(vec![0]), "拖已选卡 0 被拖组应为 [0]");
    assert!(
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "拖拽中不应退出网格（拖拽/点卡互斥）"
    );
    // 移动到目标（卡 5 中心）→ 插入位 5；插入指示线随之在场；再松手提交
    cx.simulate_mouse_move(target, Some(MouseButton::Left), gpui::Modifiers::default());
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-grid-reorder-line").is_some(),
        "指针进入网格（insert 已算）后插入指示线应在场"
    );
    let insert = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_drag
            .as_ref()
            .and_then(|d| d.insert)
    });
    assert_eq!(insert, Some(5), "指针在行 1 卡 5 左半 → 插入线性位 5");
    cx.simulate_mouse_up(target, MouseButton::Left, gpui::Modifiers::default());
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 期望：原尺寸序列做 apply_reorder(n, [0], 5) → 页 0 移到页 5 前。
    let orig_dims = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.clone());
    let expect: Vec<(f32, f32)> = {
        let order = apply_reorder(n, &[0], 5);
        assert_eq!(order.len(), n, "重排应返回全排列");
        order.iter().map(|&i| orig_dims[i]).collect()
    };
    wait_grid_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims == expect
    });
    // 重排后：页数不变、仍网格（拖拽不跳页）、选中已清（reload 语义）、拖拽态已清。
    let (count, mode, drag_state) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.grid_mode(), v.grid_drag.is_some())
    });
    assert_eq!(count, n, "重排后页数不变");
    assert!(mode, "拖拽重排后应保持网格模式（不跳页）");
    assert!(!drag_state, "drop 后拖拽态应清");
    let sel = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_selected_count()
    });
    assert_eq!(sel, 0, "重排成功经 reload 清选中（wave5 契约）");
}

/// wave6：拖**未选**卡 → 先清空既有选择改为单卡选中（整组拖 = 单卡）；drop 提交
/// 该单卡的重排。顺带断言拖拽中不触发勾选（原选中集被替换为单卡，非叠加）。
#[gpui::test]
async fn grid_drag_unselected_card_replaces_selection_then_drags(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host(&holder, cx);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 先选中页 0（Ctrl），再拖**未选**的页 3 → 应替换为 {3}
    let s0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        s0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let p3 = cx.debug_bounds("pdf-grid-item-3").unwrap().center();
    cx.simulate_mouse_down(p3, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        gpui::point(p3.x + px(0.), p3.y + px(6.)),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (dragging, sel) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_drag.as_ref().map(|d| d.dragging.clone()),
            v.grid_selected.clone(),
        )
    });
    assert_eq!(dragging, Some(vec![3]), "拖未选卡被拖组应为 [3]");
    let expect_sel: HashSet<usize> = HashSet::from([3usize]);
    assert_eq!(sel, expect_sel, "未选卡开拖 → 选中集替换为单卡 [3]");
    // 拉到卡 5 前提交 → 期望 = apply_reorder(n, [3], 5)。
    let target = cx.debug_bounds("pdf-grid-item-5").unwrap().center();
    cx.simulate_mouse_move(target, Some(MouseButton::Left), gpui::Modifiers::default());
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(target, MouseButton::Left, gpui::Modifiers::default());
    let orig_dims = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.clone());
    let expect: Vec<(f32, f32)> = {
        let order = apply_reorder(n, &[3], 5);
        order.iter().map(|&i| orig_dims[i]).collect()
    };
    wait_grid_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims == expect
    });
    let mode = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode());
    assert!(mode, "拖未选卡重排后仍应网格模式");
}

/// wave6：drop 在网格外（指针移出内容容器，如工具条区域）→ 不提交（模型维度不变）、
/// 选中保持原样、拖拽态清。
#[gpui::test]
async fn grid_drag_drop_outside_abandons_keeping_selection(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host(&holder, cx);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 预选 {0}
    let s0 = cx.debug_bounds("pdf-grid-item-0").unwrap().center();
    cx.simulate_click(
        s0,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 拖起卡 0，移到网格内容之外（工具条区内，内容坐标 y<0 → insert None），松手。
    cx.simulate_mouse_down(s0, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        gpui::point(s0.x + px(0.), s0.y + px(6.)),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let outside = gpui::point(px(400.), px(10.)); // 工具条区：在网格根内、内容容器外
    cx.simulate_mouse_move(outside, Some(MouseButton::Left), gpui::Modifiers::default());
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let insert = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_drag
            .as_ref()
            .and_then(|d| d.insert)
    });
    assert_eq!(insert, None, "指针移出内容容器 → 插入位 None");
    cx.simulate_mouse_up(outside, MouseButton::Left, gpui::Modifiers::default());
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (count, sel, mode, drag_some) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.grid_selected_count(),
            v.grid_mode(),
            v.grid_drag.is_some(),
        )
    });
    assert_eq!(count, n, "drop 网格外不应改变模型（页数不变）");
    assert_eq!(sel, 1, "drop 网格外应保持选中（不提交不清选）");
    assert!(mode, "drop 网格外应在网格模式（不跳页）");
    assert!(!drag_some, "drop 后拖拽态应清");
}

/// wave8：删除 seam `grid_apply_delete` —— 整批删 {1,3}：页数 n-2、幸存尺寸序列 =
/// 原剔除 {1,3}、残留渲染哈希（首/次/末）对齐原页、成功重载后仍网格模式且选中清空。
#[gpui::test]
async fn grid_apply_delete_removes_pages_and_keeps_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, orig_dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims.clone())
    });
    assert!(n >= 4, "夹具页数需 ≥4，实际 {n}");
    // 算式（K177）：删除 {1,3}（k=2）→ 剩 n-2 页；幸存原序 = 0,2,4..n-1。
    // 原图 oracle：幸存页 0 / 2 / 末页 n-1 在**原 worker/doc** 上探渲染哈希。
    let orig0 = live_page_probe(&holder, &mut cx, 0);
    let orig2 = live_page_probe(&holder, &mut cx, 2);
    let orig_last = live_page_probe(&holder, &mut cx, n - 1);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_apply_delete(vec![1, 3], cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n - 2
    });
    let expect_dims: Vec<(f32, f32)> = orig_dims
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 1 && *i != 3)
        .map(|(_, d)| *d)
        .collect();
    let (count, mode, dims_after, sel) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.grid_mode(),
            v.dims.clone(),
            v.grid_selected_count(),
        )
    });
    assert_eq!(count, n - 2, "删除后页数 = n-2");
    assert_eq!(dims_after, expect_dims, "幸存尺寸序列 = 原剔除 {{1,3}}");
    assert!(mode, "删除重载后应保持网格模式（grid_hold_on_reload 姿势）");
    assert_eq!(sel, 0, "删除成功经重载清选中");
    // 残留渲染哈希：新文档 0/1/末页 = 原页 0/2/n-1（删页重排后内容不搬动）。
    let new0 = live_page_probe(&holder, &mut cx, 0);
    let new1 = live_page_probe(&holder, &mut cx, 1);
    let new_last = live_page_probe(&holder, &mut cx, n - 3);
    assert_eq!(new0, orig0, "残留首页渲染 = 原页 0");
    assert_eq!(new1, orig2, "残留次要页渲染 = 原页 2");
    assert_eq!(new_last, orig_last, "残留末页渲染 = 原末页 n-1");
}

/// wave8：拆分 seam `grid_apply_split` —— 拆 [1,3]：新文件 3 页（尺寸/渲染对齐源区间
/// 原序）、当前 n-3 页（幸存序）、保持网格模式；`undo_last` 可撤销回 n 页（新文件仍在）。
#[gpui::test]
async fn grid_apply_split_writes_range_trims_and_undo(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, orig_dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims.clone())
    });
    assert!(n >= 4, "夹具页数需 ≥4，实际 {n}");
    // 原图 oracle：区间页 1..3 + 幸存首页 0。
    let orig0 = live_page_probe(&holder, &mut cx, 0);
    let orig1 = live_page_probe(&holder, &mut cx, 1);
    let orig2 = live_page_probe(&holder, &mut cx, 2);
    let orig3 = live_page_probe(&holder, &mut cx, 3);
    let out = grid_tool_output("split-range");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_apply_split((1, 3), out.clone(), cx);
        });
    });
    // 算式（K177）：区间 [1,3] 长 = 3-1+1 = 3 → 新文件 3 页、当前剩余 n-3 页。
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n - 3
    });
    assert!(
        out.exists(),
        "拆分应先写新文件再移除区间: {}",
        out.display()
    );
    // ① 新文件：页数 3、尺寸 = 原 dims[1..=3]、渲染逐页 = 原页 1..3。
    let new_bytes = std::fs::read(&out).expect("新文件应可读");
    let (w_new, d_new, dims_new) = PdfWorker::open_and_dims(new_bytes).expect("新文件应可打开");
    assert_eq!(
        dims_new,
        orig_dims[1..4].to_vec(),
        "新文件尺寸 = 源区间原序"
    );
    assert_eq!(
        (0..3)
            .map(|i| page_probe(&w_new, d_new, i))
            .collect::<Vec<_>>(),
        vec![orig1, orig2, orig3],
        "新文件逐页渲染 = 源区间页"
    );
    w_new.close(d_new);
    // ② 当前文档：n-3 页、幸存尺寸 = 原剔除 {1,2,3}、首页渲染仍 = 原页 0、保持网格。
    let expect_dims: Vec<(f32, f32)> = orig_dims
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 1 && *i != 2 && *i != 3)
        .map(|(_, d)| *d)
        .collect();
    let (count, mode, dims_after, sel) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.grid_mode(),
            v.dims.clone(),
            v.grid_selected_count(),
        )
    });
    assert_eq!(count, n - 3, "拆分后当前页数 = n-3");
    assert_eq!(dims_after, expect_dims, "当前幸存尺寸 = 原剔除 {{1,2,3}}");
    assert!(mode, "拆分重载后应保持网格模式");
    assert_eq!(sel, 0, "拆分成功经重载清选中");
    // 当前首页渲染 = 原页 0（在重载后的新 worker/doc 上探）。
    let cur0_probe = live_page_probe(&holder, &mut cx, 0);
    assert_eq!(cur0_probe, orig0, "当前首页渲染 = 原页 0");
    // ③ 可撤销：undo_last 回 n 页（新文件仍在）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.undo_last(cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n
    });
    let restored_dims = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.clone());
    assert_eq!(restored_dims, orig_dims, "撤销后页尺寸序列还原");
    assert!(out.exists(), "撤销后新文件仍存在: {}", out.display());
    let _ = std::fs::remove_file(&out);
}

/// wave8：提取 seam `grid_apply_extract` —— 勾选 {0,2}（升序）：新文件 2 页（尺寸/渲染
/// 对齐源页）、当前页数/尺寸/网格不变、选中同步清空（副本语义）。
#[gpui::test]
async fn grid_apply_extract_writes_checked_pages_current_unchanged(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, orig_dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims.clone())
    });
    assert!(n >= 3, "夹具页数需 ≥3，实际 {n}");
    let orig0 = live_page_probe(&holder, &mut cx, 0);
    let orig2 = live_page_probe(&holder, &mut cx, 2);
    let out = grid_tool_output("extract");
    // 用**非排序**勾选快照 {2,0} 直接调 seam（HashSet 快照插入序本就不保证；按钮 handler
    // 经 `grid_extract_clicked` 归序，这里以非排序入参断言 seam `grid_apply_extract` **自身**
    // 归序后导出产物页序 = 勾选页升序 [0,2]）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_selected.extend([2usize, 0]);
            v.grid_apply_extract(vec![2, 0], out.clone(), cx);
        });
    });
    // 副本语义：导出**异步成功**后选中集才消费清空（失败不清选可重试）→ 先等文件落盘
    // 成功，再断言选中清空。
    let out_clone = out.clone();
    wait_seam_until(&holder, &mut cx, move |_v| out_clone.exists());
    let (sel, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_selected_count(), v.grid_mode())
    });
    assert_eq!(sel, 0, "提取异步成功后选中清空（副本语义）");
    assert!(mode, "提取后仍在网格模式（不重载不退出）");
    // 新文件：2 页、尺寸 = [dims[0], dims[2]]（**升序**——非排序入参也须归序）、
    // 渲染 = [orig0, orig2]。
    let new_bytes = std::fs::read(&out).expect("新文件应可读");
    let (w_new, d_new, dims_new) = PdfWorker::open_and_dims(new_bytes).expect("新文件应可打开");
    assert_eq!(
        dims_new,
        vec![orig_dims[0], orig_dims[2]],
        "提取产物尺寸 = 勾选升序"
    );
    assert_eq!(
        (0..2)
            .map(|i| page_probe(&w_new, d_new, i))
            .collect::<Vec<_>>(),
        vec![orig0, orig2],
        "提取产物逐页渲染 = 源勾选页"
    );
    w_new.close(d_new);
    // 当前不变：页数/尺寸原样。
    let (count, dims_after) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims.clone())
    });
    assert_eq!(count, n, "提取后当前页数不变");
    assert_eq!(dims_after, orig_dims, "提取后当前尺寸不变");
    let _ = std::fs::remove_file(&out);
}

/// wave8：提取 seam `grid_apply_extract` **失败不清选** —— 同步预检失败（目标 == 当前
/// 文档路径 P1 防护）→ `last_modify_error` 置位、**选中集保留**（可重试）；成功分支
/// 的「异步成功后清选」见 `grid_apply_extract_writes_checked_pages_current_unchanged`。
#[gpui::test]
async fn grid_apply_extract_failure_keeps_selection(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, cur_path) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.path.clone())
    });
    assert!(n >= 2, "夹具页数需 ≥2，实际 {n}");
    // 勾选 {0,1}，然后提取到**当前文档路径** → `extract_target_precheck` 同步拒 → 不
    // 发起异步、`last_modify_error` 置位、选中保留（可重试）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_selected.extend([0usize, 1]);
            v.grid_apply_extract(vec![0, 1], cur_path, cx);
        });
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (sel, err) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.grid_selected_count(),
            v.last_modify_error().map(String::from),
        )
    });
    assert!(
        err.as_deref()
            .is_some_and(|m| m.contains("不能覆盖当前打开的文档")),
        "应报 P1 防护文案：{err:?}"
    );
    assert_eq!(sel, 2, "提取失败不清选（保持可重试）");
    assert_eq!(
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len()),
        n,
        "预检失败不改变模型页数"
    );
}

/// wave8：合并 seam `grid_apply_merge` —— 当前 pdf测试.pdf (n) + 源 pdf测试2.pdf (m)：
/// 总页 n+m、前 n 页尺寸 = 原、尾部 m 页尺寸 = 源、尾部头 2 页渲染 = 源 0/1、
/// 保持网格模式且选中清空。
#[gpui::test]
async fn grid_apply_merge_appends_source_and_keeps_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, orig_dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims.clone())
    });
    assert!(n >= 1, "夹具页数需 ≥1，实际 {n}");
    // 源度量：临时 worker 开 pdf测试2.pdf 拿 m 与源头 2 页渲染基准。
    let src_p = test_util::test_pdf_paths()[1].clone();
    let (w_src, d_src, src_dims) =
        PdfWorker::open_and_dims(std::fs::read(&src_p).expect("读取合并源应成功"))
            .expect("合并源应可打开");
    let m = src_dims.len();
    assert!(m >= 2, "合并源页数需 ≥2（尾部 2 页断言），实际 {m}");
    let src0 = page_probe(&w_src, d_src, 0);
    let src1 = page_probe(&w_src, d_src, 1);
    w_src.close(d_src);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_apply_merge(src_p, cx);
        });
    });
    // 算式（K177）：合并后总页数 = n（当前）+ m（源全页）。
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n + m
    });
    let (count, mode, sel, dims_all) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.grid_mode(),
            v.grid_selected_count(),
            v.dims.clone(),
        )
    });
    assert_eq!(count, n + m, "合并后总页数 = n+m");
    assert!(mode, "合并重载后应保持网格模式");
    assert_eq!(sel, 0, "合并成功经重载清选中");
    assert_eq!(dims_all[..n].to_vec(), orig_dims, "合并后前 n 页尺寸 = 原");
    assert_eq!(dims_all[n..].to_vec(), src_dims, "合并后尾部 m 页 = 源各页");
    // 尾部 2 页渲染 = 源 0/1（在重载后的新 worker/doc 上探）。
    let tail0 = live_page_probe(&holder, &mut cx, n);
    let tail1 = live_page_probe(&holder, &mut cx, n + 1);
    assert_eq!(tail0, src0, "合并后尾部第 1 页渲染 = 源首页");
    assert_eq!(tail1, src1, "合并后尾部第 2 页渲染 = 源第 2 页");
}

/// 切3：阅读态旋转 + 撤销接线 —— 对当前页 `rotate_pages([p], +1)`：dims[p] 宽高互换、
/// 页数不变、`pending_page_ops==1`；`undo_last` 恢复操作前镜像 → dims[p] 还原且
/// `pending_page_ops==0`。判别式（K201/K177）：dims 互换断言源自真实几何（旋转后显示
/// 宽高 = 原高/原宽）；旋转/撤销链任一环断开（worker 未收到消息、`open_from_bytes` 未
/// 重载、撤销恢复错误）→ 互换/还原断言红。
#[gpui::test]
async fn rotate_page_then_undo_restores(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);
    let (n, p, orig_dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let pg = v
            .current_page()
            .map(|(a, _)| a.saturating_sub(1))
            .unwrap_or(0);
        (v.dims.len(), pg, v.dims.clone())
    });
    assert!(n >= 1, "夹具页数需 ≥1，实际 {n}");
    let (w0, h0) = orig_dims[p];
    assert!(
        w0 != h0,
        "当前页应为非正方形（dims 互换才可判别），({w0}×{h0})"
    );
    // 旋转当前页顺旋 90°（quarter=+1）→ dims[p] 宽高互换、页数不变。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![p], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[p] == (h0, w0)
    });
    let (ops, rotated) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.pending_page_ops, v.dims[p])
    });
    assert_eq!(ops, 1, "旋转应记 1 次待保存页操作");
    assert_eq!(rotated, (h0, w0), "旋转后 dims[p] 应宽高互换");
    // 撤销：恢复操作前镜像 → dims[p] 还原、待存页操作计数回退。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.undo_last(cx);
        });
    });
    wait_seam_until(&holder, &mut cx, |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[p] == orig_dims[p]
    });
    let (ops, restored) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.pending_page_ops, v.dims[p])
    });
    assert_eq!(ops, 0, "撤销后待保存页操作应回退为 0");
    assert_eq!(restored, orig_dims[p], "撤销后 dims[p] 应还原");
}

/// 切3：网格旋转 seam `grid_apply_rotate` —— 勾选 {0,1} 后左转（quarter=−1）：两页 dims
/// 宽高互换、页数不变、成功重载后仍网格模式（`grid_hold_on_reload` 姿势）且选中清空；
/// `undo_last` 一并还原两页 dims（整批可撤）。判别式：互换/还原/保持网格三断言任一
/// 失配即红（如 seam 未置 hold 位 → 重载退出网格）。
#[gpui::test]
async fn grid_rotate_left_then_undo(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, d0, d1, mode) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims[0], v.dims[1], v.grid_mode())
    });
    assert!(n >= 2, "夹具页数需 ≥2，实际 {n}");
    assert!(mode, "前置：应处于网格模式");
    assert!(
        d0.0 != d0.1 && d1.0 != d1.1,
        "页 0/1 应为非正方形（互换才可判别）"
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_selected.extend([0usize, 1]);
            v.grid_apply_rotate(vec![0, 1], -1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[0] == (d0.1, d0.0) && v.dims[1] == (d1.1, d1.0)
    });
    let (count, mode, sel) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.grid_mode(), v.grid_selected_count())
    });
    assert_eq!(count, n, "旋转后页数不变");
    assert!(mode, "旋转重载后应保持网格模式（grid_hold_on_reload 姿势）");
    assert_eq!(sel, 0, "旋转成功经重载清选中");
    // 撤销：整批还原两页 dims（restore-memory 撤销走重载；hold 位已随旋转重载消费 →
    // 回阅读态是既有撤销语义，此处只锁 dims 还原）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.undo_last(cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[0] == d0 && v.dims[1] == d1
    });
    let restored = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims[0], v.dims[1])
    });
    assert_eq!(restored, (d0, d1), "撤销后两页 dims 应还原");
}

// ---- S1：网格旋转稳定纵横比锚 + contain 居中 + 桥（旋转不闪烁）----

/// S1（访问器）：`grid_layout_dims()` —— 锚未装（空）/ 长度不等（加载中/结构性切换）→
/// 回退 `dims`；锚与 dims 等长（旋转保留）→ 用锚（旋转前原始纵横比）。
#[gpui::test]
async fn grid_layout_dims_falls_back_to_dims_when_anchor_unset(cx: &mut TestAppContext) {
    let v: gpui::Entity<PdfViewer> =
        cx.update(|cx| cx.new(|cx| paged_viewer(cx, vec![(612.0, 792.0), (400.0, 500.0)])));
    cx.update(|cx| {
        let v = v.read(cx);
        assert!(v.page_layout_dims.is_empty(), "新建 viewer 锚应为空");
        assert_eq!(v.grid_layout_dims(), v.dims.as_slice(), "锚空 → 回退 dims");
    });
    // 模拟旋转 reload 后状态：dims 显示互换、锚保留旋转前原始尺寸（等长）。
    cx.update(|cx| {
        v.update(cx, |v, _cx| {
            v.dims = vec![(792.0, 612.0), (400.0, 500.0)];
            v.page_layout_dims = vec![(612.0, 792.0), (400.0, 500.0)];
        });
    });
    cx.update(|cx| {
        let v = v.read(cx);
        assert_eq!(
            v.grid_layout_dims(),
            v.page_layout_dims.as_slice(),
            "锚等长 → 用锚"
        );
        assert_ne!(
            v.grid_layout_dims(),
            v.dims.as_slice(),
            "锚 ≠ 旋转后显示 dims"
        );
    });
}

/// 包1 1a 判别：网格指纹 O(1) 化——`GridFingerprint::of` 现在只收 `(len, 已维护 hash,
/// card_w, vw)`（无 dims 切片 = 结构上不再逐页遍历，K153 性能指纹）；维护的
/// [`PdfViewer::grid_dims_hash`] 值 == 旧逐项 FNV（`dims_fnv_hash` 即旧 `of` 内联循环），
/// 固定 dims 集上恒等 → 指纹语义逐字节不变（命中断言不误放行/误重建）。
#[test]
fn grid_fingerprint_dims_hash_matches_legacy_fnv() {
    let dims = vec![(612.0, 792.0), (400.0, 500.0), (100.0, 200.0)];
    let legacy = crate::view::dims_fnv_hash(&dims);
    let fp = GridFingerprint::of(dims.len(), legacy, GRID_CARD_WIDTH, 1000.0);
    assert_eq!(fp.dims_hash, legacy, "O(1) 输入的维护哈希 == 旧逐项 FNV 结果");
    // 评审 NIT（包1 收口）：**锁死 FNV 输出**——硬编码一次算好的期望常量（0x… 由同
    // 循环对上图 dims 手算），防未来改哈希循环/初始种子被「维护 hash == 同函数」自证漏掉。
    assert_eq!(
        fp.dims_hash,
        0x206f0be2036e713du64,
        "固定 dims 集的 FNV-1a 压实值必须恒等（改循环/种子=红）"
    );
    assert_eq!(fp.dims_len, 3, "页数独立入指纹（快路径）");
    assert_eq!(fp.card_w_bits, GRID_CARD_WIDTH.to_bits(), "卡宽 bit 并入（逐位比较）");
    assert_eq!(fp.vw_bits, 1000.0f32.to_bits());
    // 同输入 → 同指纹（与旧 `of` 输出逐字节一致，K153 语义未变）。
    let again = GridFingerprint::of(dims.len(), crate::view::dims_fnv_hash(&dims), GRID_CARD_WIDTH, 1000.0);
    assert_eq!(fp, again);
}

/// 包1 1b 判别：网格布局缓存命中路径**不再整份 O(rows) 克隆**——两次同输入
/// `grid_layout_cached` 返回**同一 Arc 分配**（`Arc::ptr_eq` = O(1) 引用计数复用）；
/// 且返回几何与独立 `grid_layout` 重建逐字段一致（K153 指纹语义未变）。合成 viewer
/// （无 pdfium，纯占位），网格滚动容器真实布局（K185 真实宿主结构）。
#[gpui::test]
async fn grid_layout_cache_hit_shares_arc_and_geometry_identical(cx: &mut TestAppContext) {
    let (holder, vcx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    vcx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.set_grid_mode(true, cx));
    });
    for _ in 0..5 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    let (l1, l2, fresh) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        // `None` 口径（进入网格/缩放无窗口路径）：vw = grid_scroll bounds 宽。
        let vw = f32::from(v.grid_scroll.bounds().size.width).max(1.0);
        let l1 = v.grid_layout_cached(None);
        let l2 = v.grid_layout_cached(None);
        let fresh = grid_layout(
            v.grid_layout_dims(),
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        (l1, l2, fresh)
    });
    assert!(
        std::sync::Arc::ptr_eq(&l1, &l2),
        "同输入命中应返回同一 Arc（O(1) 复用，零整份克隆）"
    );
    // 几何逐字段一致（byte-identical，K153）。
    assert_eq!(l1.cols, fresh.cols);
    assert_eq!(l1.rows, fresh.rows);
    assert_eq!(l1.cell_w, fresh.cell_w);
    assert_eq!(l1.gap, fresh.gap);
    assert_eq!(l1.col_gap, fresh.col_gap);
    assert_eq!(l1.left_pad, fresh.left_pad);
    assert_eq!(l1.padding, fresh.padding);
    assert_eq!(l1.row_top, fresh.row_top);
    assert_eq!(l1.row_page_start, fresh.row_page_start);
    assert_eq!(l1.cell_h, fresh.cell_h);
    assert_eq!(l1.total_height, fresh.total_height);
}

/// S1 T1：**稳定纵横比锚** —— 网格旋转 reload 前后 `grid_layout`（经 `grid_layout_dims`
/// 稳定锚）的 cols / cell_w / gap / col_gap / left_pad / row_top / total_height / cell_h
/// 逐字段相等（旋转只换缩略图内容、格不跳）；`page_layout_dims` 保留为旋转前原始 dims。
/// 判别式（K201）：改用「旋转后 `dims`」算 `grid_layout` → 被转页 cell_h 互换（旧病根，
/// 撤锚 = 红）。非正方形夹具（K190 参数化）。
#[gpui::test]
async fn grid_rotation_keeps_stable_anchor_layout(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    // 网格视口宽（真实渲染帧已落位 → grid_scroll.bounds 有效，与 expected_grid_band 同源）。
    let (n, d0, vw) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.dims[0],
            f32::from(v.grid_scroll.bounds().size.width),
        )
    });
    assert!(n >= 2, "夹具页数需 >=2，实际 {n}");
    assert!(d0.0 != d0.1, "页 0 应为非正方形（互换才可判别）");
    // 旋转前布局：磁盘新开 `apply_loaded` 已把锚刷新 = dims。
    let l_before = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        assert_eq!(
            v.grid_layout_dims(),
            v.dims.as_slice(),
            "磁盘新开后锚 == dims"
        );
        grid_layout(
            v.grid_layout_dims(),
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        )
    });
    // 旋转页 0 +90°（顺旋）→ dims[0] 宽高互换、页数不变、保持网格模式。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![0], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[0] == (d0.1, d0.0)
    });
    let (l_after, anchor0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            grid_layout(
                v.grid_layout_dims(),
                v.grid_card_width(),
                GRID_GAP,
                GRID_PADDING,
                vw,
            ),
            v.page_layout_dims.get(0).copied(),
        )
    });
    assert_eq!(anchor0, Some(d0), "旋转后稳定锚保留页 0 旋转前 dims");
    assert_eq!(l_before.cols, l_after.cols, "列数不变");
    assert_eq!(l_before.cell_w, l_after.cell_w, "卡宽不变");
    assert_eq!(l_before.gap, l_after.gap, "gap 不变");
    assert_eq!(l_before.col_gap, l_after.col_gap, "列间距不变");
    assert_eq!(l_before.left_pad, l_after.left_pad, "left_pad 不变");
    assert_eq!(
        l_before.row_top, l_after.row_top,
        "行顶逐行不变（旋转不改格高）"
    );
    assert_eq!(l_before.total_height, l_after.total_height, "网格总高不变");
    for (a, b) in l_before.cell_h.iter().zip(l_after.cell_h.iter()) {
        assert!(
            (a - b).abs() < 1e-6,
            "cell_h 逐页不变（锚稳定）: {a} vs {b}"
        );
    }
    // 判别（红）：改用旋转后 dims 算 grid_layout → 被转页 cell_h 互换（旧病根）。
    let ch_before = l_before.cell_h[0];
    let ch_rot = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let lr = grid_layout(&v.dims, v.grid_card_width(), GRID_GAP, GRID_PADDING, vw);
        lr.cell_h[0]
    });
    assert!(
        (ch_before - ch_rot).abs() > 1e-3,
        "判别：旋转后 dims 的 cell_h[0] 应互换（{ch_before} vs {ch_rot}）——锚恒等才正确"
    );
}

/// S1 T2（headless）：网格缩略图 **contain 居中** —— 竖格（窄格）+ 横躺位图（宽图）：
/// `pdf-grid-thumb-{i}` bound 中心 == `pdf-grid-item-{i}`（格盒）中心（两轴居中）、尺寸
/// 满足「宽贴格 && 高 ≤ 格高」（letterbox），且不拉伸（w/h 比例 == 原图纵横比）。
/// K138 锁真实对位量（中心/尺寸，非相对趋势）。
#[gpui::test]
async fn grid_thumb_contain_centered_in_cell(cx: &mut TestAppContext) {
    // 竖格 6 页 A4（612×792 —— 格高 > 格宽）；页 0 注入横躺位图 320×180（竖格内横图 → 宽贴格、高 letterbox）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let img =
                render_image_from_bgra(vec![0x7f; 4 * 320 * 180], 320, 180).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: config::pdf::GRID_BUCKET_PX,
                    image: img,
                    bytes: 320 * 180 * 4,
                },
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let cell = cx.debug_bounds("pdf-grid-item-0").expect("卡 0 应在场");
    let thumb = cx
        .debug_bounds("pdf-grid-thumb-0")
        .expect("缩略图 contain 应在场");
    let (cw, ch) = (cell.size.width.as_f32(), cell.size.height.as_f32());
    let (tw, th) = (thumb.size.width.as_f32(), thumb.size.height.as_f32());
    // 中心容差 = 卡 1px 边框（`.border_1` 使绝对定位子元素从内容盒（边框内）原点起算，
    // 对称边框不改中心，但全局 bounds 相对格盒偏 1px）——中心对齐意图：弃相对趋势、
    // 锁真实对位量（K138），1px 边框偏差属已知可忽略。宽/高/纵横比断言为精确对位量。
    assert!(
        (thumb.center().x.as_f32() - cell.center().x.as_f32()).abs() <= 1.5,
        "contain x 中心 == 格中心（居中，1px 边框内）"
    );
    assert!(
        (thumb.center().y.as_f32() - cell.center().y.as_f32()).abs() <= 1.5,
        "contain y 中心 == 格中心（居中，1px 边框内）"
    );
    assert!((tw - cw).abs() < 0.5, "横图在竖格 → 宽贴格 {tw} == {cw}");
    assert!(th <= ch + 0.5, "高 ≤ 格高（letterbox，不裁切）{th} ≤ {ch}");
    assert!(
        (tw / th - 320.0 / 180.0).abs() < 0.05,
        "keep 原图纵横比（不拉伸）{}",
        tw / th
    );
}

/// **T-G-L 判别（B2a，Folio organizer 语义「凡有图即上屏」；原先 2026-12-01「欠密不上屏
/// 恒锐」→ 现**宁糊不白**）**：注入**欠密度** grid 缩略图（10×10 ≪ 卡 140×140）→
/// `pdf-grid-thumb-N` **必须上屏**（任意密度有图即显示，放大上屏 = 低清可见、FULL 就位
/// 替换；撤「凡图即上屏」门 → thumb-N 缺席走纸占位 → 红，K201/K173 判别）。
#[gpui::test]
async fn grid_low_density_thumb_shown_on_screen(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let img = render_image_from_bgra(vec![0x60; 4 * 10 * 10], 10, 10).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: config::pdf::GRID_BUCKET_PX,
                    image: img,
                    bytes: 10 * 10 * 4,
                },
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "欠密(10×10 < 卡 140×140)缩略图也应上屏（凡有图即上屏；撤门=红）"
    );
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "欠密页不应显示白纸占位（有图恒上屏，宁糊不白）"
    );
}

/// **T-G-QUICK-ON 判别（B2a 新增，K173）**：真实 QUICK 低清桶缩略图（64×64 =
/// `grid_bucket_width(grid_quick_target_px(140))`，与风暴/idle 派发同桶）在缓存即**上屏**，
/// 非风暴 idle 亦如此（凡有图即上屏，与旧 storm-latch 正交）。判别 = 撤「凡图即上屏」
/// → QUICK 退纸占位 `pdf-grid-ph-0` → 红。
#[gpui::test]
async fn grid_quick_thumbnail_shown_not_paper(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|w, _| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let img = render_image_from_bgra(vec![0x6F; 4 * 64 * 64], 64, 64).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: grid_bucket_width(grid_quick_target_px(140.0)),
                    image: img,
                    bytes: 64 * 64 * 4,
                },
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "QUICK 低清(64 在缓存)应上屏显示内容——现状退纸白=「凡图即上屏」被撤(红)"
    );
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "QUICK 在缓存可见页不应显示纸白占位"
    );
}

/// **T-G-DISPLAYABLE 判别（B2a 统一判据直锁，K153 防镜像 getter 假绿）**：
/// `grid_thumb_displayable(p)` 是「凡有图即上屏」的唯一判据（body build 网格卡消费）：
/// ①`grid_thumbs` 有 QUICK/FULL 条目 → true；②`grid_thumbs` 无但读侧 `slots` 底图桥任一档
/// 有图 → true（Folio「backed by viewer real thumbnails」）；③两者全空 → false。
#[gpui::test]
async fn grid_thumbnail_displayable_any_image_true(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|w, _| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            // ③ 前置：全空 → false。
            assert!(!v.grid_thumb_displayable(0), "无任何图 → 不上屏（纸占位）");
            assert!(!v.grid_thumb_displayable(3), "无任何图 → 不上屏");
            // ① grid_thumbs 条目（QUICK 低清桶）→ true。
            let quick = render_image_from_bgra(vec![0x6F; 4 * 64 * 64], 64, 64).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: grid_bucket_width(grid_quick_target_px(140.0)),
                    image: quick,
                    bytes: 64 * 64 * 4,
                },
            );
            assert!(v.grid_thumb_displayable(0), "grid_thumbs 有 QUICK → 上屏");
            // ② grid_thumbs 缺席但读侧 slots 底图桥有图 → true（页 3 注入 thumb）。
            let thumb = render_image_from_bgra(vec![0x70; 4 * 96 * 96], 96, 96).expect("测试位图");
            if let Some(slot) = v.slots.get_mut(3) {
                slot.thumb = Some(thumb);
            }
            assert!(v.grid_thumb_displayable(3), "读侧底图桥有图 → 上屏");
        });
    });
}

/// **T-G-BRIDGE 判别（B2a NIT 封口，K173 防 K153 假绿）**：`grid_thumb_displayable` 判据层已由
/// `grid_thumbnail_displayable_any_image_true` ②锁「判据含读侧桥」；本测试补**渲染面真实走桥**：
/// 注入可视页读侧 `slots[0].thumb`（不可动 `grid_thumbs`，纯桥路径）→ 刷新 → 断言纸占位
/// `pdf-grid-ph-0` **缺席**（桥显示，render/grid.rs `build_grid_cards` None 分支）。
/// 注意：渲染桥分支的 `img` **无独立 debug selector**（仅 `Some(thumb)` 分支有
/// `pdf-grid-thumb-N`），故判别量取**负锁** `pdf-grid-ph-0` 缺席 + 控制前置（占位可观测性
/// 先证成立）——非字面判「thumb-N 在场」（那会误锁桥分支并强改生产，越「只补测试」边界）。
/// 判别（K201）：撤读侧桥（None 桥分支改回纸占位 / `grid_thumb_displayable` 的 slots 桥
/// 回落 false）→ `pdf-grid-ph-0` 重新在场 → 红。
#[gpui::test]
async fn grid_render_uses_slot_bridge_for_visible_page(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 控制-前置（证明本测试的可观测路径真实存在、非空跑假绿）：合成宿主无任何图 →
    // 可视页 0 应画纸占位 `pdf-grid-ph-0`。
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_some(),
        "控制-前置：无可显示图时可视页应画纸占位（占位可观测性须成立）"
    );
    // 注入读侧底图桥（纯桥路径）：只落 slots[0].thumb，grid_thumbs 缺席。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            assert!(
                v.grid_thumbs.get(&0).is_none(),
                "前置：合成宿主 grid_thumbs 缺席该页（纯读侧桥路径）"
            );
            assert!(
                !v.grid_thumb_displayable(0),
                "前置：注入桥前上屏判据为假（桥是唯一新增来源）"
            );
            let bridge = render_image_from_bgra(vec![0x71; 4 * 96 * 96], 96, 96).expect("测试位图");
            v.slots.get_mut(0).expect("可视页 slot 在场").thumb = Some(bridge);
            cx.notify();
            assert!(
                v.grid_thumbs.get(&0).is_none(),
                "注入桥不落 grid_thumbs（保持纯桥路径）"
            );
            assert!(
                v.grid_thumb_displayable(0),
                "读侧底图桥有图 → 上屏判据 = true（判据含桥）"
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 判别（红）：纯桥路径下渲染必须真走 `build_grid_cards` None 桥分支——`pdf-grid-ph-0`
    // 只在 else（无任何图）分支画。撤读侧桥 → 纸占位重新在场 → 红。
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "纯读侧桥路径下可视页不应画纸白占位——渲染未真走读侧桥（撤桥=红）"
    );
}

/// **T-G-H 判别（2026-12-01，防欠密门误伤 FULL；B2a 统一为「任一密度有图即上屏」后保持）**：
/// 注入**足密** grid 缩略图（300×300 ≥ 卡 140×140，代表 FULL 满密）→ `pdf-grid-thumb-N`
/// 在场、白占位不在场。判别 = 门过严误伤 FULL → thumb-N 缺席 → 红。
#[gpui::test]
async fn grid_full_density_thumb_shown(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let img =
                render_image_from_bgra(vec![0x7f; 4 * 300 * 300], 300, 300).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: config::pdf::GRID_BUCKET_PX,
                    image: img,
                    bytes: 300 * 300 * 4,
                },
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "足密(FULL 300×300)缩略图应显示（门误伤 FULL=红）"
    );
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "足密页不应显示白占位"
    );
}

/// **T-G-BUCKET 判别（2026-12-01 分桶对齐口径修复，防欠密门误伤 FULL 真桶；B2a 统一为
/// 「任一密度有图即上屏」后保持——防 FULL 显示回归）**：注入**FULL 分桶满密** grid 缩略图
/// （**128**×172 = `grid_bucket_width(卡140)=128` 宽、高按页比
/// round(128×188/140)=172），显示 **contain** 宽 = 139.9（卡 140×188 竖页，
/// k = min(140/128, 188/172) = 1.09302 → 128×1.09302=139.9，K177 几何推导）——128 **<** 显示
/// 精确 139.9（1.8% 上采样），但 128 **==** 分桶量化 `grid_bucket_width(139.9)==128`。
/// 判别 = 若「上屏」误按「native ≥ 显示精确值」实现 → FULL 真桶被 128<139.9 误拒 → thumb-N
/// 缺席 → 红（真机「网格缩略图永久全白」回归映射；T-G-H 的 300×300 在精确门下也过，
/// 锁不住此缺陷）。
/// 显示级断言 = `pdf-grid-thumb-0` 在场（image 分支真上屏；`grid_visible_all_textured`
/// 系 `contains_key` 缓存口径，看不到显示）。
#[gpui::test]
async fn grid_full_density_bucket_thumb_not_misrejected(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(140.0, 188.0); 4]);
    // 钉**窗口** sf=1.0（真机回归的 DPI 口径）——`ensure_window` 每帧从
    // `window.scale_factor()` 重写 `v.scale_factor`，仅设字段会被覆盖；测试设备默认 sf>1
    // 会把显示矩×sf抬进更高桶（FULL 288×387 @ sf2 恒比显示 279.8 大 → 旧精确门也不红）。
    cx.update(|w, _| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let img =
                render_image_from_bgra(vec![0x7f; 4 * 128 * 172], 128, 172).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: config::pdf::GRID_BUCKET_PX,
                    image: img,
                    bytes: 128 * 172 * 4,
                },
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "FULL 分桶满密(128 竖页 contain 139.9×188)应显示——门退回精确比较误拒(红)"
    );
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "FULL 分桶页不应显示白占位"
    );
}

/// **T-G-STORM-QUICK 判别（2026-12-01「网格模式滚动加载空白」RED 复现）**：网格**风暴**显示
/// 路径下，只有 QUICK 低清桶缩略图在缓存（快滚风暴 `schedule_grid_thumbs` 只派 QUICK、
/// 不派 FULL）时，该页**必须上屏显示内容**——dca85ad 密度门 `image_sharp_for_display`
/// 恒拒 QUICK（64 < `grid_bucket_width(卡140)=128`）→ 走白纸占位 `pdf-grid-ph-0`，滚动中
/// 可见页全白（用户可见 bug「滚动加载空白」：缓存有图、显示纯白）。本测试在 dca85ad 上
/// **FAIL（红）**；修复后 QUICK 有图也上屏 → thumb-0 在场、ph-0 不在场 → 翻转绿
/// （K201 判别：撤掉「风暴 QUICK 上屏」修复 = 红）。
///
/// 几何演算（K177，先注释算式再落值）：卡宽 = `GRID_CARD_WIDTH`=140（`grid_card_width()`
/// 默认）；页 100×100 → 格盒 140×140（`cell_h = 140 × 页高/页宽 = 140`）；QUICK 目标
/// `grid_quick_target_px(140) = max(140×0.5, 64) = 70` → worker 按 `grid_bucket_width(70)=64`
/// 分桶渲染原生 64×64（注入同宽）。门：`image_sharp_for_display(64,64,140,140)` →
/// `64 ≥ grid_bucket_width(140)=128` 不成立 → **恒拒**（sf 钉 1.0 消 DPI 抬桶，镜像
/// T-G-BUCKET 的 8784-8787 口径）→ 必走占位 → 本测试红。
#[gpui::test]
async fn grid_storm_quick_thumb_shown_not_blank(cx: &mut TestAppContext) {
    // 合成宿主（无 pdfium/worker）确定性注入（注入姿势镜像 8663/9037、K185 真实宿主结构）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    // 钉窗口 sf=1.0：`ensure_window` 每帧从 `window.scale_factor()` 重写 `v.scale_factor`，
    // 仅设字段会被覆盖（镜像 8784-8787 的窗口 DPI 口径）。
    cx.update(|w, _| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            // QUICK 低清桶：`grid_bucket_width(grid_quick_target_px(140))=64`（演算见上），
            // 与真实 worker 风暴产物的原生宽同桶；64 ≥ GRID_QUICK_MIN_PX(64) 恰为合法快档。
            let img = render_image_from_bgra(vec![0x6F; 4 * 64 * 64], 64, 64).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: grid_bucket_width(grid_quick_target_px(140.0)),
                    image: img,
                    bytes: 64 * 64 * 4,
                },
            );
            // 置风暴上下文：合成宿主仅 1 行网格无法真滚动风暴 → 手动开风暴态（8 帧内 ensure
            // 不复位：`GRID_STORM_IDLE_FRAMES=10`，下方仅 5 次 refresh → 预检断言守护）。
            v.grid_storm = true;
            v.grid_scroll_dir = 1;
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 预检：仍处风暴态（本测试锁「风暴显示路径」；idle 非风暴的 QUICK 上屏由
    // `grid_quick_thumbnail_shown_not_paper` 锁，二者互补）。
    let still_storm = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_storm);
    assert!(
        still_storm,
        "预检：注入后仍处风暴态（GRID_STORM_IDLE_FRAMES=10 未过）"
    );
    // 判别（红）：风暴路径下 QUICK 在缓存就必须显示内容——dca85ad 恒白占位 → 红。
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "风暴路径下 QUICK 低清缩略图(64,在缓存)应上屏显示内容——现状纸白=滚动加载空白(红)"
    );
    assert!(
        cx.debug_bounds("pdf-grid-ph-0").is_none(),
        "风暴路径下可见页不应显示纸白占位"
    );
}

/// **T-G-STORM-BLANK（2026-12-01「网格模式滚动加载空白」RED 复现，真夹具收敛层）**：网格
/// **真风暴**（[`storm_scroll_frames`] 每帧大步进 ≥[`GRID_STORM_CHANGE_PX`]）后，新可见带
/// 只被派发 QUICK 低清（风暴分支 `schedule_grid_thumbs` 不派 FULL）；QUICK 已落缓存（视图侧
/// 桶 = `grid_bucket_width(quick_card)` = qb）的可见页卡在 dca85ad 密度门 `image_sharp_for_display`
/// 下恒拒（QUICK 64 < `grid_bucket_width(卡140)=128`）→ **缓存有图、显示纯白**（滚动加载
/// 空白）。本测试断言：**风暴 settle 中凡可见页缓存出现 QUICK 桶内容，即必须显示
/// `pdf-grid-thumb-p` 内容元素（不得 `pdf-grid-ph-p` 纸白）** → 在 dca85ad 上 **FAIL（红）**；
/// 修复后（风暴 QUICK 上屏 / 风暴派全清）翻转绿（K201 判别：撤修复 = 红）。判据锁**显示层**
/// （`debug_bounds`）；`contains_key` 仅作前置（既有假绿盲区 tests.rs:4727-4751 锁缓存、
/// 看不出「缓存有图却白」）。
#[gpui::test]
async fn grid_storm_cached_quick_displayed_not_white(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 1);
    let (fb, qb) = grid_test_buckets(&holder, &mut cx);
    if fb == qb {
        eprintln!("SKIP: 低清与全清同桶退化（卡宽过小），无 QUICK 判别面");
        return;
    }
    // 风暴：每帧大步进 3 行带 ×5 帧（镜像 5409 既有姿态）→ 新带 + 风暴态（只派 QUICK）。
    let _ = storm_scroll_frames(&holder, &mut cx, 5);
    let storm_engaged = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_storm);
    assert!(
        storm_engaged,
        "快滚风暴应置 grid_storm=true（风暴分支只派 QUICK）"
    );
    // 轮询：在可见带内等「QUICK 桶内容已落位」（风暴 settle 期内容只可能来自风暴 QUICK；
    // 逮住后立刻做显示断言，赶在停滚 10 帧风暴退出前关闭判别窗口）。取可见带页号最大的
    // QUICK 页（FULL 升级按页升序、最高页留窗最宽，防判别中途被 FULL 顶替）。
    let mut quicks: Vec<usize> = Vec::new();
    for _ in 0..600 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let pages = cx.update(|_w, cx| {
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
            (s..=e)
                .rev()
                .filter(|&p| v.grid_thumbs.get(&p).map(|t| t.bucket) == Some(qb))
                .collect::<Vec<usize>>()
        });
        if !pages.is_empty() {
            quicks = pages;
            break;
        }
    }
    assert!(
        !quicks.is_empty(),
        "风暴 settle 后可见带应出现 QUICK 桶内容页（qb={qb}）；轮询超时=前置不成立"
    );
    // 显示断言：预泄漏静态 selector（`debug_bounds` 要 `&'static str`；测试进程短命，泄漏
    // 少量字符串可接受），给 DOM ≤8 帧追平缓存后找「已显示内容」的 QUICK 页。
    let sel_pairs: Vec<(&'static str, &'static str)> = quicks
        .iter()
        .map(|&p| {
            let t: &'static str = Box::leak(format!("pdf-grid-thumb-{p}").into_boxed_str());
            let ph: &'static str = Box::leak(format!("pdf-grid-ph-{p}").into_boxed_str());
            (t, ph)
        })
        .collect();
    let mut shown: Option<usize> = None;
    for _ in 0..8 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        shown = sel_pairs
            .iter()
            .position(|(t, _)| cx.debug_bounds(t).is_some());
        if shown.is_some() {
            break;
        }
    }
    let Some(idx) = shown else {
        panic!(
            "风暴后可见页缓存含 QUICK 图却全显示纸白（滚动加载空白 bug 红）——应显示内容页之一（目标页 {quicks:?}）"
        );
    };
    // 已显示内容的那一页不得同画白占位（渲染二者互斥：thumb/占位二选一）。
    assert!(
        cx.debug_bounds(sel_pairs[idx].1).is_none(),
        "已显示内容的 QUICK 页 {} 不应再画纸白占位",
        quicks[idx]
    );
}

/// **T-G-RECOLOR（2026-12-01「夜间+网格→页红」RED 复现 + K201 判别）**：Night+GPU 下网格
/// 缩略图被编码成 R8 单通道 luma（recolor `luma_gate_active`），若 `build_grid_cards` 的
/// 缩略图 `img` 不挂 `.recolor(gpu_params)`，gpui 走 `PolychromeSprite` 片元把 R8 当 RGBA
/// 采样 = `(r,0,0,1)` 显红（与连续模式分叉——continuous.rs 每条显示 img 都挂 recolor）。
/// 本测试锁**显示层真实场景**：门控开 + 夜间档，网格缩略图必走 `RecolorSprite`
///（`switches.z==1` R8 luma 标记 + `AtlasTextureKind::Monochrome` atlas + 正确纸/墨参数）。
/// 判别式（K173/K201）：撤掉 grid.rs 两 img 分支的 `.recolor(gpu_params)` → 场景里
/// `RecolorSprite` 为空（走 PolychromeSprite）= 红；修复后绿。观测布尔（K153 防镜像 getter
/// 假绿）：渲染层两 img 分支真实挂参与否 = GPU+Night 为 true、CPU 回退 / 浅色档
/// (ink=None→BGRA，R8 不激活) 为 false。合成宿主（无 pdfium）确定性注入 R8 luma 缩略图
/// → 免 VUICK_PDFIUM 依赖（K185：真实宿主结构 + 确定性注入）。
#[gpui::test]
async fn grid_thumb_recolor_params_night_gpu(cx: &mut TestAppContext) {
    // 进程级门控/曲线守卫（view::tests 不可达 `crate::tests::GpuGateGuard`/`CurveGuard`——
    // 它们定义在 `pdf::tests` 私有模块，见 pdf/src/tests.rs:10/47；此处等价重建 + Drop
    // 还原，防断言失败后门控残留泄漏到同进程后续用例）。
    struct RecolorCfgGuard {
        prev_gate: bool,
        prev_curve: crate::recolor::RecolorCurve,
    }
    impl Drop for RecolorCfgGuard {
        fn drop(&mut self) {
            crate::recolor::set_gpu_recolor_gate_for_test(self.prev_gate);
            crate::recolor::set_recolor_curve_for_test(self.prev_curve);
        }
    }
    let _rg = RecolorCfgGuard {
        prev_gate: crate::recolor::gpu_recolor_gate(),
        prev_curve: crate::recolor::recolor_curve(),
    };
    crate::recolor::set_gpu_recolor_gate_for_test(true);
    crate::recolor::set_recolor_curve_for_test(crate::recolor::RecolorCurve::FullBand);

    // 合成宿主 4 页 100×100（无 worker → 不触碰 pdfium；同其它合成网格测试姿势）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            // `minimal_viewer` 硬编码 gpu_recolor=false（tests.rs:681）——显式对齐真实构造
            // `PdfViewer::new` 的 `gpu_recolor: gpu_recolor_gate()`（open/mod.rs:181）读门控。
            v.gpu_recolor = crate::recolor::gpu_recolor_gate();
            v.set_grid_mode(true, cx);
            // R8 单通道 luma 位图（300×300 在缓存 → B2a `grid_thumb_displayable` 恒上屏；
            // bytes 按 1BPP 计账）。
            let luma = crate::render_image_from_luma(vec![0x80; 300 * 300], 300, 300)
                .expect("测试 R8 luma 位图");
            for i in 0..2 {
                v.grid_thumbs.insert(
                    i,
                    GridThumb {
                        bucket: config::pdf::GRID_BUCKET_PX,
                        image: luma.clone(),
                        bytes: 300 * 300,
                    },
                );
            }
            // Night（GPU + FullBand + ink Some）→ `luma_gate_active`=true：R8。
            v.set_recolor(
                Some(RecolorParams {
                    bg: [0x20, 0x20, 0x20],
                    ink: Some([0xD8, 0xD8, 0xD8]),
                }),
                cx,
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 前置：足密缩略图确实上屏（否则场景断言无意义）。
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "前置：GPU+Night 下足密缩略图应上屏"
    );
    // 判别（红）：缩略图 img 携带重着色参数 → RecolorSprite（switches.z=1 R8 + Monochrome）。
    let sprites = cx.update(|window, _| window.painted_recolor_sprites());
    let bg0 = 0x20u8 as f32 / 255.0;
    let ink0 = 0xD8u8 as f32 / 255.0;
    let ok = sprites.iter().any(|s| {
        s.switches[0] == 1.0
            && s.switches[1] == 1.0
            && s.switches[2] == 1.0
            && (s.bg[0] - bg0).abs() < 1e-3
            && (s.ink[0] - ink0).abs() < 1e-3
    });
    assert!(
        ok,
        "GPU+Night 网格缩略图应走 RecolorSprite（R8 luma，switches.z=1）——修复前走 \
             PolychromeSprite 把 R8 当 RGBA 采成红（判别：撤 .recolor = 红）"
    );
    assert!(
        sprites
            .iter()
            .filter(|s| s.switches[2] == 1.0)
            .all(|s| s.tile.texture_id.kind == gpui::AtlasTextureKind::Monochrome),
        "R8 luma 缩略图 sprite 的 atlas kind 应为 Monochrome（1BPP，DXGI_FORMAT_R8_UNORM）"
    );
    // K153 防镜像 getter：渲染层观测布尔（两 img 分支真实挂参记录）应 true。
    assert!(
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .last_grid_thumb_recolor
                .get()
        }),
        "观测：GPU+Night 网格缩略图分支应记录 R8 重着色已接线"
    );

    // 判别 2：CPU 回退（view 字段 gpu_recolor=false，模拟门控关的 viewer）→ 分支 gpu_params
    // =None → 观测 false（该档无 R8 显红可能）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.gpu_recolor = false;
            cx.notify();
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .last_grid_thumb_recolor
                .get()
        }),
        "CPU 回退：网格缩略图分支不应记录 R8 重着色（观测 false）"
    );

    // 判别 3：浅色档（ink=None → BGRA，`luma_gate_active`=false）→ 观测 false。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.gpu_recolor = true;
            v.set_recolor(
                Some(RecolorParams {
                    bg: [0xC7, 0xED, 0xCC],
                    ink: None,
                }),
                cx,
            );
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    assert!(
        !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .last_grid_thumb_recolor
                .get()
        }),
        "浅色档（ink=None→BGRA，R8 不激活）：观测应 false"
    );
}

/// S1 T3：**占位从一开始 + 稳定格** —— 旋转 reload 后无旧图的页立即显示占位（`grid_thumbs`
/// 无条目、`grid_placeholder_hits` 增长），且格盒（`pdf-grid-item-{i}`）尺寸与稳定锚
/// cell_rect **一致**（格走稳定锚，旋转不改变格高）。判别式：若锚失效（格随旋转后 dims
/// 变），cell 高互换 → 格盒高变化 = 红。headless 合成 viewer（无 worker → 网格永不派发
/// 缩略图、纯占位），模拟旋转后状态 = `dims[0]` 互换 + `page_layout_dims` 保留（`apply_loaded`
/// 旋转路径的真实结果）；占位计数增长 = 渲染路径真实机制（K173）。
#[gpui::test]
async fn grid_rotated_placeholder_keeps_stable_cell(cx: &mut TestAppContext) {
    // 竖格 6 页（A4 竖）；无 worker → 纯占位路径。
    let (holder, cx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            // 模拟旋转后状态（apply_loaded 旋转分支的真实结果）：显示 dims 互换、稳定锚保留。
            let orig = v.dims.clone();
            v.page_layout_dims = orig.clone();
            let (w0, h0) = v.dims[0];
            v.dims[0] = (h0, w0);
        });
    });
    for _ in 0..5 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 真实渲染路径：无图页从第一帧就落占位。
    let (hits, has_thumb) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.grid_placeholder_hits.get(),
            v.grid_thumbs.contains_key(&0),
        )
    });
    assert!(hits > 0, "无图页应落占位（从一开始显示），hits={hits}");
    assert!(!has_thumb, "合成 viewer 无 worker → 页 0 无缩略图");
    let vw = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        f32::from(v.grid_scroll.bounds().size.width)
    });
    let expected = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = grid_layout(
            v.grid_layout_dims(),
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        l.cell_rect(0).expect("卡 0 rect")
    });
    let b0 = cx.debug_bounds("pdf-grid-item-0").expect("卡 0 应在场");
    assert!(
        (b0.size.width.as_f32() - expected.2).abs() < 0.5
            && (b0.size.height.as_f32() - expected.3).abs() < 0.5,
        "格盒尺寸 = 稳定锚 cell_rect（旋转不改格高）"
    );
    // 判别前提：若锚失效（格随旋转后 dims）→ cell_h 互换 → 格盒高变化。
    let rot_cell_h = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_layout(&v.dims, v.grid_card_width(), GRID_GAP, GRID_PADDING, vw).cell_h[0]
    });
    assert!(
        (rot_cell_h - expected.3).abs() > 1.0,
        "判别前提：旋转后 dims 的格高应互换（{rot_cell_h} vs {}）——锚恒等才正确",
        expected.3
    );
}

/// S1 T4：**旋转不闪烁（桥）** —— 把可视带全页缩略图打满且页 0/1 升到全清桶 → 旋转
/// {0,1} → 重载应用瞬间 `grid_thumbs` 保留旧条目（作桥）、占位计数**不增长**（桥图顶上、
/// 不闪占位）；stale 哨兵（bucket=0 ≠ 当前全清桶）驱动 idle 段 B **重派**被转页 → 新图
/// （新 RenderImage id）替换旧内容 → 桶恢复 full_bucket。
/// 判别式（K173/K201）：① 若旋转路径误清网格资源（撤「跳过 clear_grid_resources」）→
/// 重载落定时 `grid_thumbs` 空 / 占位增长 = 红；② 若未标 stale（撤「bucket=0 哨兵」）→
/// idle 段 B 视旧桶 == 当前全清桶而**跳过重派** → 旧（旋转前内容）图 id 永不变 = 红
/// （断言「真重派」而非桶表象——首 after 桥桶与末态桶同为 full_bucket，只有 id 变可判别）。
#[gpui::test]
async fn grid_rotation_keeps_bridge_no_placeholder_growth(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, d0, d1, full_bucket) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            v.dims[0],
            v.dims[1],
            grid_bucket_width(v.grid_card_width()),
        )
    });
    assert!(n >= 2, "夹具页数需 >=2，实际 {n}");
    assert!(d0.0 != d0.1 && d1.0 != d1.1, "页 0/1 应为非正方形");
    // 前置：把当前可视带全部页缩略图打满（含页 0/1），且 0/1 **升级到 full_bucket**
    // （非低清快档）——只有全清桶桥才让「撤 stale 哨兵」可判别：桶 == 当前全清桶 →
    // idle 段 B 跳过重派 → 旧内容图永不替换（K173 撤项必红的生效前提）。
    let (band, _, _) = expected_grid_band(&holder, cx, 0.0);
    let (band_start, band_end) = band;
    let mut primed = false;
    for _ in 0..900 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (band_start..=band_end).all(|p| v.grid_thumbs.contains_key(&p))
                && v.grid_thumbs
                    .get(&0)
                    .is_some_and(|t| t.bucket == full_bucket)
                && v.grid_thumbs
                    .get(&1)
                    .is_some_and(|t| t.bucket == full_bucket)
        });
        if primed {
            break;
        }
    }
    assert!(
        primed,
        "前置：可视带全部页缩略图应打满且页 0/1 升到全清桶（{band_start}..={band_end}）"
    );
    let (baseline, id0_pre, id1_pre) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.grid_placeholder_hits.get(),
            v.grid_thumbs.get(&0).map(|t| t.image.id.0).unwrap_or(0),
            v.grid_thumbs.get(&1).map(|t| t.image.id.0).unwrap_or(0),
        )
    });
    // 旋转 {0,1}（网格 seam：保持网格模式）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_selected.extend([0usize, 1]);
            v.grid_apply_rotate(vec![0, 1], 1, cx);
        });
    });
    // 逐帧观测重载应用瞬间 + 升级全程：桥保留 / 占位不增长 / stale 重派（图 id 变）/
    // 桶恢复真实 full_bucket。
    let mut snapped = false;
    let mut probed = 0;
    let mut swapped = (false, false); // 0/1 均完成 stale → 重派 → 新图替换（id 变）
    for _ in 0..900 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (applied, has0, has1, hits, b0, b1, id0, id1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.is_loaded()
                    && v.dims.len() == n
                    && v.dims[0] == (d0.1, d0.0)
                    && v.dims[1] == (d1.1, d1.0),
                v.grid_thumbs.contains_key(&0),
                v.grid_thumbs.contains_key(&1),
                v.obs.grid_placeholder_hits.get(),
                v.grid_thumbs.get(&0).map(|t| t.bucket).unwrap_or(0),
                v.grid_thumbs.get(&1).map(|t| t.bucket).unwrap_or(0),
                v.grid_thumbs.get(&0).map(|t| t.image.id.0).unwrap_or(0),
                v.grid_thumbs.get(&1).map(|t| t.image.id.0).unwrap_or(0),
            )
        });
        if !applied {
            continue;
        }
        probed += 1;
        if !snapped {
            // 重载落定瞬间（首帧）：桥必须保留（不清 grid 资源）；占位不增长（桥顶住）。
            assert!(
                has0 && has1,
                "旋转重载落定 `grid_thumbs` 应保留页 0/1 作桥（撤清资源 = 红，当前 has0={has0} has1={has1}）"
            );
            assert!(
                hits <= baseline,
                "旋转重载落定占位不应增长（桥顶住）：baseline={baseline} got={hits}"
            );
            snapped = true;
        }
        assert!(
            hits <= baseline,
            "重载应用窗口占位不应增长（桥顶住）：baseline={baseline} got={hits}"
        );
        // stale 哨兵（bucket=0 ≠ 当前全清桶）→ idle 段 B 重派 → 新图（新 RenderImage id）
        // 抵达 → 桶恢复 full_bucket。若撤哨兵（桶仍 full_bucket）→ 段 B 跳过 → 旧图 id
        // 永不变（旧旋转前内容停留）= 红（K173：断言的是「真重派」而非桶表象）。
        if b0 == full_bucket && b1 == full_bucket {
            swapped = (swapped.0 || id0 != id0_pre, swapped.1 || id1 != id1_pre);
        }
        if swapped.0 && swapped.1 {
            break;
        }
    }
    assert!(snapped, "应在重载应用后完成升级观测（probed={probed}）");
    assert!(
        swapped.0 && swapped.1,
        "stale 哨兵应驱动被转页 0/1 重派并替换旧图（id 变）——撤 stale = 红"
    );
}

/// S2 T5b（headless，**合成 viewer 确定性**——无 worker 竞态）：**旋转动画状态机**。
/// 手工置 `grid_rotate_pending`（旋转 reload 后 `apply_loaded` 登记字段的真实状态）+ 可视
/// 带内注入 stale（bucket=0）旧缩略图 → ① 首帧 `prepare_grid_rotate` 启动动画：targets
/// 含 0/1、各有 anim、未 applied，且 pending 被消费（**撤启动 = 红**）；② 推进 ~128ms 后
/// 两次取样纹理**不同**且仍在动画中（连续弧变；**撤泵/不重建 = 红**）；③ 推过 260ms 后
/// 目标 **applied** 且终帧纹理 == `transpose_quarter(src, +1)` **逐字节**（K215 锁终态
/// 源头）；④ 模拟新全清栅格替换（bucket 恢复全清）→ pump 把动画**摘下**（targets 空 →
/// `grid_rotate_anim` None），渲染回退 S1 路径不留半态。
#[gpui::test]
async fn grid_rotation_anim_state_machine(cx: &mut TestAppContext) {
    // 6 页 A4 竖（合成 viewer，无 pdfium）；页 0/1 注入非对称 40×60 图案 stale 旧缩略图。
    let (holder, mut cx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            for p in [0usize, 1] {
                // stale 哨兵 bucket=0 = 旋转 reload 后 apply_loaded 的真实状态。
                let px: Vec<u8> = (0..(40u32 * 60 * 4) as usize)
                    .map(|i| ((i * 13 + p * 37) % 251) as u8)
                    .collect();
                let img = render_image_from_bgra(px, 40, 60).expect("测试位图");
                v.grid_thumbs.insert(
                    p,
                    GridThumb {
                        bucket: 0,
                        image: img,
                        bytes: (40 * 60 * 4) as u64,
                    },
                );
            }
        });
    });
    // ① 直接驱动 `prepare_grid_rotate`（`ensure_window_grid` 被 worker 守卫——合成 viewer
    //    无 worker 不经 ensure 管线；状态机方法直接驱动以确定性断言，判别式对方法生效）。
    cx.update(|w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.prepare_grid_rotate(&[0usize, 1], 1, w, vcx);
        });
    });
    // prepare 只落动画源；同帧 pump 才产出首帧上屏纹理（对应 ensure 管线「prepare→pump
    // 同帧」顺序）。拨 0ms 泵一次取 t≈0 首帧。
    let pump = |cx: &mut VisualTestContext| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.pump_grid_rotate_anim(vcx));
        });
    };
    pump(&mut cx);
    let (id0, bytes0, tl, has1, f_applied) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let a = v
            .grid_rotate_anim
            .as_ref()
            .expect("prepare 后动画应启动（目标 0 有 anim）——撤启动 = 红");
        let t = a
            .targets
            .iter()
            .find(|t| t.page == 0)
            .expect("targets 应含页 0");
        (
            t.anim
                .as_ref()
                .map(|i| i.id.0)
                .expect("页 0 首帧应有 anim 纹理"),
            t.anim
                .as_ref()
                .and_then(|i| i.as_bytes(0).map(|b| b.to_vec()))
                .expect("首帧应有字节"),
            a.targets.len(),
            a.targets.iter().any(|t| t.page == 1 && t.anim.is_some()),
            t.applied,
        )
    });
    assert_eq!(tl, 2, "targets 应恰含被转页 0/1（旧图在可视带）：len={tl}");
    assert!(has1, "页 1 也应有 anim 纹理");
    assert!(!f_applied, "首帧应未 applied（t≈0 刚启动）");
    // ② 推进 ~128ms（每步先拨 fake 时钟再 pump）：仍在动画中、纹理重建（id 变）、弧变不同。
    for _ in 0..8 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        pump(&mut cx);
    }
    let (id1, bytes1, applied_mid) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let t = v
            .grid_rotate_anim
            .as_ref()
            .and_then(|a| a.targets.iter().find(|t| t.page == 0))
            .expect("动画中目标 0 应仍存在");
        (
            t.anim.as_ref().map(|i| i.id.0).unwrap_or(0),
            t.anim
                .as_ref()
                .and_then(|i| i.as_bytes(0).map(|b| b.to_vec()))
                .expect("动画纹理应有字节"),
            t.applied,
        )
    });
    assert!(
        !applied_mid,
        "~128ms 处应仍动画中（260ms 时长），applied={applied_mid}"
    );
    assert!(id1 != id0, "动画帧应重建新纹理（id 变；撤每帧重建 = 红）");
    assert!(
        bytes1 != bytes0,
        "动画两次取样（t≈0 vs ~128ms）内容应不同（连续弧变；撤泵/时钟不推进 = 红）"
    );
    // ③ 推过 260ms → 目标 0 applied 且终帧 == transpose_quarter(src, +1) 逐字节（K215）。
    for _ in 0..30 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        pump(&mut cx);
    }
    let (b_end, applied_end, sw, sh, sl, spx) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let a = v
            .grid_rotate_anim
            .as_ref()
            .expect("动画会话应仍在（等新栅格替换）");
        let t = a
            .targets
            .iter()
            .find(|t| t.page == 0)
            .expect("目标 0 应仍在");
        (
            t.anim
                .as_ref()
                .and_then(|i| i.as_bytes(0).map(|b| b.to_vec()))
                .expect("终帧纹理应有字节"),
            t.applied,
            t.src.w,
            t.src.h,
            t.src.luma,
            t.src.px.clone(),
        )
    });
    assert!(
        applied_end,
        "推过 260ms 后目标 0 应 applied（撤泵/时钟不推进 = 红）"
    );
    let exp = transpose_quarter(&spx, sw, sh, sl, 1);
    assert_eq!(
        b_end, exp.2,
        "终态纹理应 == 零采样精确转置（90°CW，K215 锁终态源头）"
    );
    // ④ 模拟新全清栅格替换（stale→全清桶）→ pump 摘下动画（targets 空 → grid_rotate_anim None）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _vcx| {
            let full = grid_bucket_width(v.grid_card_width());
            for p in [0usize, 1] {
                if let Some(t) = v.grid_thumbs.get_mut(&p) {
                    t.bucket = full;
                }
            }
        });
    });
    let mut cleared = false;
    for _ in 0..5 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        pump(&mut cx);
        cleared = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.grid_rotate_anim.is_none()
        });
        if cleared {
            break;
        }
    }
    assert!(
        cleared,
        "新全清栅格替换后动画应摘下（grid_rotate_anim → None）——撤摘除 = 红"
    );
    // 摘下后渲染 100% 回退 S1 桥路径：目标页动画取图应为 None（不留半态）。
    let anim_img = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_rotate_anim_image(0)
    });
    assert!(
        anim_img.is_none(),
        "摘下后 grid_rotate_anim_image(0) 应为 None（不留半态）"
    );
}

/// S2 IM1 判别测试（K201：撤 IM1 修复 = 红）：**量化档**（`VUICK_GRID_ROT_STEPS=8`
/// 语义，经 [`set_grid_rot_steps_for_test`] 钉死——OnceLock 首调后测试内改 env 无效）
/// 把动画推过 t≥1（>260ms）→ 目标必须 `applied`（终态零采样转置落定 + 单向停泵）且终帧
/// == `transpose_quarter(src,+1)` 逐字节。修前：末档 step 提前圆整 ==steps 后，t≥1 帧
/// `if steps>1 && tgt.last_step==step { continue }` 把终态转置吞掉 → `applied` 永不置位
/// （终帧停在量化末帧非精确角、永久 60fps 泵）= 红。
#[gpui::test]
async fn grid_rotate_quantized_applied_terminal(cx: &mut TestAppContext) {
    let (holder, mut cx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let px: Vec<u8> = (0..(40u32 * 60 * 4) as usize)
                .map(|i| ((i * 13 + 37) % 251) as u8)
                .collect();
            let img = render_image_from_bgra(px, 40, 60).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: 0,
                    image: img,
                    bytes: (40 * 60 * 4) as u64,
                },
            );
        });
    });
    set_grid_rot_steps_for_test(8); // 量化档（8 步）
    cx.update(|w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.prepare_grid_rotate(&[0usize], 1, w, vcx);
        });
    });
    let pump = |cx: &mut VisualTestContext| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.pump_grid_rotate_anim(vcx));
        });
    };
    pump(&mut cx); // t≈0 首帧
    // 推过 260ms（t 钳 1.0）→ IM1 修复后终态转置落定 + applied（单向）。
    for _ in 0..40 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        pump(&mut cx);
    }
    let (applied, b_end, sw, sh, sl, spx) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let a = v
            .grid_rotate_anim
            .as_ref()
            .expect("动画会话应仍在（等新栅格替换）");
        let t = a
            .targets
            .iter()
            .find(|t| t.page == 0)
            .expect("目标 0 应仍在");
        (
            t.applied,
            t.anim
                .as_ref()
                .and_then(|i| i.as_bytes(0).map(|b| b.to_vec()))
                .expect("终帧纹理应有字节"),
            t.src.w,
            t.src.h,
            t.src.luma,
            t.src.px.clone(),
        )
    });
    assert!(
        applied,
        "量化档推过 t≥1 后目标 0 应 applied（撤 IM1 = 红：last_step==末档 continue 吞终态）"
    );
    let exp = transpose_quarter(&spx, sw, sh, sl, 1);
    assert_eq!(
        b_end, exp.2,
        "量化档终帧应逐字节 == 零采样精确转置 90°CW（K215 锁终态源头）"
    );
    set_grid_rot_steps_for_test(0); // 复位测试注入口（防污染后续测试）
}

/// S2 IM2 判别测试（K201：撤 IM2 修复 = 红）：quarter=−1（逆时针）**中间帧弧必须有符号**
/// ——拨到动画中途（100ms，t≈0.77）后中间帧纹理应 == `rotate_bgra_angle(src, −90·t)`
/// （逆时针短弧，≈−69°）；修前用 `anim.quarter.rem_euclid(4)=3` → 0→+270°CW **长弧**
/// （同 t 为 ≈+207°，逐字节不同）= 红。期望值由「同一 fake 时钟的 `anim.started` +
/// `now()`」复算 pump 的实际 `t`（K177：断言期望源自真实时钟/几何而非拍脑袋），与 pump
/// 计算逐字节同位。
#[gpui::test]
async fn grid_rotate_ccw_signed_arc_mid(cx: &mut TestAppContext) {
    let (holder, mut cx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
            let px: Vec<u8> = (0..(40u32 * 60 * 4) as usize)
                .map(|i| ((i * 13 + 5) % 251) as u8)
                .collect();
            let img = render_image_from_bgra(px, 40, 60).expect("测试位图");
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: 0,
                    image: img,
                    bytes: (40 * 60 * 4) as u64,
                },
            );
        });
    });
    cx.update(|w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.prepare_grid_rotate(&[0usize], -1, w, vcx);
        });
    });
    let pump = |cx: &mut VisualTestContext| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.pump_grid_rotate_anim(vcx));
        });
    };
    pump(&mut cx); // t=0 首帧
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    pump(&mut cx); // 中间帧
    let (q, started, bytes, sw, sh, sl, spx, now) = cx.update(|_w, app| {
        let v = holder.borrow().as_ref().unwrap().read(app);
        let a = v.grid_rotate_anim.as_ref().expect("动画应仍在途中");
        let t = a.targets.iter().find(|t| t.page == 0).expect("目标 0");
        (
            a.quarter,
            a.started,
            t.anim
                .as_ref()
                .and_then(|i| i.as_bytes(0).map(|b| b.to_vec()))
                .expect("中间帧应有字节"),
            t.src.w,
            t.src.h,
            t.src.luma,
            t.src.px.clone(),
            app.background_executor().now(),
        )
    });
    assert_eq!(q, -1, "本测试钉 quarter=−1（CCW）");
    let dt_ms = now.duration_since(started).as_secs_f32() * 1000.0;
    let t = ease_out_cubic((dt_ms / GRID_ROT_ANIM_MS).clamp(0.0, 1.0));
    assert!(
        t > 0.3 && t < 1.0,
        "期望值采样应在动画中途（t={t:.2}，不应已到终态）"
    );
    // 期望必须与 pump 实际命令同位复算（有符号短弧 vs 修前 rem_euclid 长弧）。
    let exp_short = rotate_bgra_angle(&spx, sw, sh, sl, q as f32 * 90.0 * t);
    let exp_long = rotate_bgra_angle(&spx, sw, sh, sl, q.rem_euclid(4) as f32 * 90.0 * t);
    assert_eq!(
        bytes,
        exp_short.2,
        "CCW 中间帧应走有符号短弧 −90·t（≈−{:.0}°）；撤 IM2 = 红（rem_euclid 长弧 ≈+{:.0}°）",
        90.0 * t,
        270.0 * t
    );
    assert_ne!(
        bytes, exp_long.2,
        "CCW 中间帧不得等于 +270°CW 长弧同 t 结果（判别成立的前提）"
    );
}
