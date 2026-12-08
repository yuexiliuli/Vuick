
use super::*;
use crate::pdf::parser::grid_bucket_width;
use crate::pdf::test_util;
use gpui::AppContext as _;
use gpui::Entity;
use gpui::TestAppContext;
use gpui::VisualTestContext;
use std::cell::RefCell;
use std::rc::Rc;
mod grid_select;
mod grid_switch;
mod grid_view;
mod page_mode;
mod paged;
mod seam;
mod storm;
mod text;
mod timings;
mod zoom_fog;
mod zoomstable;

// 模式切换轻过渡覆盖层测试见 tests.rs 本文件的 D-switch 判别式（switch_* 前缀）。

/// 纯逻辑复现 minimal `PdfViewer`（**不触碰 pdfium**：不走 [`Self::new`]，无真实 PDF）。
/// 只喂一页占位 dims + 初始滚动偏移，验证 `adjust_zoom` 的四件事：
/// 1) 一档 = `1 + ZOOM_STEP`；2) 上下钳到 [`ZOOM_MIN`] / [`ZOOM_MAX`]（config::pdf 区间）；
/// 3) 缩放后滚动偏移同比重锚（`offset *= new_w / old_w`）；4) delta=0（factor=1）不变换。
#[gpui::test]
async fn ctrl_zoom_clamps_and_reanchors_scroll(cx: &mut TestAppContext) {
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let dims = vec![(612.0, 792.0)];
            let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
            let v = PdfViewer {
                path: "dummy.pdf".into(),
                worker: None,
                doc_id: 0,
                dims: dims.clone(),
                dims_hash: super::dims_fnv_hash(&dims),
                grid_dims_hash: super::dims_fnv_hash(&dims),
                page_layout_dims: Vec::new(),
                pending_rotation: None,
                grid_rotate_pending: None,
                grid_rotate_anim: None,
                page_tops: tops,
                total_height: total,
                slots: Vec::new(),
                pending_thumb: HashMap::new(),
                pending_mid: HashMap::new(),
                mid_lru: VecDeque::new(),
                pending_tiles: HashMap::new(),
                pending_cover: HashMap::new(),
                pending_prefetch_cover: HashMap::new(),
                obs: ObsCounters::new(),
                pending_recolor: None,
                tile_bytes: 0,
                tile_budget_state: None,
                budget_geom_cache: None,
                degrade_frames: HashMap::new(),
                degraded: HashSet::new(),
                tile_budget_cap_override: None,
                tile_pump_running: false,
                last_scroll_y: 0.0,
                scroll_dir: 0,
                scroll_velocity: 0.0,
                prev_fast: false,
                speed_state: SpeedState::Idle,
                nav_gen: 0,
                jump_armed: false,
                jump_target: None,
                last_center_page: None,
                stop_small_frames: 0,
                zoom_armed: false,
                settle_tile_burst: false,
                zoom_idle_frames: 0,
                zoom_epoch: 0,
                scroll: ScrollHandle::new(),
                x_zoom_offset: 0.0,
                last_mouse_focus: None,
                last_ui_scroll: (0.0, 0.0),
                state: ui::AsyncState::idle(),
                bg: None,
                recolor: None,
                recolor_epoch: 0,
                cover_failures: HashMap::new(),
                cover_blacklist: HashSet::new(),
                gpu_recolor: crate::recolor::gpu_recolor_gate(),
                pending_drops: Vec::new(),
                outlines: Vec::new(),
                focus_handle: cx.focus_handle(),
                text_pages: HashMap::new(),
                text_lru: VecDeque::new(),
                pending_text: HashMap::new(),
                image_pages: HashMap::new(),
                image_lru: VecDeque::new(),
                pending_images: HashMap::new(),
                selected_image: None,
                sel_anchor: None,
                sel_active: None,
                selecting: false,
                search_query: String::new(),
                search_matches: Vec::new(),
                search_truncated: false,
                search_active: 0,
                search_pending: None,
                search_pending_seq: 0,
                search_seq: 0,
                zoom: 1.0,
                base_w: PAGE_WIDTH,
                doc_min_ar: 1.0,
                scale_factor: 1.0,
                window_sig: None,
                window_settled: false,
                reload_anchor: None,
                restore_anchor: None,
                restore_pending: None,
                last_modify_error: None,
                last_extract_success: None,
                sel_card: None,
                pending_annots: Vec::new(),
                undo_stack: VecDeque::new(),
                pending_page_ops: 0,
                next_annot_id: 0,
                focused_annot: None,
                panning: false,
                pan_origin: gpui::point(px(0.), px(0.)),
                pan_offset0: gpui::point(px(0.), px(0.)),
                grid_mode: false,
                page_mode: PageMode::Continuous,
                facing_anchor_col: 0,
                grid_zoom: 1.0,
                last_grid_viewport_w: 0.0,
                grid_scroll: ScrollHandle::new(),
                grid_thumbs: HashMap::new(),
                pending_grid: HashMap::new(),
                grid_storm: false,
                grid_storm_idle_frames: 0,
                grid_scroll_dir: 0,
                grid_storm_last_center: None,
                grid_gen: 0,
                grid_bytes: 0,
                grid_prewarm_pushed: None,
                grid_pending_entry_page: None,
                grid_entry_reading: None,
                grid_selected: HashSet::new(),
                grid_anchor: None,
                grid_press: None,
                grid_drag: None,
                grid_layout_cell: std::cell::RefCell::new(None),
                grid_layout_cache: std::cell::RefCell::new(None),
                paged_layout_cell: std::cell::RefCell::new(None),
                paged_fingerprint: None,
                grid_hold_on_reload: false,
                // 模式切换轻过渡覆盖层：初始无会话（直切）。
                switch_overlay: None,
            };
            // 先滚到文档中段（纵向负偏移），作为缩放重锚的基准。⚠️ 须落在新布局
            // max_offset 内（600 < 放大一档后的 `total_new−viewport` ≈ 1249）——越界
            // 起点的 B 场景由 #2 clamp 处理（见 lib.rs `zoom_bottom_clamp_*` 专测），
            // 这里锁的是「锚点页重锚分毫不差」的 Z1 公式（clamp 后公式不再可见）。
            v.scroll.set_offset(gpui::point(px(-40.0), px(-600.0)));
            assert!(
                (v.total_height - total).abs() < 1e-3,
                "build 完 total_height"
            );
            v
        })
    });

    // 一档放大：zoom / 整列高按 1+ZOOM_STEP 走，滚动偏移**锚点页重锚**（Z1：y 按
    // 锚点页 K 页顶线性缩放 + 页内相对偏移同比；常量区 PAGE_PAD/GAP 不随缩放乘因子——
    // 旧实现整段 ×ratio 对 K≥1 有按页累计漂移，深页跳 2-3 行高）。
    cx.update(|app| {
        viewer.update(app, |v, cx| {
            let w0 = v.page_width();
            let x0 = v.scroll.offset().x.as_f32();
            let y0 = v.scroll.offset().y.as_f32();
            let sy0 = -y0; // 滚动内容位置（≥0）
            let tops0 = v.page_tops.clone();
            let total0 = v.total_height;
            v.adjust_zoom(pan_zoom::zoom_factor(1.0, ZOOM_STEP), cx);
            let ratio = v.page_width() / w0;
            assert!((v.zoom - 1.12).abs() < 1e-6, "1 档放大 zoom={}", v.zoom);
            let k = first_visible_page(&v.dims, &tops0, w0, sy0);
            let want_sy = v.page_tops[k] + (sy0 - tops0[k]) * ratio;
            assert!(
                (v.scroll.offset().x.as_f32() - x0 * ratio).abs() < 1e-3
                    && (v.scroll.offset().y.as_f32() + want_sy).abs() < 1e-2,
                "放大应锚点页重锚（Z1）：x0={x0} x={} y0={y0} y={} want_y={}",
                v.scroll.offset().x.as_f32(),
                v.scroll.offset().y.as_f32(),
                -want_sy
            );
            assert!(v.total_height > total0, "整列高随放大增大");
        })
    });

    // delta=0（factor=1）：缩放不变、不重锚
    cx.update(|app| {
        viewer.update(app, |v, cx| {
            let x_before = v.scroll.offset().x.as_f32();
            let y_before = v.scroll.offset().y.as_f32();
            v.adjust_zoom(1.0, cx);
            assert!((v.zoom - 1.12).abs() < 1e-6, "delta=0 缩放不变");
            assert_eq!(v.scroll.offset().x.as_f32(), x_before, "delta=0 不重锚 x");
            assert_eq!(v.scroll.offset().y.as_f32(), y_before, "delta=0 不重锚 y");
        })
    });

    // 反复放大 → 钳到上限
    for _ in 0..200 {
        cx.update(|app| {
            viewer.update(app, |v, cx| {
                v.adjust_zoom(pan_zoom::zoom_factor(1.0, ZOOM_STEP), cx);
            })
        });
    }
    assert_eq!(
        cx.update(|app| viewer.read(app).zoom),
        ZOOM_MAX,
        "放大到上限"
    );
    // 反复缩小 → 钳到下限
    for _ in 0..200 {
        cx.update(|app| {
            viewer.update(app, |v, cx| {
                v.adjust_zoom(pan_zoom::zoom_factor(-1.0, ZOOM_STEP), cx);
            })
        });
    }
    assert_eq!(
        cx.update(|app| viewer.read(app).zoom),
        ZOOM_MIN,
        "缩小到下限"
    );
}

/// 最小 pdf viewer（不触碰 pdfium / 无 worker）：1 页占位 dims + 一页槽，供
/// `collect_*` 结果守卫与 `plan_tiles_in_window` 纯状态机断言。
fn minimal_viewer(cx: &mut gpui::Context<PdfViewer>) -> PdfViewer {
    let dims = vec![(612.0, 792.0)];
    let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
    PdfViewer {
        path: "dummy.pdf".into(),
        worker: None,
        doc_id: 0,
        dims: dims.clone(),
        dims_hash: super::dims_fnv_hash(&dims),
        grid_dims_hash: super::dims_fnv_hash(&dims),
        page_layout_dims: Vec::new(),
        pending_rotation: None,
        grid_rotate_pending: None,
        grid_rotate_anim: None,
        page_tops: tops,
        total_height: total,
        slots: vec![Slot::default()],
        pending_thumb: HashMap::new(),
        pending_mid: HashMap::new(),
        mid_lru: VecDeque::new(),
        pending_tiles: HashMap::new(),
        pending_cover: HashMap::new(),
        pending_prefetch_cover: HashMap::new(),
        obs: ObsCounters::new(),
        pending_recolor: None,
        tile_bytes: 0,
        tile_budget_state: None,
        budget_geom_cache: None,
        degrade_frames: HashMap::new(),
        degraded: HashSet::new(),
        tile_budget_cap_override: None,
        tile_pump_running: false,
        last_scroll_y: 0.0,
        scroll_dir: 0,
        scroll_velocity: 0.0,
        prev_fast: false,
        speed_state: SpeedState::Idle,
        nav_gen: 0,
        jump_armed: false,
        jump_target: None,
        last_center_page: None,
        stop_small_frames: 0,
        zoom_armed: false,
        settle_tile_burst: false,
        zoom_idle_frames: 0,
        zoom_epoch: 0,
        scroll: ScrollHandle::new(),
        x_zoom_offset: 0.0,
        last_mouse_focus: None,
        last_ui_scroll: (0.0, 0.0),
        state: ui::AsyncState::idle(),
        bg: None,
        recolor: None,
        recolor_epoch: 0,
        cover_failures: HashMap::new(),
        cover_blacklist: HashSet::new(),
        gpu_recolor: false,
        pending_drops: Vec::new(),
        outlines: Vec::new(),
        focus_handle: cx.focus_handle(),
        text_pages: HashMap::new(),
        text_lru: VecDeque::new(),
        pending_text: HashMap::new(),
        image_pages: HashMap::new(),
        image_lru: VecDeque::new(),
        pending_images: HashMap::new(),
        selected_image: None,
        sel_anchor: None,
        sel_active: None,
        selecting: false,
        search_query: String::new(),
        search_matches: Vec::new(),
        search_truncated: false,
        search_active: 0,
        search_pending: None,
        search_pending_seq: 0,
        search_seq: 0,
        zoom: 1.0,
        base_w: PAGE_WIDTH,
        doc_min_ar: 1.0,
        scale_factor: 1.0,
        window_sig: None,
        window_settled: false,
        reload_anchor: None,
        restore_anchor: None,
        restore_pending: None,
        last_modify_error: None,
        last_extract_success: None,
        sel_card: None,
        pending_annots: Vec::new(),
        undo_stack: VecDeque::new(),
        pending_page_ops: 0,
        next_annot_id: 0,
        focused_annot: None,
        panning: false,
        pan_origin: gpui::point(px(0.), px(0.)),
        pan_offset0: gpui::point(px(0.), px(0.)),
        grid_mode: false,
        page_mode: PageMode::Continuous,
        facing_anchor_col: 0,
        grid_zoom: 1.0,
        last_grid_viewport_w: 0.0,
        grid_scroll: ScrollHandle::new(),
        grid_thumbs: HashMap::new(),
        pending_grid: HashMap::new(),
        grid_storm: false,
        grid_storm_idle_frames: 0,
        grid_scroll_dir: 0,
        grid_storm_last_center: None,
        grid_gen: 0,
        grid_bytes: 0,
        grid_prewarm_pushed: None,
        grid_pending_entry_page: None,
        grid_entry_reading: None,
        grid_selected: HashSet::new(),
        grid_anchor: None,
        grid_press: None,
        grid_drag: None,
        grid_layout_cell: std::cell::RefCell::new(None),
        grid_layout_cache: std::cell::RefCell::new(None),
        paged_layout_cell: std::cell::RefCell::new(None),
        paged_fingerprint: None,
        grid_hold_on_reload: false,
        // 模式切换轻过渡覆盖层：初始无会话（直切）。
        switch_overlay: None,
    }
}

/// 构造 N 页的最小 viewer（复用 `minimal_viewer` 后替换布局/槽位）：纯逻辑
/// （L1/L3 走廊/大跳等）测试的几何基座，无 worker / 无 pdfium。
fn multi_page_viewer(cx: &mut gpui::Context<PdfViewer>, n: usize) -> PdfViewer {
    let mut v = minimal_viewer(cx);
    let dims = vec![(612.0, 792.0); n.max(1)];
    let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
        v.dims = dims;
        v.dims_hash = super::dims_fnv_hash(&v.dims);
        // 网格 dims 哈希同理（page_layout_dims 空 → `grid_layout_dims()` == dims）。
        v.grid_dims_hash = super::dims_fnv_hash(&v.dims);
    v.page_tops = tops;
    v.total_height = total;
    v.slots = vec![Slot::default(); n.max(1)];
    v.scroll_dir = 0;
    v
}

// ---- 网格视图（Grid，wave3）集成测试：真实 PDF 夹具（多页）+ pdfium worker ----

/// 网格测试的窗口宿主：整窗渲染一个 PdfViewer（同「瓦片管线端到端」测试的 PageProbe 姿势）。
struct GridHost {
    pdf: Entity<PdfViewer>,
}

impl Render for GridHost {
    fn render(&mut self, _w: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.pdf.clone())
    }
}

/// 网格测试公共开窗 + 等待加载（含 pdfium 串行锁守卫约定由调用方先取）。
/// 随后进入网格并渲染足够帧使 `grid_last_range`/`grid_last_drawn` 探针落地。
fn enter_grid(holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>, cx: &mut VisualTestContext) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.set_grid_mode(true, cx);
        });
    });
    // **不再推进假时钟推过渡/动画收尾**（2026-11-30 Folio 重构回退）：body 恒渲染（不透明
    // 覆盖层盖住单影），进网格后网格卡照常在 DOM 物化、缩略图由调度按测试时钟自然落位；
    // 若推进 ≥320ms 会把网格 idle「低清铺满 → 全清升级」在 warmup 内提前完成 → 低清首屏/
    // 风暴/滚动类测试观测不到低清档（批G1 判别红）。
    // 网格 mode 切换后需真实渲染帧（render 内布 `grid_last_*` 探针）；refresh 无条件
    // 要求重绘 + run_until_parked 推进虚拟帧（对齐既有静态帧驱动姿势）。
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
}

/// 进入网格后，按「渲染同口径」（网格滚动容器真实 bounds + 同套常量/纯函数）手算
/// 期望物化区间与卡数，供断言对表（期望源自真实几何推导，K177）。
fn expected_grid_band(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    offset: f32,
) -> ((usize, usize), usize, usize) {
    let (vw, vh, dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        (
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            v.dims.clone(),
        )
    });
    let layout = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, vw);
    let band = grid_visible_range(&layout, offset, vh).expect("网格首屏应存在可见带");
    let count = band.1 - band.0 + 1;
    (band, count, dims.len())
}

/// 进入网格后按「渲染同口径」手算**淘汰保活窗**区间（`grid_keep_range`，带外再容
/// [`GRID_KEEP_ROWS`] 行）：供滚动回归断言「保留窗内可持有 / 超保持窗逐出」对表
/// （期望源自真实几何推导，K177）。
fn expected_grid_keep(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    offset: f32,
) -> ((usize, usize), usize) {
    let (vw, vh, dims) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        (
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            v.dims.clone(),
        )
    });
    let layout = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, vw);
    let keep = grid_keep_range(&layout, offset, vh).expect("网格首屏应存在保留窗");
    (keep, keep.1 - keep.0 + 1)
}

/// 向网格卡派发一次**真实双击**（第一击 `click_count=1` + 第二击 `click_count=2`）：
/// 还原 gpui 双击序列——第一击先执行「单击选中」、第二击才「退出网格 + 跳页」（见
/// `grid_click_commit` 的点击计数分发；与文件管理器「先选定再打开」一致）。
/// `simulate_click` 恒为 click_count=1，无法覆盖双击。
fn simulate_grid_double_click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    for count in [1usize, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::default(),
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::default(),
            click_count: count,
        });
    }
}

/// Ctrl+滚轮缩放事件构造（同 lib.rs `zoom_wheel`，供网格交互分支测试派发真实事件）：
/// vertical pixel delta，向上 >0 放大、向下 <0 缩小；`control` 控制修饰键。gpui 测试
/// 平台经 `simulate_event` 可派发带修饰键的**真实** `ScrollWheelEvent`（同单列
/// `pdf_ctrl_wheel_zooms_in_out` 与 markdown_wysiwyg 姿势）。
fn grid_zoom_wheel(control: bool, delta_y: f32) -> gpui::ScrollWheelEvent {
    gpui::ScrollWheelEvent {
        position: gpui::point(gpui::px(400.), gpui::px(450.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
        modifiers: gpui::Modifiers {
            control,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 推进假时钟 `ms` 并强制 `frames` 帧泵（headless「refresh 排的帧有时不跑」→ 循环兜底，
/// 保证 Path-K 滑动过渡的 per-frame pump 至少真跑一帧，时序稳定可观测）。
fn advance_pump(cx: &mut VisualTestContext, ms: u64, frames: usize) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    for _ in 0..frames {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
}

/// 泵帧直到 `cond(&v)` 为 true（Path-K 每帧 pump 的确定性驱动；headless 帧延迟执行 →
/// 「读→refresh→park」循环兜底，超 `max` 帧 panic）。
fn pump_until(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    max: usize,
    mut cond: impl FnMut(&PdfViewer) -> bool,
) {
    for _ in 0..max {
        let ok = cx.update(|_w, cx| cond(holder.borrow().as_ref().unwrap().read(cx)));
        if ok {
            return;
        }
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    panic!("pump_until：{max} 帧内条件未成立");
}

/// 泵帧直到 `sample(&v)` 返回 `Some`（观测值捕获版）。
fn pump_until_capture<R>(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    max: usize,
    mut sample: impl FnMut(&PdfViewer) -> Option<R>,
) -> R {
    for _ in 0..max {
        if let Some(r) = cx.update(|_w, cx| sample(holder.borrow().as_ref().unwrap().read(cx))) {
            return r;
        }
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    panic!("pump_until_capture：{max} 帧内观测未成立");
}

// ---- 分页页排（page_mode = Facing，非网格）渲染集成测试 ----

/// 分页测试夹具：构造不触碰 pdfium 的**已加载**多页 PdfViewer（worker=None），
/// dims/slots 按传入页数铺齐（`minimal_viewer` 同姿态，仅补多页槽）。
fn paged_viewer(cx: &mut gpui::Context<PdfViewer>, dims: Vec<(f32, f32)>) -> PdfViewer {
    let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
    let mut v = minimal_viewer(cx);
        v.dims = dims.clone();
        // dims 直接赋值（不走 apply_loaded）：同步 dims_hash，防后续 ensure 指纹用 stale 哈希。
        v.dims_hash = super::dims_fnv_hash(&v.dims);
        // 网格 dims 哈希同理（page_layout_dims 空 → `grid_layout_dims()` == dims）。
        v.grid_dims_hash = super::dims_fnv_hash(&v.dims);
    // contain-fit 缓存字段同步设（测试建 viewer 不走 apply_loaded，漏设会 stale）。
    v.doc_min_ar = min_ar(&dims);
    v.page_tops = tops;
    v.total_height = total;
    v.slots = (0..dims.len()).map(|_| Slot::default()).collect();
    v
}

/// 分页测试的窗口宿主：整窗渲染一个 PdfViewer（无 pdfium，打开即已加载）。
struct PagedHost {
    pdf: Entity<PdfViewer>,
}

impl Render for PagedHost {
    fn render(&mut self, _w: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.pdf.clone())
    }
}

/// 分页测试公共开窗（页数参数化）：`dims` 传入页尺寸集，整窗 `PagedHost` 宿主 +
/// 真实容器 ≈1000×700（K185：注入真实宿主结构，scroll.bounds() 为真实视口）。
fn open_paged_host_pages<'a>(
    cx: &'a mut TestAppContext,
    dims: Vec<(f32, f32)>,
) -> (
    Rc<RefCell<Option<Entity<PdfViewer>>>>,
    &'a mut VisualTestContext,
) {
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| paged_viewer(cx, dims));
        *holder.borrow_mut() = Some(pdf.clone());
        PagedHost { pdf }
    });
    vcx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    for _ in 0..6 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    (holder, vcx)
}

/// 分页测试公共开窗：3 页 A4（793×1123 pt，与 layout.rs paged 手算同口径）。
fn open_paged_host<'a>(
    cx: &'a mut TestAppContext,
) -> (
    Rc<RefCell<Option<Entity<PdfViewer>>>>,
    &'a mut VisualTestContext,
) {
    open_paged_host_pages(cx, vec![(793.0, 1123.0); 3])
}

// ---- T2：分页深跳落点封面窗「行界收窄」（paged_jump_cover_window，buf_rows=0）----
// `maybe_dispatch_jump_covers` 分页分支的纯几何映射（K177 口径）：buf_rows=0 = 仅当前
// 可见行（目标行 2 列 ≈ 2 页）；半行压两行 ≤4 页不缩水下可见页；滚动在途/算不出可见行
// → 退化为目标页所在行页区间。夹具：200 页 A4 双列 → rows=100、行 r 页区间 [2r, 2r+1]
// （row_page_start[r]=2r），无尾半行。

fn paged_jump_window_fixture() -> PagedLayout {
    paged_layout(
        &[(793.0, 1123.0); 200],
        1000.0,
        700.0,
        2,
        PAGED_GAP_X,
        PAGED_GAP_Y,
        PAGE_PAD_X,
        true,
    )
}

/// 分页期望（K177）：真实阅读视口 + 同套常量/纯函数手算显示矩形。
/// 口径统一到 [`expected_display_rect`]（水平按视口重算居中，任意 zoom 正确）；
/// zoom=1 时与旧 `cell_rect(i) × zoom` 代数恒等，既有 zoom=1 断言值不变。
fn expected_paged_cell(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    cols: usize,
    page: usize,
) -> Option<(f32, f32, f32, f32)> {
    expected_display_rect(holder, cx, cols, page)
}

// ---- 分页页拍交互片（R3-R6）：连续自由滚动 / scroll_to_page / 命中 / 几何 ----

/// 当前分页滚动位：内容顶 = `−scroll.offset().y`（显示 px，≥0）。
fn paged_content_top(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> f32 {
    cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        f32::from(-v.scroll.offset().y)
    })
}

/// 分页窗口坐标：内容 `(cx, cy)`（显示 px）→ 窗口坐标（滚动容器原点 + 内容位 + 偏移 0）。
fn paged_window_pos(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    cx_: f32,
    cy: f32,
) -> gpui::Point<gpui::Pixels> {
    let (bl, bt) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.scroll.bounds();
        (b.left().as_f32(), b.top().as_f32())
    });
    gpui::point(px(bl + cx_), px(bt + cy))
}

// ---- R7：分页精确锚 / 阅读进度往返 / WindowSig 分页维度（S6 收口片） ----

/// 取分页 viewer 当前 zoom=1 布局快照（zoom=1 口径，与 render 同源）；返回 `Arc`（O(1)
/// 快照直取，页排布局重建时只换 Arc、内容不可变）。
fn paged_fit_layout(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> std::sync::Arc<PagedLayout> {
    cx.update(|_w, cx| {
        std::sync::Arc::clone(
            holder.borrow().as_ref().unwrap().read(cx)
                .paged_layout_cell
                .borrow()
                .as_ref()
                .expect("分页快照应存在"),
        )
    })
}

// ---- 显示矩形单一真源（R1 paged_display_rect）+ 缩小居 / 不露邻页（bug1/bug2） ----

/// 分页显示矩形期望（K177 手算，**独立重算**布局 → 按视口水平居中、垂直 ×zoom）：
/// 与生产 `paged_display_rect` 同公式，但从 `paged_layout(dims, viewport)` 独立推导，
/// 用于封口「渲染卡/命中确用居中几何」（zoom≠1 时旧的 `cell_rect×zoom` 已不成立）。
fn expected_display_rect(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    cols: usize,
    page: usize,
) -> Option<(f32, f32, f32, f32)> {
    let (vw, vh, dims, zoom) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.scroll.bounds();
        (
            f32::from(b.size.width),
            f32::from(b.size.height),
            v.dims.clone(),
            v.zoom.max(0.01),
        )
    });
    let l = paged_layout(
        &dims,
        vw,
        vh,
        cols,
        PAGED_GAP_X,
        PAGED_GAP_Y,
        PAGE_PAD_X,
        fit_width_enabled(),
    );
    let r = l.cell_rect(page)?;
    let cw = r.w * zoom;
    let ch = r.h * zoom;
    let cols_f = cols as f32;
    let gap = PAGED_GAP_X * zoom;
    let spread = cols_f * cw + (cols_f - 1.0) * gap;
    let left_pad = ((vw - spread) / 2.0).max(0.0);
    let c = (page % cols) as f32;
    Some((left_pad + c * (cw + gap), r.y * zoom, cw, ch))
}

/// 卡 `page` 的**内容坐标**矩形 `(x, y, w, h)`（= 窗口 debug_bounds 减滚动容器原点再减
/// 滚动偏移），与 `expected_display_rect`（内容坐标）同口径可直接对表。
fn paged_card_content_rect(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    page: usize,
) -> Option<(f32, f32, f32, f32)> {
    let id: &'static str = match page {
        0 => "pdf-page-0",
        1 => "pdf-page-1",
        2 => "pdf-page-2",
        _ => return None,
    };
    let b = cx.debug_bounds(id)?;
    let (sl, st, offx, offy) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let sb = v.scroll.bounds();
        (
            sb.left().as_f32(),
            sb.top().as_f32(),
            f32::from(v.scroll.offset().x),
            f32::from(v.scroll.offset().y),
        )
    });
    Some((
        b.left().as_f32() - sl - offx,
        b.top().as_f32() - st - offy,
        b.size.width.as_f32(),
        b.size.height.as_f32(),
    ))
}

// ---- 网格低清快速档（本线）：快滚风暴期钳低栅格宽、停滚升级全清 ----

/// 网格当前全清/低清双档分桶（与调度/collect 同口径派生）：全清桶 = 既有 view 侧口径
/// `grid_bucket_width(卡宽)`（scale-blind）；低清桶 = `grid_bucket_width(quick_card)`，
/// `quick_card = grid_quick_target_px(卡宽×scale) / scale`（传 worker 的卡宽）。
/// 低清退化（卡宽病态过小）时两值相等（测试可据此跳过「低清残留」类断言）。
fn grid_test_buckets(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> (u32, u32) {
    cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card = v.grid_card_width();
        let scale = v.scale_factor.max(1.0);
        (
            grid_bucket_width(card),
            grid_bucket_width(grid_quick_target_px(card * scale) / scale),
        )
    })
}

/// 网格快滚风暴序列（K185 真实宿主，不 mock 简化）：从当前位起**每帧**把 `grid_scroll`
/// 前进 3 行带（相邻帧偏移差 ≥[`GRID_STORM_CHANGE_PX`] ⇒ 必入风暴态）、共 `frames` 帧，
/// 帧间 advance_clock + refresh 推进渲染。返回最后一帧的 `(滚动偏移, 带区间)`；夹具
/// 行数不足时提前返回当前位（调用方自行判定）。
fn storm_scroll_frames(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    frames: usize,
) -> (f32, (usize, usize)) {
    let offsets: Vec<f32> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let mut out = Vec::new();
        for k in 0..frames {
            let r = 1 + 3 * k;
            if r < l.rows {
                out.push(l.row_top[r]);
            }
        }
        out
    });
    let mut last = (
        f32::from(-cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .grid_scroll
                .offset()
                .y
        })),
        (0usize, 0usize),
    );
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
        last = (
            off,
            cx.update(|_w, cx| {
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
            }),
        );
    }
    last
}

/// 停滚后「可见行（first_visible_grid_row 直接行区间，K138 锁真实对位量）全具缩略图」
/// 是否成立（低清算纹理即满足；`contains_key` 口径同 DIAG）。
fn grid_visible_all_textured(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
) -> bool {
    cx.update(|_w, cx| {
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
        match l.first_visible_grid_row(off, b.size.height.as_f32()) {
            None => true,
            Some((r0, r1)) => {
                let s = l.row_page_start[r0];
                let e = l.row_page_start[r1 + 1].saturating_sub(1);
                (s..=e).all(|p| v.grid_thumbs.contains_key(&p))
            }
        }
    })
}

/// 泵网格帧：`advance_clock(16ms)+refresh+park+2ms sleep` × `frames` 轮——让调度/worker
/// 结果落地（网格结果回收、带宽预熟推进、idle 升级），测试里「滚动落点停稳」的统一姿势。
fn pump_grid_frames(cx: &mut VisualTestContext, frames: usize) {
    for _ in 0..frames {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

// ---- 长文档（pdf测试长.pdf）快滚延迟取证探针（只读取证，禁当回归，本线重订） ----
// 本批把「整本驻留预算盖不住（256MB 满档装不下 → LRU 逐出远端，新入带重栅）」固定为
// **带宽模型**根治：预熟只做以视口为中心的近+中带（固定几十 MB 有界常驻），不再整本
// 淡扫，LRU 滑动窗/永不完成负资产消失。诊断回答「带宽模型下落图延迟来源」：①窗口外
// 首曝仍按需重栅（物理吞吐）还是 ②带宽滚动重定心的缓存命中率（滚回命中率）。
// 口径：进网格 → 带宽预熟（计时 + 完成度）→ 快滚逐帧采样 unloaded/hits → 停滚结算
// 帧数/墙钟 → worker grid_cache_buckets 前后对比判窗口被逐出。缺长夹具 SKIP（K66 路径口径）。

/// 按**显式路径**开网格宿主（`open_grid_host_fixture` 只认注册夹具；长文档路径不在
/// `test_pdf_paths` 内，本探针单建，同构复制其开窗+等加载+进网格姿势）。
fn open_grid_host_path<'a>(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &'a mut TestAppContext,
    pdf_path: std::path::PathBuf,
) -> (gpui::Entity<GridHost>, &'a mut VisualTestContext) {
    let (root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        GridHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        vcx.run_until_parked();
        loaded = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(holder, vcx);
    (root, vcx)
}

// ---- wave6：网格拖拽重组——交互集成（真实鼠标事件驱动）----

/// 等待模型条件成立（最多 600 帧；加载/重排后的 reload 均以 `is_loaded` + dims 收敛）。
fn wait_grid_until(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    mut cond: impl FnMut(&PdfViewer) -> bool,
) {
    for _ in 0..600 {
        if cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            cond(v)
        }) {
            return;
        }
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    panic!("等待 600 帧内模型条件未满足（重排未落地？）");
}

/// 网格拖拽测试公共开窗：`GridHost` 整窗渲染 + 等待加载 + 进网格。
fn open_grid_host<'a>(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &'a mut TestAppContext,
) -> (gpui::Entity<GridHost>, &'a mut VisualTestContext) {
    open_grid_host_fixture(holder, cx, 1)
}

/// 按夹具索引开网格宿主（wave8 seam 测试用 `fixture_idx=0` 的文本型 pdf测试.pdf 控探针
/// 渲染成本；拖拽测试仍默认索引 1 的长文多页）。其余与 `open_grid_host` 完全同构。
fn open_grid_host_fixture<'a>(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &'a mut TestAppContext,
    fixture_idx: usize,
) -> (gpui::Entity<GridHost>, &'a mut VisualTestContext) {
    let pdf_path = test_util::test_pdf_paths()[fixture_idx].clone();
    let (root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        GridHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        vcx.run_until_parked();
        loaded = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    enter_grid(holder, vcx);
    (root, vcx)
}

/// 阅读态（非网格）真实夹具开窗 + 等加载（`open_grid_host_fixture` 进网格；本 helper
/// 停在阅读连续态，供旋转/命中类单列测试用；`scroll.bounds()` 需真实渲染帧落位，故
/// 与 `enter_grid` 同款 refresh 驱动静态帧）。
fn open_reading_fixture<'a>(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &'a mut TestAppContext,
    fixture_idx: usize,
) -> (gpui::Entity<GridHost>, &'a mut VisualTestContext) {
    let pdf_path = test_util::test_pdf_paths()[fixture_idx].clone();
    let (root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(pdf_path.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        GridHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..600 {
        vcx.run_until_parked();
        loaded = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if loaded {
            break;
        }
    }
    assert!(loaded, "PDF 应加载完成");
    for _ in 0..5 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    (root, vcx)
}

// ---- wave8：网格工具栏页操作 seam——「确认框 / 文件选择之后」的可测锚点 ----
// 按钮 handler 只做「确认/弹框 → 调 seam」的接线（headless 无法真机弹对话框/文件框），
// 故行为断言全部落在 `grid_apply_*` seam 上（此层已含真实 view 状态副作用：保持网格、
// 清选中、页操作异步链路），与 wave7 的 fixture/oracle 姿势一致（K177：期望值先演算）。

/// 页操作 seam 异步链路等待：带时钟前进 + 真实睡眠（页操作后台 round-trip 与新镜象
/// `open_from_bytes` 解析在后台执行器，快循环连抽空帧会错过完成窗口——对齐既有
/// thumb-wait 的 advance_clock + sleep 姿势）。
fn wait_seam_until(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    mut cond: impl FnMut(&PdfViewer) -> bool,
) {
    for _ in 0..800 {
        if cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            cond(v)
        }) {
            return;
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("等待 800 轮内模型条件未满足（页操作/重载未落地？）");
}

/// 渲染第 `page` 页（scale=1.0 全密度）并返回 (宽, 高, FNV-1a 内容哈希)——内容 oracle，
/// 与 pdf_core `render_page_probe` 同口径。页操作成功重载后 viewer 的 worker/doc 已被
/// `open_from_bytes` **替换**（新 doc 新句柄）→ 调用方须在 op 完成后重读 `v.worker`/
/// `v.doc_id` 再探（K37：效果断言须落在重载后的真实文档上）。
fn page_probe(worker: &PdfWorker, doc_id: DocId, page: usize) -> (u32, u32, u64) {
    let rx = worker.request_render(doc_id, RenderRequest { page, scale: 1.0 }, 0, 0);
    let r = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("应收到渲染结果")
        .expect("渲染应成功");
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &r.bgra {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (r.width, r.height, h)
}

/// 对当前 viewer 的 worker/doc 探一页渲染哈希。
fn live_page_probe(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    page: usize,
) -> (u32, u32, u64) {
    let (worker, doc_id) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.worker.clone(), v.doc_id)
    });
    page_probe(&worker.expect("文档已加载应有 worker"), doc_id, page)
}

/// 网格工具栏 seam 测试的临时输出路径（pid + 序号唯一，落系统 temp，勿污染仓库）。
fn grid_tool_output(name: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("vpic-grid-{name}-{}-{seq}.pdf", std::process::id()))
}

/// 连续视图可见页（与 `tests.rs::pdf_visible_pages` 同口径：卡片与视口相交即真正可见页，
/// K138 锁真实对位量；探针专用副本，不打主模块）。
fn storm_visible_pages(v: &PdfViewer, page_width: f32, off_y: f32, viewport_h: f32) -> Vec<usize> {
    v.dims
        .iter()
        .enumerate()
        .filter(|(i, (w, h))| {
            let dh = display_height((*w, *h), page_width);
            let top = v.page_tops[*i];
            top + dh > off_y && top < off_y + viewport_h
        })
        .map(|(i, _)| i)
        .collect()
}

/// 风暴探针一排帧（复用泵网格姿势）：`advance_clock(16ms)+refresh+park+2ms sleep`。
fn storm_pump_frame(vcx: &mut VisualTestContext) {
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    let _ = vcx.refresh();
    vcx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(2));
}

/// 当前 view 调度计数 + 世代 + 速度 + 在途（风暴通过采样）。
fn storm_view_snapshot(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    vcx: &mut VisualTestContext,
) -> (u64, u64, u64, SpeedState, usize) {
    vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.raster_reqs,
            v.obs.prefetch_reqs,
            v.nav_gen,
            v.speed_state,
            v.pending_tiles.len()
                + v.pending_cover.len()
                + v.pending_mid.len()
                + v.pending_thumb.len()
                + v.pending_prefetch_cover.len(),
        )
    })
}

/// 单次风暴通过量测（同步）：`frames` 帧由 `step_px`（>0 = 每帧固定增量，≤0 = 均匀把视口
/// 从当前位推到 `max_off`）推进，期间采样「派发/走廊预取/世代步进/在途」，停滚后结算到
/// 「最终可见页全有内容」。打印 `DIAG_STORM_WASTE|PASS_<label>|{BEGIN,END,END_SETTLE}`。
/// 返回 `(settle_wall_ms, final_vis, consumed, holds_cover, holds_pref, nav_now, zoom_now,
/// r_disp, corridor_disp, nav_bumps, vf_frames)`。
#[allow(clippy::too_many_arguments)]
#[allow(clippy::type_complexity)]
fn run_storm_pass(
    label: &str,
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    vcx: &mut VisualTestContext,
    frames: usize,
    step_px: f32,
    max_off: f32,
) -> (
    f64,
    Vec<usize>,
    usize,
    usize,
    usize,
    u64,
    u64,
    u64,
    u64,
    u64,
    u32,
) {
    eprintln!(
        "DIAG_STORM_WASTE|PASS_{label}|BEGIN frames={frames} step_px={step_px:.0} max_off={max_off:.0}"
    );
    let mut r_disp = 0u64;
    let mut p_disp = 0u64;
    let mut nav_bumps = 0u64;
    let mut max_pending = 0usize;
    let mut n_vf = 0u32;
    let mut n_fast = 0u32;
    let (mut last_r, mut last_p, mut last_nav, _, _) = storm_view_snapshot(holder, vcx);
    for k in 0..frames {
        let off = if step_px > 0.0 {
            ((k + 1) as f32 * step_px).min(max_off)
        } else {
            max_off * (k + 1) as f32 / frames as f32
        };
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(vcx);
        let (r, p, nav, sp, pend) = storm_view_snapshot(holder, vcx);
        r_disp += r - last_r;
        p_disp += p - last_p;
        nav_bumps += nav - last_nav;
        max_pending = max_pending.max(pend);
        match sp {
            SpeedState::VeryFast => n_vf += 1,
            SpeedState::Fast => n_fast += 1,
            _ => {}
        }
        (last_r, last_p, last_nav) = (r, p, nav);
    }
    eprintln!(
        "DIAG_STORM_WASTE|PASS_{label}|END r_disp={r_disp} corridor={p_disp} nav_bumps={nav_bumps} max_pending={max_pending} vf={n_vf} fast={n_fast}/{}",
        frames
    );
    // 停滚结算。
    let t_settle = std::time::Instant::now();
    let mut settle_frames = 0usize;
    let mut settled = false;
    let mut final_vis: Vec<usize> = Vec::new();
    for fi in 0..400usize {
        storm_pump_frame(vcx);
        settle_frames = fi + 1;
        let (ok, vis) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let ok = !vis.is_empty()
                && vis.iter().all(|&p| {
                    v.slots
                        .get(p)
                        .is_some_and(|s| s.cover.is_some() || !s.tiles.is_empty())
                });
            (ok, vis)
        });
        final_vis = vis;
        if ok {
            settled = true;
            break;
        }
    }
    let settle_wall_ms = t_settle.elapsed().as_secs_f64() * 1e3;
    let (consumed, holds_cover, holds_pref, nav_now, zoom_now) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let consumed = final_vis
            .iter()
            .filter(|&&p| {
                v.slots
                    .get(p)
                    .is_some_and(|s| s.cover.is_some() || !s.tiles.is_empty())
            })
            .count();
        let holds_cover = v.slots.iter().filter(|s| s.cover.is_some()).count();
        let holds_pref = v
            .slots
            .iter()
            .filter(|s| s.prefetch_cover.is_some())
            .count();
        (consumed, holds_cover, holds_pref, v.nav_gen, v.zoom_epoch)
    });
    eprintln!(
        "DIAG_STORM_WASTE|PASS_{label}|END_SETTLE frames={settle_frames} wall_ms={settle_wall_ms:.0} settled={settled} final_vis={final_vis:?} consumed={}/{} holds_cover={holds_cover} holds_pref={holds_pref}",
        consumed,
        final_vis.len()
    );
    (
        settle_wall_ms,
        final_vis,
        consumed,
        holds_cover,
        holds_pref,
        nav_now,
        zoom_now,
        r_disp,
        p_disp,
        nav_bumps,
        n_vf,
    )
}

/// 排空在途（含走廊四队列）+ 滚回顶部：风暴通过之间的隔离，保证下一趟从顶、worker 队列干净。
fn storm_drain_and_to_top(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    vcx: &mut VisualTestContext,
) {
    vcx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll.set_offset(gpui::point(px(0.), px(0.)));
        });
    });
    for _ in 0..400 {
        storm_pump_frame(vcx);
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                v.pending_mid.is_empty(),
                v.pending_thumb.is_empty(),
                v.pending_prefetch_cover.is_empty(),
                !v.tile_pump_running,
                !v.prev_fast,
            )
        });
        if s == (true, true, true, true, true, true, true) {
            break;
        }
    }
}

/// 网格风暴通过（探针）：网格滚动每帧大步进（→ `grid_storm` 置位 + 风暴低清 0.5× 8/帧
/// + worker 带宽预熟随中心重定），停滚结算到「可视带卡全部在场」。几何全部自取：
/// `grid_scroll.bounds()`（进入网格已布局；未布局则按窗口宿主 1500×900 演算兜底，打印诊断）。
/// 网格 started 走 `VUICK_PDF_TIMING` 的 `[PAGE-RENDER]`（`render_grid` 复用
/// `render_page`/RawKind::Thumb，scale≈0.15 小尺度 = 网格卡；缓存命中不打印）。返回
/// `(settle_wall_ms, visible_needed, consumed, storm_frames, frames)`。
fn run_grid_storm_pass(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    vcx: &mut VisualTestContext,
) -> (f64, usize, usize, usize, usize) {
    let (vw, vh) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        (b.size.width.as_f32(), b.size.height.as_f32())
    });
    let (rows, total_h) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            vw.max(1.0),
        );
        (l.rows, l.total_height)
    });
    let max_off = (total_h - vh.max(1.0)).max(0.0);
    let frames = rows.max(12).min(40);
    eprintln!(
        "DIAG_STORM_WASTE|PASS_GRID|BEGIN frames={frames} vw={vw:.0} vh={vh:.0} rows={rows} total_h={total_h:.0} max_off={max_off:.0}"
    );
    let mut grid_storm_frames = 0usize;
    let mut max_pgrid = 0usize;
    for k in 0..frames {
        let off = max_off * (k + 1) as f32 / frames as f32;
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(vcx);
        let (st, pg) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.grid_storm, v.pending_grid.len())
        });
        if st {
            grid_storm_frames += 1;
        }
        max_pgrid = max_pgrid.max(pg);
    }
    eprintln!(
        "DIAG_STORM_WASTE|PASS_GRID|END storm_frames={grid_storm_frames}/{frames} max_pending_grid={max_pgrid}"
    );
    // 停滚结算：可视带卡全部在场（`grid_thumbs` 含当前可见行页区间；视口用进入时快照 vh）。
    let t_settle = std::time::Instant::now();
    let mut settle_frames = 0usize;
    let mut done = false;
    let mut band: (usize, usize) = (0, 0);
    for fi in 0..1500usize {
        storm_pump_frame(vcx);
        settle_frames = fi + 1;
        let (ok, bnd) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                vw.max(1.0),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let Some((p0, p1)) = grid_visible_range(&l, off, vh.max(1.0)) else {
                return (false, (0, 0));
            };
            let ok = (p0..=p1).all(|p| v.grid_thumbs.contains_key(&p));
            (ok, (p0, p1))
        });
        band = bnd;
        if ok {
            done = true;
            break;
        }
    }
    let wall_ms = t_settle.elapsed().as_secs_f64() * 1e3;
    let (needed, consumed) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            vw.max(1.0),
        );
        let off = f32::from(-v.grid_scroll.offset().y);
        let Some((p0, p1)) = grid_visible_range(&l, off, vh.max(1.0)) else {
            return (0, 0);
        };
        let needed = p1.saturating_sub(p0) + 1;
        let consumed = (p0..=p1).filter(|p| v.grid_thumbs.contains_key(p)).count();
        (needed, consumed)
    });
    eprintln!(
        "DIAG_STORM_WASTE|PASS_GRID|END_SETTLE frames={settle_frames} wall_ms={wall_ms:.0} done={done} band={band:?} visible_needed={needed} consumed={consumed}"
    );
    (wall_ms, needed, consumed, grid_storm_frames, frames)
}

/// 风暴滚动浪费取证探针（探针，非回归）：模拟「拖动滚动条快速浏览全部页」——长档（242p
/// image）连续视图四趟通过 + 停滚结算：
/// ① FAST_0_5ppf（缓存最冷）：每帧 ~0.5 页 → Fast 带（无世代步进，满密封面每帧派发全渲）；
/// ② FLICK_8ppf：每帧 ~8 页（> 大跳门 7 页 → nav_gen 每帧步进，worker 队前 drop 旧世代）；
/// ③ DRAG_2_4ppf：每帧 ~2.4 页（< 7 页 → 无世代步进 → 已派走廊封面不被队前 drop，warm cache）；
/// ④ GRID：网格视图风暴（风暴低清 0.5× 8/帧 + worker 带宽预熟随中心重定）。
/// 产出 worker **实际启动**的 pdfium 渲染（`VUICK_PDF_TIMING=1` 既有 env 门控的
/// `[PAGE-RENDER]`/`[TILE-RENDER]`；队列出队世代 drop 不打印 = started 是真启动数）+ view
/// 侧派发/世代丢弃/结算 + 最小需求 floor，供 Folio-Flow vs 本仓滚动风暴的浪费归因。
/// 只打桩、无硬断言。
///
/// ```text
/// cargo test -p pdf pdf_scroll_storm_waste --release -- --ignored --nocapture
/// （前置：VUICK_PDFIUM=<dist\bin\pdf\pdfium-154.0.8035.0.dll> 指向本机 pdfium 动态库）
/// ```
struct StormHost {
    pdf: Entity<PdfViewer>,
}

impl gpui::Render for StormHost {
    fn render(
        &mut self,
        _w: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div().size_full().child(self.pdf.clone())
    }
}

// ---- C9：双击选词 / 三击选行（文本选择增强）----
//
// 语义：`on_mouse_down` 在「左键拖选/复制」既有路径上按 `MouseDownEvent.click_count` 分派——
// 单击（=1）= 点位选中（既有）；双击（=2）= 词界；三击及以上（≥3）= 整行。行/词界按
// 「旋转感知行分桶」（rot 偶 origin_y / 奇 origin_x，round(key/2)×2，与选区高亮按行合并
// 矩形同口径，见 input.rs `row_bucket_pt`）。
//
// 测试不硬编内容字符串（夹具文本可漂移），期望全部从真实字符数据推导（K177）：
// 词 = 同行内左右连续非分隔符段（干净框）；行 = 同一行分桶的整条可视行。判别（K201）：
// ① 撤点击计数分支 → 双击/三击退回点位选中（1 字符）→ 红；② 三击误用双击语义（词）→
// 词串 ≠ 行串且选区 span 不盖整行 → 红。

/// C9 测试助手：向窗口派发一次**多点连击**序列（第 n 击 = `MouseDown click_count=n + MouseUp`），
/// 走 `simulate_event` 完整分发路径（还原 gpui 双击/三击 1→2→3，让文本层 `on_mouse_down`
/// 拿到真实 click_count）——`simulate_click` 恒为 1，无法覆盖双击/三击（同网格
/// `simulate_grid_double_click` 姿势）。
fn simulate_multi_click(
    cx: &mut VisualTestContext,
    at: gpui::Point<gpui::Pixels>,
    counts: &[usize],
) {
    for &count in counts {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::default(),
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::default(),
            click_count: count,
        });
        cx.run_until_parked();
    }
}

/// C9 测试侧「行分桶」（镜像 input.rs `row_bucket_pt`，rot 偶 origin_y / 奇 origin_x，
/// round(key/2)×2，与选区高亮按行合并矩形同口径；K177：期望值源自真实几何公式）。
fn c9_row_bucket(text: &PageText, c: &crate::pdf::PdfTextChar) -> f32 {
    const ROW_BUCKET_PT: f32 = 2.0;
    let key = if text.rotation_quarters % 2 == 1 {
        c.origin_x
    } else {
        c.origin_y
    };
    (key / ROW_BUCKET_PT).round() * ROW_BUCKET_PT
}

/// C9 测试侧「词界分隔符」：synthetic / 空白 / U+0000（pdfium 页尾填充）。
fn c9_is_sep(c: &crate::pdf::PdfTextChar) -> bool {
    c.synthetic || c.ch.is_whitespace() || c.ch == '\0'
}

/// 扫描一页文本，返回全部「干净词」闭区间 `(lo, hi)`：同行（同分桶）内连续非分隔符、
/// ≥3 可见字、左右被分隔符 / 异行 / 页界夹住（防「贴邻多词被误并入」歧义）。
/// 期望词文本 = `page_segment_text(text, lo, hi)`（与 `selected_text` 同装配函数，
/// 本测试只测**词界判定**本身）。
fn clean_words(text: &PageText) -> Vec<(usize, usize)> {
    let n = text.chars.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = &text.chars[i];
        if c9_is_sep(c) {
            i += 1;
            continue;
        }
        let bucket = c9_row_bucket(text, c);
        let lo = i;
        let mut visible = 0usize;
        while i < n {
            let q = &text.chars[i];
            if c9_is_sep(q) || (c9_row_bucket(text, q) - bucket).abs() >= 1e-3 {
                break;
            }
            if q.ch != '\0' {
                visible += 1;
            }
            i += 1;
        }
        // 越界保护：命中字符必非 synthetic（hit_char 跳 synthetic），此处仍防御。
        if i == lo {
            i += 1;
            continue;
        }
        let hi = i - 1;
        if visible >= 3 {
            let left_clean = lo == 0 || {
                let p = &text.chars[lo - 1];
                c9_is_sep(p) || (c9_row_bucket(text, p) - bucket).abs() >= 1e-3
            };
            let right_clean = hi + 1 >= n || {
                let q = &text.chars[hi + 1];
                c9_is_sep(q) || (c9_row_bucket(text, q) - bucket).abs() >= 1e-3
            };
            if left_clean && right_clean {
                out.push((lo, hi));
            }
        }
    }
    out
}

/// 命中字符所在行闭区间（行 = 与命中字符同一 [`c9_row_bucket`] 分桶的全部字符，含分隔符）。
fn row_of(text: &PageText, ci: usize) -> (usize, usize) {
    let n = text.chars.len();
    let bucket = c9_row_bucket(text, &text.chars[ci]);
    let mut lo = ci;
    while lo > 0 && (c9_row_bucket(text, &text.chars[lo - 1]) - bucket).abs() < 1e-3 {
        lo -= 1;
    }
    let mut hi = ci;
    while hi + 1 < n && (c9_row_bucket(text, &text.chars[hi + 1]) - bucket).abs() < 1e-3 {
        hi += 1;
    }
    (lo, hi)
}

/// C9 公共：读入 `page` 文本（同步）并返回该页 `ci` 字符盒中心的窗口坐标（真实命中定位）。
fn c9_char_window(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    page: usize,
    ci: usize,
) -> gpui::Point<gpui::Pixels> {
    let _ = holder
        .borrow()
        .as_ref()
        .unwrap()
        .update(cx, |v, _| v.load_text_for_test(page));
    cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .char_window_pos(w, page, ci)
    })
    .expect("命中字符应可定位窗口坐标")
}

/// 包4 4a 判别：`restore_scroll_y`（ensure 落地与 switch 投影两调用点的共享单源）与
/// **旧公式逐字节恒等**（K153）——Facing（注入 PagedLayout：含 page=last / frac∈{0,0.5,1}、
/// zoom=2 多档、`cell_h` 封顶注入离纯宽高比派生、末页 frac=1 触发 `paged_max_scroll` 夹）+
/// 连续 批量用例；判别 = 新旧输出恒等。撤单源（任一侧改回自内联）即红。
/// 合成分页布局注入依 `evict_zoom_base_group_complete_uses_schedule_disp_h` 同类姿势
/// （PagedFingerprint 不变 → ensure 不重建、注入持续生效）。
#[gpui::test]
async fn restore_scroll_y_matches_legacy_inline(cx: &mut TestAppContext) {
    use crate::pdf::layout::{frac_to_offset, page_row_of};
    let (holder, vcx) = open_paged_host_pages(cx, vec![(612.0, 792.0); 6]);
    for _ in 0..6 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    // ① 连续态对拍（total_height 夹）。
    vcx.update(|_w, cx| {
        let binding = holder.borrow();
        let v = binding.as_ref().unwrap();
        v.update(cx, |v, _cx| {
            assert!(!v.paged_mode_active(), "合成 viewer 默认连续");
            for &page in &[0usize, 3, 5] {
                for &frac in &[0.0f32, 0.5, 1.0] {
                    let got = v.restore_scroll_y(page, frac);
                    let k = page.min(v.dims.len().saturating_sub(1));
                    let disp_h = display_height(v.dims[k], v.page_width()).max(1.0);
                    let top = v.page_tops.get(k).copied().unwrap_or(0.0);
                    let expect =
                        (top + frac.clamp(0.0, 1.0) * disp_h).min(v.total_height.max(0.0));
                    assert_eq!(got, expect, "连续分支 ({page},{frac}) 与旧公式恒等");
                }
            }
        });
    });
    // ② Facing 态对拍：注入 PagedLayout（cell_h 封顶注入离纯宽高比；末页 frac=1 → sy 超
    // page_max 触发 `paged_max_scroll` 夹；zoom=2 认证换档）。
    vcx.update(|_w, cx| {
        let binding = holder.borrow();
        let v = binding.as_ref().unwrap();
        v.update(cx, |v, _cx| {
            v.page_mode = PageMode::Facing;
            v.zoom = 2.0;
            *v.paged_layout_cell.borrow_mut() = Some(std::sync::Arc::new(PagedLayout {
                cols: 2,
                rows: 3,
                h_gap: PAGED_GAP_X,
                v_gap: PAGED_GAP_Y,
                padding: 0.0,
                row_top: vec![0.0, 5000.0, 10000.0],
                row_page_start: vec![0, 2, 4, 6],
                cell_w_per_row: vec![2000.0, 2000.0, 2000.0],
                cell_h: vec![5000.0, 6000.0, 5000.0, 6000.0, 5000.0, 6000.0],
                left_pad_per_row: vec![0.0, 0.0, 0.0],
                spread_max: 2.0 * 2000.0 + PAGED_GAP_X,
                total_height: 15000.0,
            }));
        });
    });
    vcx.update(|_w, cx| {
        let binding = holder.borrow();
        let v = binding.as_ref().unwrap();
        v.update(cx, |v, _cx| {
            assert!(v.paged_mode_active(), "注入 Facing 布局后应处于分页态");
            for &page in &[0usize, 1, 3, 5] {
                for &frac in &[0.0f32, 0.5, 1.0] {
                    let got = v.restore_scroll_y(page, frac);
                    let k = page.min(v.dims.len().saturating_sub(1));
                    let cell_guard = v.paged_layout_cell.borrow();
                    let layout = cell_guard.as_ref().unwrap();
                    let zoom = v.zoom.max(0.01);
                    let r = page_row_of(layout, k);
                    let row_top = layout.row_top[r];
                    let cell_h = layout
                        .cell_h
                        .get(k)
                        .copied()
                        .unwrap_or_else(|| layout.row_height(r));
                    let expect = frac_to_offset(row_top, cell_h, frac.clamp(0.0, 1.0), zoom)
                        .clamp(0.0, v.paged_max_scroll());
                    assert_eq!(got, expect, "Facing 分支 ({page},{frac}) 与旧公式恒等");
                }
            }
        });
    });
}

// =====================================================================
// crossing_seam_* — 高倍（render_scale > COVER_SCALE_CAP=4.0）瓦片/马赛克「交叉直线」
// 几何取证（镜像 gpui `snap_bounds` 的取整数学，headless 可判）。2026-12-07 修复后断言
// 锁**统一瓦片设备网格**：相邻内部瓦片有效设备缩放比**恒相等**（判别 a）＋ 接缝内容相位
// **有界 ≤0.5 设备 px（亚像素）**＋ 目标端重叠 ≥1 无洞（减 0.5 一物/可辨细线；撤网格 = 红）。
//
// 事实链（条条 source 级实证）：
//  ① worker 瓦片缓冲清纸白非黑——pdfium-render `PdfRenderConfig::default()` 即
//     `do_clear_bitmap_before_rendering: true, clear_color: PdfColor::WHITE`
//     （render_config.rs:94-95），`render_tile`（pdf_core parser/render.rs:361-367）
//     只 `set_fixed_size` + `set_origin`，不覆写清色 → “bleed 区黑边”理论不成立；
//  ② 瓦片几何含出血：`tile_rect`（pdf_core layout/single.rs:513-543）令内部相邻瓦片
//     源端重叠 2×TILE_BLEED=4 bitmap px，`TileSlot.x0/y0/w/h` 直接采用该矩形
//     （tiles/collect.rs:79-85）→ “目标端”也含重叠；
//  ③ gpui 对每张瓦片 quad 独立设备取整（window.rs:5112 `snap_bounds`、取整单调、
//     重叠领先）→ **几何洞恒不可产生**（`crossing_seam_bleed_overlap_plus_snap_stays_covered`）；
//  ④ 但「覆盖 ≠ 无缝」：旧码每张瓦片 quad 独立 snap → 各片“有效设备缩放比（snap 后宽 ÷
//     源宽）”不同（诊断实测 max≈0.0009 devpx/源px）→ 接缝两侧内容以不同相位重采样 →
//     交叉线。**2026-12-07 修复**（render/mod.rs `tile_device_rect`）：同一页卡所有瓦片共享
//     一套设备网格（统一步长 → 已对齐整数设备边界，gpui snap 幂等）→ 相邻内部瓦片有效设备
//     缩放比恒相等；**2026-12-07 评审加固**：宽度取 `devw=max(round(step·(T+2b)/T), step+1)`
//     → 内容相位 `|T·scale_eff − step| ≤ ½·T/(T+2b) < 0.5` 设备 px（**有界，非归零**；最坏
//     对齐 sf=3@450%、sf=1@500% 旧形式可达 ≈1.0 物理 px 可成线），见
//     `crossing_seam_high_zoom_snap_creates_phase_discontinuity`。
// =====================================================================

/// 镜像 gpui `util::round_half_toward_zero`（0.5 置中向零取整，与生产
/// [`super::render::round_half_toward_zero`] 逐位一致——测试镜像只用于复刻**旧码**逐片 snap 对拍）。
fn crossing_seam_round_half_toward_zero(v: f32) -> f32 {
    (v.abs() - 0.5).ceil().copysign(v)
}

/// 镜像 gpui `snap_bounds` 单缘取整：逻辑 px → 设备 px 置中取整 → 回逻辑 px
/// （window.rs:3308 `snap_bounds` / util.rs:140 `round_to_device_pixel`）——复刻**旧码**
/// （每张瓦片 quad 独立 snap）的 dest 推导，供对拍「旧逐片相位跳变 ≠ 0、新统一网格 = 0」。
fn crossing_seam_snap_edge(logical: f32, sf: f32) -> f32 {
    let sf = sf.max(0.01);
    crossing_seam_round_half_toward_zero(logical * sf) / sf
}

/// 旧码 dest：按瓦片几何（`tile_rect` 含出血）与显示缩放 `sx/sy` 算逻辑矩形，再对四条缘
/// 独立 snap 到设备网格（复刻旧 `zoom_base_element`/常态瓦片放置 + gpui paint_image snap）。
fn crossing_seam_tile_dest_snapped(
    col: u32,
    row: u32,
    bmp: (u32, u32),
    sx: f32,
    sy: f32,
    sf: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (x0, y0, w, h) = crate::pdf::layout::tile_rect(
        col,
        row,
        config::pdf::TILE_SIZE,
        config::pdf::TILE_BLEED,
        bmp,
    )?;
    let left = x0 as f32 * sx;
    let top = y0 as f32 * sy;
    Some((
        crossing_seam_snap_edge(left, sf),
        crossing_seam_snap_edge(top, sf),
        crossing_seam_snap_edge(left + w as f32 * sx, sf),
        crossing_seam_snap_edge(top + h as f32 * sy, sf),
    ))
}

/// **新码（生产）统一网格 dest**：直调 [`super::render::tile_device_rect`]（与常态瓦片 /
/// `zoom_base_element` 同一套网格函数）——单源锁定生产网格数学，防测试镜像与实现分叉（K153）。
fn crossing_seam_tile_dest_grid(
    col: u32,
    row: u32,
    bmp: (u32, u32),
    display_w: f32,
    disp_h: f32,
    sf: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (x0, y0, w, h) = crate::pdf::layout::tile_rect(
        col,
        row,
        config::pdf::TILE_SIZE,
        config::pdf::TILE_BLEED,
        bmp,
    )?;
    Some(super::render::tile_device_rect(
        x0,
        y0,
        w,
        h,
        bmp,
        display_w,
        disp_h,
        sf,
        config::pdf::TILE_SIZE,
    ))
}
