use super::*;

// ---- 阅读页排模式（page_mode）状态层：只存状态 + 通知，渲染分派/锚点恢复未接 -----
// （状态断言复用既有 `minimal_viewer`：不触碰 pdfium 的 1 页最小 PdfViewer）

/// 默认 Continuous；`set_page_mode` 双态可换；重设同值幂等（不抖动）。
#[gpui::test]
async fn page_mode_defaults_continuous_and_setter_changes(cx: &mut TestAppContext) {
    let viewer = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    let mode = cx.update(|app| viewer.read(app).page_mode());
    assert_eq!(mode, PageMode::Continuous, "默认页排模式应为连续滚动");
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    let mode = cx.update(|app| viewer.read(app).page_mode());
    assert_eq!(
        mode,
        PageMode::Facing,
        "set_page_mode(Facing) 后应为双页对开"
    );
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    let mode = cx.update(|app| viewer.read(app).page_mode());
    assert_eq!(
        mode,
        PageMode::Facing,
        "重复 set_page_mode(Facing) 幂等不变"
    );
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_page_mode(PageMode::Continuous, cx));
    });
    let mode = cx.update(|app| viewer.read(app).page_mode());
    assert_eq!(
        mode,
        PageMode::Continuous,
        "set_page_mode(Continuous) 后应回连续"
    );
}

/// page_mode 与网格总览正交：进入网格（grid_mode=true）与退出网格（grid_mode=false）
/// 都保留 page_mode——读写网格不清阅读页排模式。
#[gpui::test]
async fn page_mode_survives_grid_toggle(cx: &mut TestAppContext) {
    let viewer = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_grid_mode(true, cx));
    });
    let (gm, pm) = cx.update(|app| {
        let v = viewer.read(app);
        (v.grid_mode(), v.page_mode())
    });
    assert!(gm, "进入网格后 grid_mode 应为 true");
    assert_eq!(pm, PageMode::Facing, "进入网格不应清 page_mode");
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_grid_mode(false, cx));
    });
    let (gm, pm) = cx.update(|app| {
        let v = viewer.read(app);
        (v.grid_mode(), v.page_mode())
    });
    assert!(!gm, "退出网格后 grid_mode 应为 false");
    assert_eq!(pm, PageMode::Facing, "退出网格仍保留 page_mode");
}

/// 网格总览中直接 set_page_mode → 先退出网格再落新页排模式（网格只是一时总览）。
#[gpui::test]
async fn set_page_mode_from_grid_exits_grid(cx: &mut TestAppContext) {
    let viewer = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_grid_mode(true, cx));
    });
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_page_mode(PageMode::Facing, cx));
    });
    let (gm, pm) = cx.update(|app| {
        let v = viewer.read(app);
        (v.grid_mode(), v.page_mode())
    });
    assert!(!gm, "网格中 set_page_mode 应先退出网格");
    assert_eq!(pm, PageMode::Facing, "退出网格后 page_mode 应落为新模式");
}

/// env `VUICK_PDF_FIT_WIDTH` 解析纯函数（K215：判别锁解析值，勿只靠整链字节对拍）：未设
/// → None（回落 [`config::pdf::FIT_WIDTH`] 默认）；`0` → 强制 contain；其它 → fit-width。
#[test]
fn fit_width_env_parse_pure_values() {
    use std::ffi::OsStr;
    assert_eq!(
        crate::view::fit_width_from_env_value(None),
        None,
        "未设应回落默认"
    );
    assert_eq!(
        crate::view::fit_width_from_env_value(Some(OsStr::new("0"))),
        Some(false),
        "0 强制 contain"
    );
    assert_eq!(
        crate::view::fit_width_from_env_value(Some(OsStr::new("1"))),
        Some(true),
        "1 → fit"
    );
    assert_eq!(
        crate::view::fit_width_from_env_value(Some(OsStr::new("true"))),
        Some(true),
        "true → fit"
    );
    assert_eq!(
        crate::view::fit_width_from_env_value(Some(OsStr::new("anything"))),
        Some(true),
        "非 0 任意值 → fit"
    );
}

/// R4 判别（view 层，K201）：Facing `cell_w = cap_w`（fit-width 默认）且**恰满内容宽**
/// （spread = 2·cap_w + h_gap）——contain 高度限幅（`min(cap, vh·min_ar)`）在此宽视口会
/// 给 494.3 ≠ 729.5，撤掉 fit-width = 红。合成 viewer（worker=None）+ 宽视口 1500×700
/// （判别域：cap_w < contain fit_w）。
#[gpui::test]
async fn fit_width_facing_spread_fills_width(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    // 宽视口 1500×700：content_w = 1460、cap_w = (1460−PAGED_GAP_X)/2 = 729.5；
    // contain fit_w = 700×0.70614 ≈ 494.3 < cap_w → 判别域（fit 与 contain 分道）。
    cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(700.)));
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_page_mode(PageMode::Facing, cx);
        });
    });
    for _ in 0..10 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (w0, w1, spread, pad) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = std::sync::Arc::clone(
            v.paged_layout_cell
                .borrow()
                .as_ref()
                .expect("Facing 应有快照"),
        );
        (
            l.cell_w_per_row[0],
            l.cell_w_per_row[1],
            l.spread_max,
            l.left_pad_per_row[0],
        )
    });
    let cap_w = (1460.0 - PAGED_GAP_X) / 2.0; // 729.5
    assert!(
        (w0 - cap_w).abs() < 0.05,
        "Facing cell_w 应 = cap_w={cap_w}（fit-width），实况 {w0}"
    );
    assert!((w1 - cap_w).abs() < 0.05, "ragged 行页宽同满行 cap_w");
    assert!(
        (spread - (2.0 * cap_w + PAGED_GAP_X)).abs() < 0.05,
        "spread 应恰满内容宽（2·cap_w+gap={}），实况 {spread}",
        2.0 * cap_w + PAGED_GAP_X
    );
    assert!(pad.abs() < 1e-3, "满内容宽无左留白，实况左 pad {pad}");
}
