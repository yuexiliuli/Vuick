
use super::*;
use crate::pdf::parser::grid_bucket_width;
use crate::pdf::test_util;
use gpui::AppContext as _;
use gpui::Entity;
use gpui::TestAppContext;
use gpui::VisualTestContext;
use std::cell::RefCell;
use std::rc::Rc;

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

/// 缩放期防闪底图选择（纯逻辑，封住 [`render::page_base_image`] 的优先级）：
/// 缩放瞬间「当前密度封面未就绪（`cover_now=None`）× 旧密度封面仍在（`prev_cover`）」
/// 时，底图必须是**旧封面**（CSS 拉伸兜底）而非 `None`——`None` 正是「第 N 页 加载中…」
/// 闪白的根因。旧封面缺位才回落到中清/缩略；四者全空（首开/极速拖动）才允许落占位。
#[test]
fn zoom_transition_keeps_old_cover_as_base_not_placeholder() {
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let cur_cover = mk(0x20);
    let old_cover = mk(0x30); // 缩放前驻留的旧密度封面
    let mid = mk(0x40);
    let thumb = mk(0x50);

    // 缩放过渡中：新密度封面还没回来（cover_now=None）→ 底图 = 旧封面，而非 None。
    let base =
        super::render::page_base_image(None, Some(&old_cover), None, Some(&mid), Some(&thumb));
    let base = base.expect("缩放过渡期只要有旧资产就不能落「加载中」");
    assert!(
        std::sync::Arc::ptr_eq(&base, &old_cover),
        "旧密度封面应优先于中清/缩略作底图"
    );

    // 当前密度封面就绪（锐利）→ 优先于旧封面。
    let base2 = super::render::page_base_image(
        Some(&cur_cover),
        Some(&old_cover),
        None,
        Some(&mid),
        Some(&thumb),
    );
    assert!(
        std::sync::Arc::ptr_eq(&base2.expect("有封面必有底图"), &cur_cover),
        "当前密度封面最优先"
    );

    // 无封面（含旧封面）时：中清 > 缩略 > 全空（F4 走廊封面夹在旧封面与中清之间）。
    assert!(std::sync::Arc::ptr_eq(
        &super::render::page_base_image(None, None, None, Some(&mid), Some(&thumb))
            .expect("中清存在"),
        &mid,
    ));
    assert!(std::sync::Arc::ptr_eq(
        &super::render::page_base_image(None, None, None, None, Some(&thumb)).expect("缩略存在"),
        &thumb,
    ));
    // 全空（首开/极速拖动且旧资产也被回收，连走廊封面也无）→ None，此时才显示「加载中」占位。
    assert!(
        super::render::page_base_image(None, None, None, None, None).is_none(),
        "全空才落「加载中」占位"
    );
}

/// D3 簇 2 单源合同测试（2026-12-07 Option-1 重写）：`page_base_chain`（continuous/switch **单源**，
/// K153）的选择**恒与带机制无关**——zoom_base（退役后恒空）即便装上也不影响 `base` 选择与
/// `cover_now`。`base` 恒为单张不透明整页底（cover_now → cover_stale → prefetch → mid → thumb，
/// `mosaic_takeover` 字段已整体移除）。判别式：恢复旧「马赛克恒叠参与 chain 决策」→ 装上带后
/// base 选择/cover_now 变化 → 红。
#[test]
fn paged_base_chain_single_source_ignores_band_contract() {
    let dim = (100.0, 141.0);
    let card_w = 840.0;
    let sf = 1.0;
    let scale = render_scale(card_w, sf, dim.0);
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let mk_chain = || {
        let mut slot = Slot::default();
        slot.prefetch_cover = Some(mk(0x33));
        slot.mid = Some(mk(0x44));
        slot.thumb = Some(mk(0x55));
        slot
    };
    // 场景 A：armed 过渡，当前密度 cover 缺失，单张链有 prefetch/mid/thumb。先不装带取选择，
    // 再给同一槽装上 zoom_base（满页带）取选择 → **逐值不变**（base 同 Arc、cover_now 不变）。
    let mut slot = mk_chain();
    let sel0 = super::render::page_base_chain(&slot, scale, card_w, dim, sf);
    assert!(!sel0.cover_now && sel0.base.is_some(), "无当前 cover → cover_now=false、链有底");
    slot.zoom_base = vec![TileSlot {
        image: mk(0x11),
        x0: 0,
        y0: 0,
        w: 1,
        h: 1,
    }];
    slot.zoom_base_scale = scale * 0.89;
    let sel1 = super::render::page_base_chain(&slot, scale, card_w, dim, sf);
    assert_eq!(
        sel1.cover_now, sel0.cover_now,
        "装上 zoom_base 不得影响 cover_now（Option-1：带恒空无参与）"
    );
    assert!(
        match (sel0.base.as_ref(), sel1.base.as_ref()) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        },
        "装上 zoom_base 后 base 选择应逐值不变（同一 Arc；恢复马赛克参与决策 = 红）"
    );

    // 场景 B：当前密度 cover 在位 → base = 该 cover、cover_now=true（最锐优先）。
    let mut s = Slot::default();
    let cur_cover = mk(0x22);
    s.cover = Some(cur_cover.clone());
    s.cover_scale = scale;
    s.prev_cover = Some(mk(0x30));
    let sel = super::render::page_base_chain(&s, scale, card_w, dim, sf);
    assert!(sel.cover_now, "当前密度 cover 在位 → cover_now=true");
    assert!(
        sel.base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &cur_cover)),
        "当前密度 cover 应最优先"
    );

    // 场景 C：无 cover/prev，mid 优先 thumb。
    let mut s = Slot::default();
    let mid = mk(0x44);
    s.mid = Some(mid.clone());
    s.thumb = Some(mk(0x55));
    let sel = super::render::page_base_chain(&s, scale, card_w, dim, sf);
    assert!(!sel.cover_now);
    assert!(
        sel.base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &mid)),
        "无 zoom_base/cover 时选择链逐值不变：mid 优先 thumb"
    );
}

/// **判别式 b（K201，真实渲染路径「armed 弧不落整页纸色」，2026-12-07 Option-1 重写）**：
/// 合成「armed 缩放」槽位，armed 弧每帧可见页 base 链为**不透明整页图**——当前密度 cover 在槽
/// （armed 期 S5 回收 `zoom_armed` 早退 → 不回收）+ prev_cover 桥（`relocate_stale_zoomed_covers`
/// 迁入）恒在。断言：①每帧 `page_base_chain(...).base.is_some()`；②`loading_placeholder_hits`
/// 零增长（渲染层无「加载纸色占位」帧 = 灭闪）。**判别**：还原「armed 无底帧」路径（把该页
/// 底图源 cover/prev_cover 全部清空模拟旧「S5 回收后链空」，见函数尾部对拍）→ chain.base=None
/// + hits 增长 → 本断言红。
#[gpui::test]
async fn zoom_base_nonempty_no_single_never_falls_to_loading_paper(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    // 取当前渲染密度（host contain-fit 后的实际 scale），armed 弧用该密度 cover 供底。
    let (card_w, dim, sf, scale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(0);
        let dim = v.dims[0];
        let sf = v.scale_factor;
        let scale = render_scale(card_w, sf, dim.0);
        eprintln!("[zoomout_b] card_w={card_w:.2} scale={scale:.3}");
        (card_w, dim, sf, scale)
    });
    assert!(scale > 0.5, "前置：页须落可见 render_scale 合法区（scale={scale:.3}）");
    // 注入当前密度 cover + prev_cover 桥（armed 弧整页不透明底）。
    let base_cover =
        render_image_from_bgra(vec![0x30, 0x30, 0x30, 255], 1, 1).expect("构造 1×1 测试位图");
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let s0 = &mut v.slots[0];
            s0.cover = Some(base_cover.clone());
            s0.cover_scale = scale;
            s0.prev_cover = Some(base_cover.clone());
            s0.prefetch_cover = None;
            s0.mid = None;
            s0.thumb = None;
        });
    });
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    // armed 弧推进：每帧 base 链非空 + 渲染层零占位命中。
    let mut all_base = true;
    for _ in 0..8 {
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.zoom_armed = true;
                v.zoom_idle_frames = 0;
            });
        });
        for _ in 0..2 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        all_base &= cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            super::render::page_base_chain(&v.slots[0], scale, card_w, dim, sf)
                .base
                .is_some()
        });
    }
    let hits1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    assert!(
        all_base,
        "armed 弧每帧 base 链应为不透明整页图（cover@cur/prev_cover 桥恒在；还原无底帧路径 = 红）"
    );
    assert_eq!(
        hits1, hits0,
        "armed 弧渲染层不得落加载纸色占位（loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
    // 对拍（证判别非平凡）：把底图源全清空（模拟旧「S5 回收后链空」的闪帧根因组合）→
    // chain.base=None（armed 期由 S5 早退 + relocate 迁桥保证不出现）。
    let any_hit = cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let s0 = &mut v.slots[0];
            s0.cover = None;
            s0.cover_scale = 0.0;
            s0.prev_cover = None;
        });
        let v = ent.read(cx);
        let none_base = super::render::page_base_chain(&v.slots[0], scale, card_w, dim, sf)
            .base
            .is_none();
        none_base
    });
    assert!(any_hit, "对拍：链全空 → base=None（旧闪帧根因；armed S5 早退 + 迁桥保证恒不出现）");
}

/// **zoomout_flash 系列（2026-12-07 Option-1 重写）**：缩小（scale 下降）时收窄「旧 cover 已被
/// S5 回收（cover_scale=0）→ relocate 无物可迁 → 单张链空」是旧 D4 覆盖门 + 带机制下的闪帧
/// 根因组合。**Option-1（稳定整页图过渡）**下 armed 期 S5 回收 `zoom_armed` 早退
/// （evict.rs）+ `relocate_stale_zoomed_covers` 把旧 cover 迁入 prev_cover 桥 → 缩小弧每档
/// base 链（cover/prev_cover/stale cover）**恒为非空不透明整页图**，绝不落 `base=None` 整页纸色。
/// 本测试锁「缩小闪帧」槽位（高倍 → 低档）的纯函数级保证。判别式：恢复旧「S5 回收不在 armed
/// 早退（cover 被离线）→ 链空」→ 本断言 base=None → 红。
/// 几何：dim=(200,780)、card_w=840(==PAGE_WIDTH)、sf=3 → render_scale≈4.5>cap（高倍 S5/回收族）；
/// 低档 = 0.72×（≈3.24，明显低于 cap 且非 cover-served）。
#[test]
fn zoomout_flash_harvest_broadens_visible_band_to_paper() {
    let dim = (200.0f32, 780.0f32);
    let card_w = 840.0f32; // == PAGE_WIDTH → zoom=1，cap = MAX_RENDER_SCALE×3 = 4.5
    let sf = 3.0f32;
    let high = render_scale(card_w, sf, dim.0);
    assert!(
        high > config::pdf::COVER_SCALE_CAP,
        "前置：本例须落高倍（scale={high:.2} > cap=4.0）——高倍稳态 S5 回收场景族"
    );
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let low = high * 0.72; // ≈3.24，明显低于 cap 且非 cover-served
    assert!(
        !super::render::cover_serves_current_density(high, low),
        "前置：旧档密度不得服务低档（否则 cover_now 误判、判别失力）"
    );
    // 缩小闪帧槽：cover = 高倍旧档在位（armed 期 S5 早退 → 不回收），单张链其余全空 →
    // 走 cover_stale 作底（不透明整页图），cover_now=false。
    let mut slot = Slot::default();
    let stale_cover = mk(0x20);
    slot.cover = Some(stale_cover.clone());
    slot.cover_scale = high; // 高倍旧档（cap 截断，不服务低档）
    slot.prev_cover = None;
    slot.prefetch_cover = None;
    slot.mid = None;
    slot.thumb = None;
    let sel = super::render::page_base_chain(&slot, low, card_w, dim, sf);
    assert!(!sel.cover_now, "旧档 cover 不得服务低档 → cover_now=false");
    assert!(
        sel.base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &stale_cover)),
        "缩小闪帧：旧档 cover 在槽（armed S5 早退未回收）→ base=该整页图（不透明；还原 S5 不早退/链空 = 红）"
    );
    // prev_cover 桥在 → 底更锐（桥优先于 stale cover）。
    let mut s2 = Slot::default();
    let bridge = mk(0x30);
    s2.cover = Some(stale_cover.clone());
    s2.cover_scale = high;
    s2.prev_cover = Some(bridge.clone());
    let sel2 = super::render::page_base_chain(&s2, low, card_w, dim, sf);
    assert!(
        sel2.base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &bridge)),
        "prev_cover 桥在 → base=桥（比 stale cover 优先；撤 relocate/S4 桥 = 红）"
    );
}

/// **zoomout_flash 判别②（2026-12-07 Option-1 重写）**：同一缩小闪帧槽位，「不落纸色」的门 =
/// base 链有**不透明整页图**（prev_cover 桥 / stale cover 任一）。桥决定**底的质量**：有桥 →
/// base=Some(prev_cover)（前一档真密度，比 stale 锐）；无桥 → base=stale cover；两者皆无 →
/// base=None（整页纸色——armed 期由 S5 早退 + relocate 迁桥保证不出现）。判别：恢复旧「S5
/// 回收在 armed 期不早退（cover 被离线）→ 无桥槽链空」→ 本断言红。
#[test]
fn zoomout_flash_prev_cover_bridge_is_the_no_paper_gate() {
    let dim = (200.0f32, 780.0f32);
    let card_w = 840.0f32;
    let sf = 3.0f32;
    let high = render_scale(card_w, sf, dim.0);
    let low = high * 0.72;
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    // 无桥槽：仅 stale 旧档 cover 在槽（S5 早退保留，未回收、未迁桥）。
    let stale = mk(0x20);
    let mut no_bridge = Slot::default();
    no_bridge.cover = Some(stale.clone());
    no_bridge.cover_scale = high;
    let sel_empty = super::render::page_base_chain(&no_bridge, low, card_w, dim, sf);
    assert!(!sel_empty.cover_now, "旧档不服务低档 → cover_now=false");
    assert!(
        sel_empty
            .base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &stale)),
        "无桥缩小帧 → base=stale 整页图（不透明，不落纸色）"
    );
    // 有桥槽：同槽但 prev_cover 在位（relocate 迁入的旧 cover）→ 底更锐（prev_cover）。
    let mut with_bridge = no_bridge;
    let prev = render_image_from_bgra(vec![0x30, 0x30, 0x30, 255], 1, 1).expect("构造 1×1 测试位图");
    with_bridge.prev_cover = Some(prev.clone());
    let sel_bridge = super::render::page_base_chain(&with_bridge, low, card_w, dim, sf);
    assert!(
        sel_bridge
            .base
            .as_ref()
            .is_some_and(|b| std::sync::Arc::ptr_eq(b, &prev)),
        "有桥缩小帧 → base=prev_cover（比 stale 更锐；撤 relocate/S4 桥 = 红）"
    );
}

/// 待保存模型（P1）纯逻辑状态机（最小 viewer，无 worker / 无 pdfium）：加注释 →
/// dirty / pending / 撤销栈；Ctrl+Z 撤销 → 移除该条；删除注释（灰框右键）→ dirty 回落；
/// 再撤销 → 恢复该条。全链路零磁盘（无 worker 即证不触碰磁盘路径）。
#[gpui::test]
async fn pending_annot_lifecycle_add_undo_delete(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let dims = vec![(612.0, 792.0)];
            let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
            PdfViewer {
                path: "dummy.pdf".into(),
                worker: None,
                doc_id: 0,
                dims_hash: super::dims_fnv_hash(&dims),
                grid_dims_hash: super::dims_fnv_hash(&dims),
                dims,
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
            }
        })
    });

    let quad = || vec![[60.0_f32, 100.0, 200.0, 120.0]];
    cx.update(|app| {
        viewer.update(app, |v, cx| {
            assert!(!v.is_dirty(), "初始非脏");
            // 加一条高亮 → pending/dirty/撤销栈
            v.add_annotation(0, AnnotKind::Highlight, quad(), cx);
            assert_eq!(v.pending_annot_count(), 1, "加注释后 pending=1");
            assert!(v.is_dirty(), "加注释后置脏");
            assert_eq!(v.undo_stack.len(), 1, "加注释记一条撤销");

            // Ctrl+Z → 移除该条、dirty 回 0
            v.undo_last(cx);
            assert_eq!(v.pending_annot_count(), 0, "撤销后 pending=0");
            assert!(!v.is_dirty(), "撤销后非脏");

            // 再加一条 → 灰框右键删除（delete_pending_annot）→ pending=0、dirty 回 0
            v.add_annotation(0, AnnotKind::Underline, quad(), cx);
            let id = v.pending_annots[0].id;
            assert!(v.focused_annot_id().is_none(), "未点击前无灰框焦");
            v.delete_pending_annot(id, cx);
            assert_eq!(v.pending_annot_count(), 0, "删除注释后 pending=0");
            assert!(!v.is_dirty(), "删空后非脏");

            // Ctrl+Z 恢复删除 → pending=1/dirty；再 Ctrl+Z 撤销添加 → 归零且撤销栈空
            v.undo_last(cx);
            assert_eq!(v.pending_annot_count(), 1, "撤销删除后该注释恢复");
            assert!(v.is_dirty(), "恢复后置脏");
            v.undo_last(cx);
            assert_eq!(v.pending_annot_count(), 0, "撤销添加后 pending=0");
            assert!(!v.is_dirty(), "全撤销后非脏");
            assert!(v.undo_stack.is_empty(), "撤销栈耗尽");
        })
    });
}

/// R6：view 重着色状态与「切档不重栅」语义（worker 未就绪路径：`set_recolor` 更新
/// 状态、发不出消息也不 panic；同参短值为空操作；变更仍复位门控触发一帧收集/重绘，
/// 但**不失效缓存、不停泵**——重着色刷新由 worker 对缓存原图现算回传，不再清槽重栅）。
/// 【决策留痕：切档不再重栅】旧语义断言"变更应重置门控（下一帧重排重渲）+ 停泵"；
/// 新语义：清槽/停泵已由「worker 重着色刷新」取代，泵运行中的在途瓦片结果仍有效，
/// 不应被停。
#[gpui::test]
async fn recolor_setter_updates_state_without_reraster(cx: &mut TestAppContext) {
    cx.update(|app| {
        let _viewer = app.new(|cx| {
            let dims = vec![(612.0, 792.0)];
            let (tops, total) = compute_layout(&dims, PAGE_WIDTH);
            let mut v = PdfViewer {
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
            // 先给出「静置已确认」状态，验证变更会复位它（触发一帧收集重着色结果并重绘），
            // 而**不**清缓存/不停泵（切档不重栅：泵里在途瓦片结果仍有效、须继续收集）。
            v.window_sig = Some(WindowSig::default());
            v.window_settled = true;
            v.tile_pump_running = true;

            let p = RecolorParams {
                bg: [0x20, 0x20, 0x20],
                ink: None,
            };
            v.set_recolor(Some(p), cx);
            assert_eq!(v.recolor, Some(p), "重着色状态应更新（存到 view 侧）");
            assert_eq!(v.window_sig, None, "变更应复位门控（触发一帧收集+重绘）");
            assert!(!v.window_settled, "变更应复位静置确认");
            assert!(
                v.tile_pump_running,
                "切档不重栅：不应停泵（在途瓦片结果仍有效）"
            );
            assert!(
                v.pending_recolor.is_none(),
                "无 worker 时不发刷新请求、不 panic"
            );

            // 同参短值：不动已确认门控（避免重复刷新）。
            v.window_sig = Some(WindowSig::default());
            v.window_settled = true;
            v.set_recolor(Some(p), cx);
            assert_eq!(
                v.window_sig,
                Some(WindowSig::default()),
                "同参应短路、不失效"
            );
            assert!(v.window_settled, "同参应短路、不重置静置");

            // 回 None（默认直通）→ 清状态 + 复位门控（同样不重栅、不停泵）。
            v.set_recolor(None, cx);
            assert_eq!(v.recolor, None, "默认档应清除重着色");
            assert_eq!(v.window_sig, None, "清除同样复位门控");
            assert!(v.tile_pump_running, "回默认同样不停泵");
            v
        });
    });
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

/// 状态栏滑条（绝对缩放目标 [`PdfViewer::set_zoom_abs`]）：设值 + 上下钳位。
/// 纯状态夹具 `minimal_viewer`（不触碰 pdfium）验证 `zoom_target` 的 clamp 兜底。
#[gpui::test]
async fn set_zoom_abs_sets_and_clamps(cx: &mut TestAppContext) {
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    // 2.0 直接生效
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_zoom_abs(2.0, cx));
        assert!(
            (viewer.read(app).zoom - 2.0).abs() < 1e-4,
            "set_zoom_abs(2.0) 直设"
        );
    });
    // 10.0 → 钳到上限 ZOOM_MAX（8.0）
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_zoom_abs(10.0, cx));
        assert!(
            (viewer.read(app).zoom - ZOOM_MAX).abs() < 1e-4,
            "clamp 上限"
        );
    });
    // 0.1 → 钳到下限 ZOOM_MIN（0.5）
    cx.update(|app| {
        viewer.update(app, |v, cx| v.set_zoom_abs(0.1, cx));
        assert!(
            (viewer.read(app).zoom - ZOOM_MIN).abs() < 1e-4,
            "clamp 下限"
        );
    });
}

/// 状态栏滑条（绝对缩放目标 [`PdfViewer::set_zoom_abs`]）：同目标早退——zoom 不变、
/// worker 缩放世代 `zoom_epoch` 不增（zoom_target 内 1e-4 无变化短路生效）。
#[gpui::test]
async fn set_zoom_abs_same_target_noop(cx: &mut TestAppContext) {
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    let (zoom, epoch_before, epoch_after) = cx.update(|app| {
        viewer.update(app, |v, cx| v.set_zoom_abs(2.0, cx));
        let before = viewer.read(app).zoom_epoch;
        viewer.update(app, |v, cx| v.set_zoom_abs(2.0, cx));
        (viewer.read(app).zoom, before, viewer.read(app).zoom_epoch)
    });
    assert!((zoom - 2.0).abs() < 1e-4, "同目标 zoom 保持 2.0");
    assert_eq!(epoch_after, epoch_before, "同目标早退，zoom_epoch 不增");
}

/// W1 回归：**CPU 回退路径切档后，旧世代在途渲染结果到达被丢弃、新世代结果被采纳**。
/// 修评审 t1-t4 的 W1：worker 按「出队时」recolor 着色、结果经独立 mpsc 回传，与
/// SetRecolor/RecolorRefresh 无总体次序 → 旧色瓦片/封面晚到会覆盖新参数槽位且无后续
/// 重绘纠正。headless 插桩：先以世代 0 派请求、`set_recolor` 切档使世代 →1、延迟回传
/// 世代 0（旧色）结果 → 断言槽位保持原样（被丢弃）；再回传世代 1（新色）结果 → 采纳。
/// 缩放发糊根治的 view 侧契约：`page_width()` 把页宽量化到设备像素网格——
/// 任意缩放档 × DPI 下 `page_width·sf` 恒为整数（位图/显示 1:1 的充要条件）、
/// 与量化前差 ≤0.5 设备 px（fit-width/布局无感知）、同状态幂等（确定放置网格）。
/// （1:1 全链见 `layout::quantized_page_width_is_device_pixel_1_to_1`。）
#[gpui::test]
async fn page_width_quantizes_to_device_pixel_grid(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let zooms = [1.0f32, 1.12, 1.2544, 1.404928, 1.57351936, 0.75, 2.0];
    let sfs = [1.0f32, 1.5, 2.0];
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    for &sf in &sfs {
        for &z in &zooms {
            let (raw, pw) = cx.update(|app| {
                viewer.update(app, |v, _| {
                    v.zoom = z;
                    v.scale_factor = sf;
                });
                let v = viewer.read(app);
                (v.base_w * v.zoom, v.page_width())
            });
            assert!(
                (pw * sf - (pw * sf).round()).abs() < 1e-3,
                "page_width·sf 应为设备整数：base_w*zoom={raw} sf={sf} pw={pw}"
            );
            assert_eq!(
                pw,
                crate::pdf::layout::snap_to_device(raw, sf),
                "与量化定义一致"
            );
            assert!(
                (pw - raw).abs() * sf <= 0.5 + 1e-3,
                "量化偏移应 ≤0.5 设备 px：raw={raw} pw={pw} sf={sf}"
            );
            // 幂等：同状态两次取同值。
            let again = cx.update(|app| viewer.read(app).page_width());
            assert_eq!(pw, again, "page_width 应幂等（确定放置网格）");
        }
    }
}

#[gpui::test]
async fn w1_stale_recolor_epoch_results_dropped_in_cpu_path(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let rec = RecolorParams {
        bg: [0x20, 0x20, 0x20],
        ink: Some([0xD8, 0xD8, 0xD8]),
    };
    let viewer: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let mut v = minimal_viewer(cx);
            // 切档（此处为演示切到新档）→ view 世代 0→1；旧世代（epoch 0）结果即旧色。
            v.set_recolor(Some(rec), cx);
            assert_eq!(v.recolor_epoch, 1, "切档后世代应 +1");
            v
        })
    });
    let (scale, bmp) = cx.read(|app| {
        let v = viewer.read(app);
        let s = render_scale(v.page_width(), 1.0, v.dims[0].0);
        (s, page_bitmap_size(v.dims[0], s))
    });

    // ① 旧世代（epoch 0）瓦片晚到 → 丢弃，槽位不被旧色覆盖。
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(TileResult {
                page: 0,
                row: 0,
                col: 0,
                x0: 0,
                y0: 0,
                w: bmp.0,
                h: bmp.1,
                full_w: bmp.0,
                full_h: bmp.1,
                bgra: vec![0u8; (bmp.0 * bmp.1 * 4) as usize],
                recolor_epoch: 0, // 旧世代（A 色）
                luma: false,
            }));
            v.pending_tiles.insert((0, 0, 0), (scale, 0, rx));
            let any = v.collect_tile_results(1.0);
            assert!(!any, "旧世代瓦片应被丢弃（不返回新位图）");
            assert!(v.slots[0].tiles.is_empty(), "槽位不应被旧色瓦片覆盖");
        });
    });

    // ② 当前世代（epoch 1）瓦片到达 → 采纳。
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(TileResult {
                page: 0,
                row: 0,
                col: 0,
                x0: 0,
                y0: 0,
                w: bmp.0,
                h: bmp.1,
                full_w: bmp.0,
                full_h: bmp.1,
                bgra: vec![0u8; (bmp.0 * bmp.1 * 4) as usize],
                recolor_epoch: 1, // 当前世代（B 色）
                luma: false,
            }));
            v.pending_tiles.insert((0, 0, 0), (scale, 0, rx));
            let any = v.collect_tile_results(1.0);
            assert!(any, "当前世代瓦片应被采纳");
            assert!(
                v.slots[0].tiles.contains_key(&(0, 0)),
                "槽位应装入新世代瓦片"
            );
        });
    });

    // ③ 封面同守卫：旧世代封面晚到 → 丢弃；新世代 → 采纳。
    let cscale = cx.read(|app| {
        let v = viewer.read(app);
        cover_scale(v.dims[0], v.page_width(), 1.0)
    });
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(RenderResult {
                bgra: vec![0u8; (bmp.0 * bmp.1 * 4) as usize],
                width: bmp.0,
                height: bmp.1,
                recolor_epoch: 0, // 旧世代
                luma: false,
            }));
            v.pending_cover.insert(0, (cscale, 0, 0, rx)); // 请求世代 0（旧）+ 导航世代 0
            let any = v.collect_cover_results(1.0);
            assert!(!any, "旧世代封面应被丢弃");
            assert!(v.slots[0].cover.is_none(), "封面槽不应被旧色覆盖");
        });
    });
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(RenderResult {
                bgra: vec![0u8; (bmp.0 * bmp.1 * 4) as usize],
                width: bmp.0,
                height: bmp.1,
                recolor_epoch: 1, // 当前世代
                luma: false,
            }));
            v.pending_cover.insert(0, (cscale, 1, 0, rx)); // 请求世代 1（当前）+ 导航世代 0
            let any = v.collect_cover_results(1.0);
            assert!(any, "当前世代封面应被采纳");
            assert!(v.slots[0].cover.is_some(), "封面槽应装入新世代封面");
        });
    });

    // ④ NIT：封面失败计数只在**当前世代**请求时生效——旧世代（请求世代 0）失败不计数
    // （切档前入队的请求，失败不反映当前参数供给），当前世代失败才累计。
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(None::<RenderResult>);
            v.pending_cover.insert(0, (cscale, 0, 0, rx)); // 旧世代失败（recolor 世代 0 + nav_gen 0）
            let _any = v.collect_cover_results(1.0);
            assert!(
                !v.cover_failures.contains_key(&0),
                "旧世代封面失败不应计入黑名单计数"
            );
        });
    });
    cx.update(|app| {
        viewer.update(app, |v, _cx| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(None::<RenderResult>);
            v.pending_cover.insert(0, (cscale, 1, 0, rx)); // 当前世代失败（recolor 世代 1 + nav_gen 0）
            let _any = v.collect_cover_results(1.0);
            assert_eq!(
                v.cover_failures.get(&0).copied(),
                Some(1),
                "当前世代封面失败应计数"
            );
        });
    });
}

/// W2 回归：**封面持续失败 → 拉黑该页 → skip_covered 对该页失效、回退瓦片供给**。
/// 修评审 t1-t4 的 W2：affordable+同密度页永远跳过瓦片，封面若持续失败（pdfium OOM 等）
/// 每帧盲重试、瓦片永不再派 → 停在占位/模糊。断言状态机：连续 3 次 `None` 回传 → 黑名单
/// 命中；`plan_tiles_in_window` 在拉黑前返回空（封面供给）→ 拉黑后返回非空（瓦片供给）；
/// 失败计数达阈值后不再增长（不盲目重试）。
#[gpui::test]
async fn w2_cover_failure_blacklist_enables_tile_fallback(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct RootProbe {
        pdf: gpui::Entity<PdfViewer>,
    }
    impl gpui::Render for RootProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div().size_full().child(self.pdf.clone())
        }
    }

    let holder: Rc<RefCell<Option<gpui::Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| minimal_viewer(cx));
        *holder.borrow_mut() = Some(pdf.clone());
        RootProbe { pdf }
    });
    cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
    cx.run_until_parked();

    // 封面失败计数注入：`collect_cover_results` 对 `res=None` 计失败。
    let cscale = cx.read(|app| {
        let v = holder.borrow().as_ref().unwrap().read(app);
        cover_scale(v.dims[0], v.page_width(), 1.0)
    });
    let drive_failure = |holder: &Rc<RefCell<Option<gpui::Entity<PdfViewer>>>>,
                         cx: &mut gpui::VisualTestContext| {
        cx.update(|_w, app| {
            holder.borrow().as_ref().unwrap().update(app, |v, _cx| {
                let (tx, rx) = mpsc::channel();
                let _ = tx.send(None::<RenderResult>);
                v.pending_cover.insert(0, (cscale, 0, 0, rx)); // 请求世代 0 == 当前（未切档）
                let _any = v.collect_cover_results(1.0);
            });
        });
    };
    drive_failure(&holder, &mut cx);
    let (f1, bl1) = cx.read(|app| {
        let v = holder.borrow().as_ref().unwrap().read(app);
        (v.cover_failures[&0], v.cover_blacklist.contains(&0))
    });
    assert_eq!(f1, 1, "第 1 次失败计数");
    assert!(!bl1, "未达阈值不拉黑");
    drive_failure(&holder, &mut cx);
    drive_failure(&holder, &mut cx);
    let (f3, bl3) = cx.read(|app| {
        let v = holder.borrow().as_ref().unwrap().read(app);
        (v.cover_failures[&0], v.cover_blacklist.contains(&0))
    });
    assert_eq!(f3, 3, "第 3 次失败计数");
    assert!(bl3, "达阈值后拉黑");

    // 拉黑后再失败 → 计数不再增长（不盲目重试封面）。
    drive_failure(&holder, &mut cx);
    let f4 = cx.read(|app| holder.borrow().as_ref().unwrap().read(app).cover_failures[&0]);
    assert_eq!(f4, 3, "拉黑后不再递增失败计数（停止盲目重试）");

    // skip_covered 翻转：拉黑前该页（封面 affordable 同密度）不派瓦片；拉黑后回退瓦片。
    // 「拉黑前」对照用**独立新鲜 viewer**（同一几何，未污染黑名单）。
    let fresh: gpui::Entity<PdfViewer> = cx.update(|_window, app| app.new(|cx| minimal_viewer(cx)));
    let (need_before, need_after) = cx.update(|window, cx| {
        let before = {
            let v = fresh.read(cx);
            v.plan_tiles_in_window(0..=0, 0, v.page_width(), 1.0, 0.0, 900.0, window)
        };
        let after = {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.plan_tiles_in_window(0..=0, 0, v.page_width(), 1.0, 0.0, 900.0, window)
        };
        (before, after)
    });
    assert!(need_before.is_empty(), "拉黑前封面供给：该页不应派瓦片");
    assert!(!need_after.is_empty(), "拉黑后回退瓦片供给：该页应派瓦片");
}

/// zoom 伪机制回归（2026-10-30，要求 2a/2b）：`plan_tiles_in_window` 的 skip_covered
/// 必须「封面在槽（cover_scale≈当前 cscale）或在途（pending_cover 含该页且密度=当前）」
/// 才成立——仅凭「封面 affordable && cover_serves_scale」就无条件跳瓦片，真机封面渲染
/// 被丢/失败/逐出而未到位（headless 单 worker 封面瞬达掩盖）时，该页瓦片也被跳 →
/// 停在低密底图、零在途、静止冻结（糊），只能靠再次缩放强制重渲。
///
/// - 2a：封面缺失（cover 槽清空、保留 0.5 preview 低清底）+ affordable + cover_serves
///   → `plan_tiles_in_window` **不再跳过**（返回该页可见瓦片，作为最终锐利供给）；
/// - 2b-在途：`pending_cover` 含该页（当前 cscale）→ 仍走 skip（不浪费瓦片）；
/// - 2b-在槽：封面在槽且 cover_scale≈当前 cscale → 仍走 skip。
#[gpui::test]
async fn zoom_missing_cover_plan_skips_only_when_cover_in_slot_or_inflight(
    cx: &mut TestAppContext,
) {
    use gpui::AppContext as _;
    use std::sync::mpsc;

    struct RootProbe {
        pdf: gpui::Entity<PdfViewer>,
    }
    impl gpui::Render for RootProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div().size_full().child(self.pdf.clone())
        }
    }

    let holder: std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<PdfViewer>>>> =
        std::rc::Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| multi_page_viewer(cx, 1));
        *holder.borrow_mut() = Some(pdf.clone());
        RootProbe { pdf }
    });
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(900.)));
    cx.run_until_parked();

    // 单页 A4 612×792pt @ PAGE_WIDTH、sf=1.0、scroll_y≈0、viewport=900 —— 封面 affordable
    // 且与瓦片同密度（cover-served）的典型低倍 regime（同 W2 回归几何）。
    let plan = |v: &PdfViewer, window: &gpui::Window| -> Vec<(usize, u32, u32, u64)> {
        v.plan_tiles_in_window(0..=0, 0, v.page_width(), 1.0, 0.0, 900.0, window)
    };
    cx.update(|window, app| {
        // 构造前置确认：该页确为 cover-served（affordable && cscale≈scale）。
        let (cscale, dim, scale) = {
            let vv = holder.borrow().as_ref().unwrap().read(app);
            let dim = vv.dims[0];
            let pw = vv.page_width();
            (cover_scale(dim, pw, 1.0), dim, render_scale(pw, 1.0, dim.0))
        };
        assert!(
            cover_affordable(dim, cscale) && crate::pdf::layout::cover_serves_scale(cscale, scale),
            "前提：封面应 affordable 且等效瓦片密度（cover-served）"
        );

        // 2a：封面缺失（默认槽位无封面、0.5 preview 低清底仍在，如清掉 cover 槽的页）
        // → 不得跳过瓦片 → plan 返回该页可见瓦片（最终锐利供给）。
        let missing = {
            let vv = holder.borrow().as_ref().unwrap().read(app);
            plan(vv, window)
        };
        assert!(
            !missing.is_empty(),
            "2a 封面缺失（无在槽/在途）不得跳过瓦片——应派当前密度 1:1 瓦片"
        );

        // 2b-在途：pending_cover 含该页（当前 cscale）→ 仍走 skip。
        holder.borrow().as_ref().unwrap().update(app, |vv, _| {
            let (_, rx) = mpsc::channel::<Option<RenderResult>>();
            vv.pending_cover.insert(0, (cscale, 0, 0, rx));
        });
        let inflight = {
            let vv = holder.borrow().as_ref().unwrap().read(app);
            plan(vv, window)
        };
        assert!(
            inflight.iter().all(|&(p, _, _, _)| p != 0),
            "2b-在途：封面在途应跳该页瓦片（不浪费）"
        );

        // 2b-在槽：封面在槽且 cover_scale≈cscale → 仍走 skip。
        holder.borrow().as_ref().unwrap().update(app, |vv, _| {
            vv.pending_cover.clear();
            vv.slots[0].cover = crate::render_image_from_bgra(vec![0u8; 4 * 8 * 8], 8, 8).ok();
            vv.slots[0].cover_scale = cscale;
        });
        let in_slot = {
            let vv = holder.borrow().as_ref().unwrap().read(app);
            plan(vv, window)
        };
        assert!(
            in_slot.iter().all(|&(p, _, _, _)| p != 0),
            "2b-在槽：封面在槽（cover_scale≈cscale）应跳该页瓦片"
        );

        // 对照：封面缺失且（S5/S2/S4 同标记）cover_scale=0 → 一律回退瓦片（不冻结）。
        holder.borrow().as_ref().unwrap().update(app, |vv, _| {
            vv.slots[0].cover = None;
            vv.slots[0].cover_scale = 0.0;
        });
        let stale = {
            let vv = holder.borrow().as_ref().unwrap().read(app);
            plan(vv, window)
        };
        assert!(
            !stale.is_empty(),
            "封面缺失（stale 标记）应回退瓦片（不冻结）"
        );
    });
}

/// A1（**S 系列双密度混叠根治，真实渲染路径**）：settle 收口期一页绝不呈现
/// 「旧密度底图 + 新密度瓦片」同帧混叠——新密度内容对「已有旧底」的页**整页一次换**，
/// 逐块渐进只保留给「从未显示过」的新页。
///
/// 复现（先红后绿）：`multi_page_viewer`（无 worker → 调度早退，状态确定性）在真实
/// 窗口渲染框架下，直接制造真实缩放收口产物的**病理三元态**——高倍页封面不可负担 →
/// `cover` 恒 `None`、旧档封面迁入 `prev_cover`（旧密度底）、瓦片按当前 `render_scale`
/// 只**部分**到达（可见组缺一格）：
/// 1) 渲染一帧 → 断言本帧**不含任何瓦片 img 元素**（`last_frame_tiles_drawn == 0`，
///    虽有部分瓦片在槽）——旧实现把部分瓦片直接挂树（红）；门控后整页只显示旧底（绿）。
/// 2) 补齐可见组缺格 → 渲染一帧 → 断言本帧瓦片 img 数 == 可见组大小且一次全到位
///    （原子换）。
/// 3) 全程 `loading_placeholder_hits` 零增长（底图链恒非空，R4）。
///
/// 判定粒度 = 渲染路径每帧实际挂入卡片 DOM 的瓦片 img 元素计数探针
/// （`last_frame_tiles_drawn`；旧底图 img 恒在 `prev_cover` 分支，两者可区分）。
/// 「组」= 可见矩形 + [`TILE_MARGIN`] 的格集（与调度 `page_visible_rect` 同源；高倍/
/// 大页整页 `rows×cols` 永不 到齐，不能作原子换门槛）。
#[gpui::test]
async fn settle_prevents_mixed_density_tiles_on_stale_cover(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    struct RootProbe {
        pdf: gpui::Entity<PdfViewer>,
    }
    impl gpui::Render for RootProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div().size_full().child(self.pdf.clone())
        }
    }

    let holder: std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<PdfViewer>>>> =
        std::rc::Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| multi_page_viewer(cx, 1));
        *holder.borrow_mut() = Some(pdf.clone());
        RootProbe { pdf }
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }

    // 读取渲染态几何（与 `build_visible_page_cards` / `schedule_tiles` 同一套数学）：
    // 当前页 + 当前 render_scale + 可见矩形（含 margin）的瓦片格集。
    let (page, group_cells, scale, total) = cx.update(|window, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let page = 0;
        let dim = v.dims[page];
        let pw = v.page_width();
        let sf = window.scale_factor();
        let scale = render_scale(pw, sf, dim.0);
        let bmp = page_bitmap_size(dim, scale);
        let disp_h = display_height(dim, pw);
        let viewport_h = f32::from(v.scroll.bounds().size.height);
        assert!(
            viewport_h > 0.0,
            "滚动容器应在渲染后布局完成：viewport_h={viewport_h}"
        );
        let scroll_y = f32::from(-v.scroll.offset().y);
        let wrap_w = v.wrap_width(window, pw);
        let rect = v
            .page_visible_rect(page, scroll_y, viewport_h, pw, wrap_w)
            .expect("第 0 页应可见");
        let (r0, c0, r1, c1) = visible_tile_range_axis(
            bmp,
            pw,
            disp_h,
            rect,
            TILE_SIZE,
            TILE_MARGIN,
            config::pdf::TILE_MARGIN_COL,
        )
        .expect("可见区应圈中瓦片格");
        let mut cells: Vec<(u32, u32)> = Vec::new();
        for row in r0..=r1 {
            for col in c0..=c1 {
                cells.push((row, col));
            }
        }
        let total = (r1 - r0 + 1) * (c1 - c0 + 1);
        (page, cells, scale, total)
    });
    assert!(total > 1, "测试页可见瓦片组应 >1 格：total={total}");
    let make_img = || render_image_from_bgra(vec![0u8; 4 * 4 * 4], 4, 4).expect("测试位图");

    // 阶段 1：制造「封面不可负担」病理三元态——旧密度底（prev_cover）+ 部分新密度瓦片。
    let hits0 = cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let slot = &mut v.slots[page];
            slot.cover = None;
            slot.cover_scale = 0.0;
            slot.prev_cover = Some(make_img());
            slot.tile_scale = scale;
            slot.tiles.clear();
            for &(row, col) in group_cells.iter().take(total as usize - 1) {
                slot.tiles.insert(
                    (row, col),
                    TileSlot {
                        image: make_img(),
                        x0: 0,
                        y0: 0,
                        w: 4,
                        h: 4,
                    },
                );
            }
        });
        ent.read(cx).obs.loading_placeholder_hits.get()
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |_v, cx| cx.notify());
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let (drawn1, partial, hits1) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.last_frame_tiles_drawn.get(),
            v.slots[page].tiles.len(),
            v.obs.loading_placeholder_hits.get(),
        )
    });
    assert!(
        partial > 0 && (partial as usize) < total as usize,
        "应存在部分瓦片（缺一格）：partial={partial} total={total}"
    );
    assert_eq!(
        drawn1, 0,
        "部分新密度瓦片在场时本帧不得绘制任何瓦片元素（同帧不混叠，宁糊不混）：partial={partial}"
    );
    assert_eq!(hits1, hits0, "底图链恒非空，过渡期不得落「加载中」（R4）");

    // 阶段 2：补齐整组瓦片 → 下帧一次全到位呈现（原子换）。
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, cx| {
            let slot = &mut v.slots[page];
            for &(row, col) in &group_cells {
                slot.tiles.entry((row, col)).or_insert(TileSlot {
                    image: make_img(),
                    x0: 0,
                    y0: 0,
                    w: 4,
                    h: 4,
                });
            }
            cx.notify();
        });
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let (drawn2, full, hits2) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.obs.last_frame_tiles_drawn.get(),
            v.slots[page].tiles.len(),
            v.obs.loading_placeholder_hits.get(),
        )
    });
    assert_eq!(
        full as usize, total as usize,
        "整组瓦片应全部在槽：full={full} total={total}"
    );
    assert_eq!(
        drawn2, total as usize,
        "整组就位后本帧应一次全量呈现全部瓦片（原子换）：drawn={drawn2} total={total}"
    );
    assert_eq!(hits2, hits0, "补齐过渡同样不得落「加载中」（R4）");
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

/// P1-16：`clear_stale_pending` 清掉「世代 < 当前 nav_gen」的在途条目时，必须一并复位
/// 对应页槽的 `mid_loading`/`thumb_loading` 标志（对齐 `invalidate_page_bitmaps_for_r8_flip`
/// 的复位姿势）——否则大跳后该页占位链永久失能（结果永不回、标志永不复位，页卡永远停
/// 「加载中」；对照清世代的 `pending_mid`/`pending_thumb` 只保证预算释放，不修槽标志）。
#[gpui::test]
async fn clear_stale_pending_resets_mid_and_thumb_loading_flags(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let v: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let mut v = multi_page_viewer(cx, 4);
            // 模拟大跳后：nav_gen 已推进到 5，页 1/2 持有世代 3（旧）的在途中清/缩略请求
            v.nav_gen = 5;
            let (_tx_mid, rx_mid) = mpsc::channel::<Option<RenderResult>>();
            v.slots[1].mid_loading = true;
            v.pending_mid.insert(1, (3, rx_mid));
            let (_tx_thumb, rx_thumb) = mpsc::channel::<Option<RenderResult>>();
            v.slots[2].thumb_loading = true;
            v.pending_thumb.insert(2, (3, rx_thumb));
            v
        })
    });
    cx.update(|app| {
        v.update(app, |v, _cx| {
            v.clear_stale_pending();
            // 旧世代在途条目按世代被清（既有语义）
            assert!(
                !v.pending_mid.contains_key(&1) && !v.pending_thumb.contains_key(&2),
                "旧世代在途条目应按世代被清"
            );
            // P1-16：被清条目对应的槽 loading 标志必须复位（大跳后占位链不永久失能）
            assert!(
                !v.slots[1].mid_loading && !v.slots[2].thumb_loading,
                "被清条目对应槽的 loading 标志应复位"
            );
        });
    });
}

/// L1.3 **停稳快进（纯状态机）**：连续 K=3 帧 |Δy|<[`STOP_DETECT_PX`] → 速度直落 Slow
/// （绕过 0.7ⁿ EMA 衰减）；单帧小位移 / 中途 ≥2px 位移帧清零计数不误触；非快速态（Slow/
/// Idle）直落无副作用（保持原档）。
#[gpui::test]
async fn stop_detection_forces_slow_after_k_small_frames(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let n = config::pdf::STOP_DETECT_FRAMES;
    let v: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let mut v = multi_page_viewer(cx, 5);
            v.speed_state = SpeedState::VeryFast;
            v.prev_fast = true;
            v
        })
    });
    cx.update(|app| {
        v.update(app, |v, _cx| {
            for _ in 0..(n - 1) {
                v.update_stop_detection(1.0);
            }
            assert_eq!(
                v.speed_state,
                SpeedState::VeryFast,
                "不足 K 帧的微停不误触（保持快速态）"
            );
            assert!(v.prev_fast, "不足 K 帧 prev_fast 不变");
            // 中途一帧 ≥2px → 计数清零；即便后面再补小帧也不直落（须重新连续 K 帧）
            v.update_stop_detection(5.0);
            for _ in 0..(n - 1) {
                v.update_stop_detection(0.0);
            }
            assert_eq!(
                v.speed_state,
                SpeedState::VeryFast,
                "中途大位移帧清零、不直落"
            );
            // 连续 K 帧小位移 → 直落 Slow
            v.update_stop_detection(0.0);
            assert_eq!(
                v.speed_state,
                SpeedState::Slow,
                "连续 K 帧小位移应直落 Slow"
            );
            assert!(!v.prev_fast, "直落 Slow 后 prev_fast 派生同步 false");
            // 已 Slow/Idle 再小帧 → 无副作用（保持原档，不误伤既有状态机）
            v.speed_state = SpeedState::Idle;
            v.prev_fast = false;
            v.update_stop_detection(0.0);
            assert_eq!(v.speed_state, SpeedState::Idle, "非快速态直落无副作用");
        });
    });
}

/// L3.2 **走廊窗口随速度扩大（纯逻辑）**：M(v)=clamp(round(v/平均页高)+1,
/// [`PREFETCH_COVER_MARGIN`], [`PREFETCH_COVER_MARGIN_MAX`])——idle v≈0 → 回落基线 2
/// （既有 idle 走廊语义不变）；中速按速度放大且单调；极高 `scroll_velocity` 封顶到 MAX。
#[gpui::test]
async fn corridor_margin_scales_with_velocity_and_clamps(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let avg_h = {
        let dims = vec![(612.0, 792.0); 21];
        let (_tops, total) = compute_layout(&dims, PAGE_WIDTH);
        total / 21.0
    };
    let read_m = |cxt: &mut TestAppContext, vel: f32| -> usize {
        cxt.update(|app| {
            let v: gpui::Entity<PdfViewer> = app.new(|cx| multi_page_viewer(cx, 21));
            v.update(app, |vv, _| vv.scroll_velocity = vel);
            v.read(app).corridor_margin()
        })
    };
    assert_eq!(
        read_m(cx, 0.0),
        config::pdf::PREFETCH_COVER_MARGIN,
        "idle 速度回落基线"
    );
    assert_eq!(read_m(cx, avg_h * 3.0), 4, "v=3×平均页高 → round(3)+1=4");
    assert_eq!(
        read_m(cx, avg_h * 6.0),
        7,
        "v=6×平均页高 → round(6)+1=7（单调放大）"
    );
    assert_eq!(
        read_m(cx, avg_h * 100.0),
        config::pdf::PREFETCH_COVER_MARGIN_MAX,
        "极高速度封顶到 MAX"
    );
}

/// L3.3 **方向感知逐出（纯状态机）**：`evict_prefetch_covers` 排序键 = `dist − dir_bonus`，
/// bonus 只给「当前滚动方向回退侧（向下滚时页号<中心）」近期过页——廊封面超 40MB 预算
/// 从「最远/无回退加成」先逐，回退侧同距离页多驻留（滚回瞬间有底图）。只影响竞争顺序，
/// 不改变任何预算；窗口外回收语义不变。
#[gpui::test]
async fn evict_prefetch_direction_bonus_keeps_return_side_longer(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let v: gpui::Entity<PdfViewer> = cx.update(|app| {
        app.new(|cx| {
            let mut v = multi_page_viewer(cx, 21);
            v.scroll_dir = 1; // 向下滚：回退侧 = 页号 < 中心
            // 每页一枚 1×1 廊封面 + 大 `prefetch_cover_scale` 使估算字节显著 > 预算
            // （21 枚 × ~5MB = ~100MB > 40MB → 强制窗内逐出，且各页字节相等 → 排序决定谁留）。
            let img = render_image_from_bgra(vec![0x20, 0x20, 0x20, 255], 1, 1).expect("位图");
            for slot in v.slots.iter_mut() {
                slot.prefetch_cover = Some(img.clone());
                slot.prefetch_cover_scale = 1.55;
            }
            v
        })
    });
    cx.update(|app| {
            v.update(app, |v, _cx| {
                let center = 10usize;
                let before: Vec<usize> = v
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.prefetch_cover.is_some())
                    .map(|(p, _)| p)
                    .collect();
                assert_eq!(before.len(), 21, "预置 21 页廊封面");
                v.evict_prefetch_covers(center);
                let retained: Vec<usize> = v
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.prefetch_cover.is_some())
                    .map(|(p, _)| p)
                    .collect();
                // 预算约束：保留的字节 ≤ 40MB（构造时每页 ~5MB → ≤8 页）；但逐出的**顺序**
                // 必须回退侧（p<10）后逐：回退侧余页数 ≥ 前向侧余页数、且**最远保留的回退侧页
                // 距中心 ≥ 最远保留的前向侧页距中心**（bonus=2 让前向侧同距离先逐）。
                let return_side: Vec<usize> =
                    retained.iter().copied().filter(|&p| p < center).collect();
                let fwd_side: Vec<usize> =
                    retained.iter().copied().filter(|&p| p > center).collect();
                assert!(retained.contains(&center), "中心页保留");
                assert!(
                    return_side.len() >= fwd_side.len(),
                    "回退侧（近期滚过的）应比前向侧多驻留：ret={return_side:?} fwd={fwd_side:?}"
                );
                let farthest_return_dist =
                    center.saturating_sub(*return_side.first().unwrap_or(&center));
                let farthest_fwd_dist = fwd_side
                    .last()
                    .copied()
                    .map(|p| p.saturating_sub(center))
                    .unwrap_or(0);
                assert!(
                    farthest_return_dist >= farthest_fwd_dist,
                    "回退侧最近保留的余页应深于（距中心 ≥）前向侧最远保留页：ret_dist={farthest_return_dist} fwd_dist={farthest_fwd_dist}"
                );
                assert!(
                    retained.len() <= 9,
                    "超预算逐出后残余应显著小于 21 页：{}",
                    retained.len()
                );
            });
        });
}

/// L3.4 **cover→tile 换档不变式**：`collect_tile_results` / `evict_tiles` 在「同密度封面在
/// 位」的页上**只弃瓦片、绝不清 cover**（PDF.js prevCanvas 同款；换档期间封面是唯一稳定
/// 底图）。调度侧 `cover→tile` 的语义翻转（瓦片兜底）不得波及在位封面。
#[gpui::test]
async fn cover_to_tile_transition_never_clears_cover(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let v: gpui::Entity<PdfViewer> = cx.update(|app| app.new(|cx| minimal_viewer(cx)));
    let (cscale, scale, bmp) = cx.update(|app| {
        let v = v.read(app);
        let s = render_scale(v.page_width(), 1.0, v.dims[0].0);
        (
            cover_scale(v.dims[0], v.page_width(), 1.0),
            s,
            page_bitmap_size(v.dims[0], s),
        )
    });
    cx.update(|app| {
        v.update(app, |v, _cx| {
            // 同密度封面 + 一枚瓦片并存（模拟换档交界状态）
            let cover = render_image_from_bgra(vec![0x30; 4], 1, 1).expect("封面位图");
            v.slots[0].cover = Some(cover);
            v.slots[0].cover_scale = cscale;
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(TileResult {
                page: 0,
                row: 0,
                col: 0,
                x0: 0,
                y0: 0,
                w: bmp.0,
                h: bmp.1,
                full_w: bmp.0,
                full_h: bmp.1,
                bgra: vec![0u8; (bmp.0 * bmp.1 * 4) as usize],
                recolor_epoch: 0,
                luma: false,
            }));
            v.pending_tiles.insert((0, 0, 0), (scale, 0, rx));
            // ① collect_tile_results：同密度封面在位 → 新到瓦片被弃、cover 绝不清除。
            let any = v.collect_tile_results(1.0);
            assert!(!any, "同密度封面在位的页其晚到瓦片应被回收（不显示）");
            assert!(
                v.slots[0].cover.is_some(),
                "换档期间 cover 不得被 collect_tile_results 清除"
            );
            assert!(
                v.slots[0].tiles.is_empty(),
                "该页瓦片不应入槽（封面已供给）"
            );
            // ② evict_tiles：同密度封面冗余清扫只清瓦片、绝不清 cover。
            v.slots[0].tiles.insert(
                (0, 0),
                TileSlot {
                    image: render_image_from_bgra(vec![0x40; 4], 1, 1).expect("瓦片"),
                    x0: 0,
                    y0: 0,
                    w: 1,
                    h: 1,
                },
            );
            v.slots[0].tile_scale = scale;
            v.slots[0].tile_bytes = 4;
            // 1d 增量账不变量：测例直接种槽位账须同步全局账（evict 的 debug 对账断言）。
            v.tile_bytes = v.slots.iter().map(|s| s.tile_bytes).sum();
            v.evict_tiles(0, 0, 1.0);
            assert!(
                v.slots[0].cover.is_some(),
                "换档期间 cover 不得被 evict_tiles 清除"
            );
            assert!(v.slots[0].tiles.is_empty(), "同密度封面冗余瓦片应被清扫");
        });
    });
}

/// H2 红测（P1 worker 泄漏 / 僵尸泵，无 pdfium 的纯调度/状态断言）：
/// **快速滚动中关闭标签页（release）后，自刷新泵必须停止**。
///
/// 根因链：`ensure_tile_pump`（tiles.rs）spawn 的循环只按 `pump_still_needed()` 判活，而
/// `pump_still_needed()` 对「已 release 视图」无防——`release()`（open.rs:551）清掉了
/// pending/zoom_armed 却**不复位** `prev_fast`/`speed_state`；滚动置 fast 态后
/// `prev_fast==true` 使 `pump_still_needed()` 恒真 → 泵以 16ms 周期继续 `refresh_windows` +
/// 强 `this: Entity` 永不 drop（僵尸泵）。
///
/// 断言：已打开视图置于 fast 态后 `pump_still_needed()` 为 true（泵应出帧）；调用
/// `release()`（shell 关标签页的等价关闭路径）后 `pump_still_needed()` 必须回落 false。
/// 修复前 release 未复位 fast 态 → 仍 true → 红。
#[gpui::test]
async fn release_stops_fast_state_pump(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    // 窗口宿主：把（不触碰 pdfium 的）minimal viewer 渲染进真实布局窗口，令
    // `scroll.bounds()` 拿到真实视口（>0）——否则 `pump_still_needed` 的「已加载且
    // 视口 0」分支恒真，会污染本用例隔离出的 `prev_fast` 因子。
    struct PumpProbe {
        pdf: gpui::Entity<PdfViewer>,
    }
    impl Render for PumpProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            gpui::div().size_full().child(self.pdf.clone())
        }
    }

    let holder: Rc<RefCell<Option<gpui::Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| minimal_viewer(cx));
        *holder.borrow_mut() = Some(pdf.clone());
        PumpProbe { pdf }
    });
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    // 让页列（含 track_scroll 容器）完成一次真实布局，scroll.bounds 落到视口尺寸。
    for _ in 0..3 {
        let _ = cx.update(|w, _| w.refresh());
        cx.run_until_parked();
    }
    // 前提 1：视口已布局（>0），加载分支不把 pump_still_needed 永久拉真。
    let vh = cx.update(|_, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .scroll
            .bounds()
            .size
            .height
            .as_f32()
    });
    assert!(vh > 0.0, "视口应已布局：vh={vh}");

    // 模拟快速滚动：置 fast 态（`update_fast_flag` 的等价终态：speed_state=Fast +
    // prev_fast=true 两者恒同步）。
    cx.update(|_, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _c| {
            v.speed_state = SpeedState::Fast;
            v.prev_fast = true;
        });
    });
    // 前提 2：release 前泵应仍需运行（快速滚动中持续出帧清尾）。
    let before = cx.update(|_, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pump_still_needed()
    });
    assert!(before, "快速滚动中 pump_still_needed 应为 true");

    // 关闭标签页等价路径：release()
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, c| v.release(window, c));
    });
    // 断言：release 后 pump_still_needed() 必须为 false（泵应停）。
    // 修复前 release 未复位 prev_fast、pump_still_needed 又未防「已 release 视图」→ 仍 true → 红。
    let after = cx.update(|_, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pump_still_needed()
    });
    assert!(
        !after,
        "release 后 pump_still_needed 应为 false（僵尸泵：release 未复位 prev_fast 且 \
             pump_still_needed 未防已释放视图）"
    );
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

/// env `VUICK_PDF_FIT_WIDTH` 解析纯函数（K215：判别锁解析值，勿只靠整链字节对拍）：未设
/// → None（回落 [`config::pdf::FIT_WIDTH`] 默认）；`0` → 强制 contain；其它 → fit-width。
#[test]
fn fit_width_env_parse_pure_values() {
    use std::ffi::OsStr;
    assert_eq!(
        super::fit_width_from_env_value(None),
        None,
        "未设应回落默认"
    );
    assert_eq!(
        super::fit_width_from_env_value(Some(OsStr::new("0"))),
        Some(false),
        "0 强制 contain"
    );
    assert_eq!(
        super::fit_width_from_env_value(Some(OsStr::new("1"))),
        Some(true),
        "1 → fit"
    );
    assert_eq!(
        super::fit_width_from_env_value(Some(OsStr::new("true"))),
        Some(true),
        "true → fit"
    );
    assert_eq!(
        super::fit_width_from_env_value(Some(OsStr::new("anything"))),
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

/// **D2 单源红测（K153/K201，2026-12-02）**：分页 contain-fit 封顶（`cell_w` 被视口高×
/// min_ar 截断，`cell_h ≠ 纯宽高比派生`）时，evict 组齐判定
/// （`clear_zoom_bases_when_group_complete`）的瓦片**纵轴窗口**必须与 schedule/budget
/// （`plan_tiles_in_window`/`update_tile_budget_and_degrade`）共用同一 `disp_h` 真源
/// （`page_card_display_size(page).1` = `paged_display_rect.h`）。旧 evict 自推
/// `display_height(dim, card_w)` 忽略分页表达层的 `cell_h` 修正（宽轴 snap 量化使两路
/// `disp_h` 逐值不同）→ 按 schedule 窗口铺满瓦片时 evict 组齐判定失败（zoom_base 不清、
/// 屏显停在旧密马赛克、settle 永不收口）。修复改走 `page_tile_window` 单一几何链 →
/// 窗口一致 → 清。**撤修复=红**（K201 判别式）。
///
/// 夹具说明：合成分页布局把 `cell_h` 注入为离纯宽高比派生 ≥1 瓦片行（真实几何两路差仅
/// snap 量化 ≤0.5 设备 px、不越瓦片行界，无法用真实布局制造可观测行差）——注入放大到
/// 可观测，锁「结构性同源」：防未来 `cell_h` 公式演化（行高封顶/DPI 量化）时 evict
/// 自推路径静默分叉（K153 封口）。
#[gpui::test]
async fn evict_zoom_base_group_complete_uses_schedule_disp_h(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 2]);
    // ① 切 Facing 并让 ensure 用真实视口建一次分页快照（指纹落位，后续注入不被重建）。
    cx.update(|_window, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.page_mode = PageMode::Facing;
        });
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // ② 注入合成分页布局：cell_w=2000（宽幅卡 → 页位图 6-12 行，远离行号 clamp，两路
    // disp_h 差 ≥1 瓦片行可观测）、cell_h=5000（= 纯宽高比派生 display_height≈2832 的
    // ~1.8 倍，schedule 窗仅 ~1 行 → evict 旧自推窗严格更大）。zoom/scale_factor 冻结 1.0；
    // `PagedFingerprint`（dims/viewport/cols/fit_width）不变 → ensure 不重建、注入持续生效。
    cx.update(|_window, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            v.zoom = 1.0;
            v.scale_factor = 1.0;
            *v.paged_layout_cell.borrow_mut() = Some(std::sync::Arc::new(PagedLayout {
                cols: 2,
                rows: 1,
                h_gap: PAGED_GAP_X,
                v_gap: PAGED_GAP_Y,
                padding: 0.0,
                row_top: vec![0.0],
                row_page_start: vec![0, 2],
                cell_w_per_row: vec![2000.0],
                cell_h: vec![5000.0, 5000.0],
                left_pad_per_row: vec![0.0],
                spread_max: 2.0 * 2000.0 + PAGED_GAP_X,
                total_height: 5000.0,
            }));
        });
    });
    // ③ 读几何：schedule 真源 vs 旧 evict 自推（前置判别：旧自推窗须严格 ⊇ schedule 窗
    // 且 ≠ ——否则红测无判别力，K201）。
    let (card_w, disp_h_sched, scale, range_sched, range_evict_old) = cx.update(|window, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let page = 0usize;
        let dim = v.dims[page];
        let card_w = v.page_card_display_w(page);
        let disp_h_sched = v.page_card_display_size(page).1;
        let scale = render_scale(card_w, v.scale_factor, dim.0);
        let bmp = page_bitmap_size(dim, scale);
        let viewport_h = f32::from(v.scroll.bounds().size.height);
        let scroll_y = f32::from(-v.scroll.offset().y);
        let wrap_w = v.wrap_width(window, v.page_width());
        let rect = v
            .page_visible_rect(page, scroll_y, viewport_h, v.page_width(), wrap_w)
            .expect("页 0 应可见");
        let range_sched = visible_tile_range_axis(
            bmp,
            card_w,
            disp_h_sched,
            rect,
            TILE_SIZE,
            TILE_MARGIN,
            config::pdf::TILE_MARGIN_COL,
        )
        .expect("schedule 窗应非空");
        // 旧 evict 自推公式（`display_height(dim, card_w)`，撤修复=红判别式）。
        let range_evict_old = visible_tile_range_axis(
            bmp,
            card_w,
            display_height(dim, card_w),
            rect,
            TILE_SIZE,
            TILE_MARGIN,
            config::pdf::TILE_MARGIN_COL,
        )
        .expect("旧 evict 窗应非空");
        (card_w, disp_h_sched, scale, range_sched, range_evict_old)
    });
    assert!(
        range_evict_old.0 <= range_sched.0
            && range_evict_old.2 >= range_sched.2
            && range_evict_old != range_sched,
        "前置判别（K201）：旧 evict 自推窗应严格 ⊇ schedule 窗（注入 cell_h 使两路分道）：\
             sched={range_sched:?} evict_old={range_evict_old:?} sched_disp_h={disp_h_sched} \
             evict_disp_h={}（未分道 → 需调夹具）",
        display_height((793.0, 1123.0), card_w),
    );
    // ④ 按 schedule 窗口铺满瓦片 + 置 zoom_base 非空（D2 过渡活基）→ 调用 evict 组齐
    //    收口：disp_h 同源时（schedule 窗已铺满）zoom_base 应被清。
    let make_img = || render_image_from_bgra(vec![0u8; 4 * 4 * 4], 4, 4).expect("测试位图");
    cx.update(|_window, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            let slot = &mut v.slots[0];
            slot.tile_scale = scale;
            slot.tiles.clear();
            let (r0, c0, r1, c1) = range_sched;
            for row in r0..=r1 {
                for col in c0..=c1 {
                    slot.tiles.insert(
                        (row, col),
                        TileSlot {
                            image: make_img(),
                            x0: 0,
                            y0: 0,
                            w: 4,
                            h: 4,
                        },
                    );
                }
            }
            slot.zoom_base = vec![
                TileSlot {
                    image: make_img(),
                    x0: 0,
                    y0: 0,
                    w: 4,
                    h: 4,
                },
                TileSlot {
                    image: make_img(),
                    x0: 0,
                    y0: 0,
                    w: 4,
                    h: 4,
                },
            ];
            slot.zoom_base_scale = 2.0;
        });
    });
    let cleared = cx.update(|window, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let viewport_h = f32::from(v.scroll.bounds().size.height);
            let scroll_y = f32::from(-v.scroll.offset().y);
            v.clear_zoom_bases_when_group_complete(
                0,
                1,
                scroll_y,
                viewport_h,
                v.page_width(),
                v.scale_factor,
                window,
            );
        });
        ent.read(cx).slots[0].zoom_base.is_empty()
            && ent.read(cx).slots[0].zoom_base_scale.abs() <= 1e-4
    });
    assert!(
        cleared,
        "按 schedule 窗口铺满瓦片且 disp_h 同源时，evict 组齐应清 zoom_base（撤修复=红）：\
             sched_disp_h={disp_h_sched} range={range_sched:?}"
    );
}

/// **D4/T4 封面服务清基判别（K201）**：低/中倍 cover-served 页（**无瓦片**）armed 期残留的
/// `zoom_base` 恒无「新瓦片组齐」可等（`clear_zoom_bases_when_group_complete` 原只认组齐 →
/// 旧马赛克**永久泄漏**，T4 场景，原测试靠手动清基兜底）——现场改按「当前密度封面已在位」
/// （[`crate::pdf::layout::cover_serves_scale`]，与渲染门同判据）直接清：封面本身是不透明整页底
/// （宁糊不露画布）。测试造「无瓦片 + 当前密度 cover 在 + zoom_base 残留」槽 → 应被清。
/// **判别式：撤掉 evict 的 cover-served 分支 → 无瓦片页 zoom_base 残留未被清 → 红。**
#[gpui::test]
async fn evict_zoom_base_cleared_when_cover_served(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 2]);
    let make_img = || render_image_from_bgra(vec![0u8; 4 * 4 * 4], 4, 4).expect("测试位图");
    // 页 0：低倍 cover-served（无瓦片）+ 残留 zoom_base（缩出高倍途经带、cover 已回位，T4 场景）。
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let card_w = v.page_card_display_w(0);
            let dim = v.dims[0];
            let scale = render_scale(card_w, v.scale_factor, dim.0); // 当前显式密度
            let s0 = &mut v.slots[0];
            s0.tile_scale = scale;
            s0.tiles.clear();
            s0.cover = Some(make_img()); // 当前密度封面在位（cover-served、无瓦片）
            s0.cover_scale = scale;
            s0.zoom_base = vec![TileSlot {
                image: make_img(),
                x0: 0,
                y0: 0,
                w: 4,
                h: 4,
            }];
            s0.zoom_base_scale = 2.0;
        });
    });
    let cleared = cx.update(|window, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let viewport_h = f32::from(v.scroll.bounds().size.height);
            let scroll_y = f32::from(-v.scroll.offset().y);
            v.clear_zoom_bases_when_group_complete(
                0,
                1,
                scroll_y,
                viewport_h,
                v.page_width(),
                v.scale_factor,
                window,
            );
        });
        ent.read(cx).slots[0].zoom_base.is_empty()
            && ent.read(cx).slots[0].zoom_base_scale.abs() <= 1e-4
    });
    assert!(
        cleared,
        "D4/T4：低倍 cover-served 页残留 zoom_base 应按当前密度封面清基（撤 cover-served 分支 = 红）"
    );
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
    let legacy = super::dims_fnv_hash(&dims);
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
    let again = GridFingerprint::of(dims.len(), super::dims_fnv_hash(&dims), GRID_CARD_WIDTH, 1000.0);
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

// ---- 模式切换轻过渡覆盖层（B1, 2026-12-01）：Continuous↔Facing 直切防白 ----

/// **判别 D-switch（K173）：切换覆盖层内容恒为图（宁糊不白）而非白卡占位**。翻转
/// Continuous→Facing 时（真实 flip 非网格、无 reduce_motion），覆盖层在 SwitchHold 窗口
/// 在场，有读侧底图的页必须画 Image（`pdf-switch-page-{i}`）而非纸白占位
/// （`pdf-switch-ph-{i}` 缺席）；`SWITCH_HOLD_MS` cap 到点后覆盖层自动摘除。
/// 判别 = 把覆盖层渲染改回「始终白卡占位」（或跳过 page_base_image 兜底）→ 页 0
/// 出现 `pdf-switch-ph-0` → 红。
#[gpui::test]
async fn switch_overlay_shows_image_not_paper_and_auto_removes(cx: &mut TestAppContext) {
    // 4 页 100×100：连续窗内全可见（from 带 = 0..4）。仅页 0 注入读侧低清缩略图
    // （宁糊不白：低清 > 白卡）；面向带行 0 = 页 0,1，页 1 无图 → 目标带未全就绪 → 覆盖层
    // hold 到 cap（供断言「覆盖层在场 + 页 0 为 Image」）。撤 page_base_image 兜底 = 红。
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.slots[0].thumb =
                Some(render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图"));
        });
    });
    // 真实翻转（Continuous→Facing）：应先建轻过渡覆盖层会话。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    let active = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active,
        "连续→双页真实翻转应建轻过渡覆盖层（撤 begin_switch_overlay = 红）"
    );
    let p0_img = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_image(0)
    });
    assert!(
        p0_img.is_some(),
        "页 0 有读侧缩略图 → 覆盖层内容必须为 Image（宁糊不白，非白卡）——撤 page_base_image 兜底 = 红"
    );
    // 渲染首帧：覆盖层在场、页 0 为 Image（无 ph-0 白卡占位）——外部页 1 无图 legit 纸白除外。
    let _ = cx.refresh();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("pdf-switch-overlay").is_some(),
        "SwitchHold 窗口覆盖层应在场"
    );
    assert!(
        cx.debug_bounds("pdf-switch-page-0").is_some(),
        "页 0 覆盖层页元素应在场"
    );
    assert!(
        cx.debug_bounds("pdf-switch-ph-0").is_none(),
        "页 0 有底图必须画 Image 而非白卡占位（宁糊不白语义翻转）——若改回白卡 = 红"
    );
    // 推过 SWITCH_HOLD_MS + SWITCH_UNVEIL_MS（400+400=800ms，Path-K 像素等价静候）→
    // 覆盖层自动摘除（grace 到点，无输入也收敛）。隐含校验：headless 「refresh 排的帧
    // 有时不跑」→ 循环推进直到某帧真跑了（此刻状态已移除、且该帧 render 顶部 pump 先
    // 摘除 → 同帧 DOM 无覆盖层，debug_bounds 必 None）。
    // 注：thumb-only 就绪恒 false（A1：就绪=cover 服务当前密度）→ 只能靠 grace，advance
    // 须 ≥ SLIDE+UNVEIL 值。无「死等 cap 硬切」：滑动到位后 grace 兜底。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(850));
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "SLIDE+UNVEIL grace 到点覆盖层应自动摘除（撤 grace/泵续拍 = 红）"
    );
    assert!(
        cx.debug_bounds("pdf-switch-overlay").is_none(),
        "覆盖层元素随会话摘除（移除帧同帧重绘，无残留遮罩）"
    );
}

/// **判别 D-switch-reduce-motion：reduce_motion 下不建覆盖层（直切）**——`begin_switch_overlay`
/// 首查 `cx.reduce_motion()`，与 slider/键盘直切语义一致（无覆盖层、无 on_next_frame 续拍）。
/// 判别 = 撤 reduce_motion 门 → 翻转后覆盖层在场（活跃）→ 红。
#[gpui::test]
async fn switch_reduce_motion_skips_overlay(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(true);
            v.set_page_mode(PageMode::Facing, vcx);
        });
    });
    let active = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active,
        "reduce_motion 下切换应直切（不建覆盖层）——撤 reduce_motion 门 = 红"
    );
}

/// **A1 判别（K201/反假绿）：就绪谓词=「服务目标当前密度」的 cover，旧密度 cover 不得
/// 触发早退摘罩**。4 页正方形（1200×1200pt）1000×700 视口：连续页宽 = `base_w`(840) →
/// 密度 `render_scale(840,1,1200)=0.7`（< MAX_RENDER_SCALE cap）；Facing cell_w≈479.5 →
/// 密度 `render_scale(479.5,1,1200)=0.5`（钳下限）——两密度可判别（K177：期望值由
/// `render_scale` 公式推导，非拍脑袋）。撤谓词收紧（任一档 base is_some 即就绪）→ 注入
/// 旧密度 cover 即满足 `switch_body_base` → overlay 立即摘 → 红。
#[gpui::test]
async fn switch_ready_requires_new_density_cover(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 翻转前：捕获「连续（旧）密度」作为旧密度 cover_scale 注入用。数值演算：
    //   continuous page_card_display_w = page_width()=snap(840×1,1)=840、dim0.0=1200
    //   → render_scale(840,1,1200)=clamp(0.7,0.5,min(1.5,16)=1.5)=0.7
    let old_cscale = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0)
    });
    // 真实翻转 Continuous→Facing：建轻过渡覆盖层。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    // 等若干帧让 Facing 布局装配（switch_visible_band 帧 2+ 才 Some）——期间无任何 cover，
    // 就绪恒 false（时序陷阱：Facing 首帧 band None 靠 cap，A1 不加额外帧）。
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 注入**旧密度** cover（全带页：0..dims）：overlay 有图了，但就绪（服务 Facing 当前密度）
    // 仍恒 false → 多帧后覆盖层依旧在场。
    let old_img = render_image_from_bgra(vec![0x21; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].cover = Some(old_img.clone());
                v.slots[p].cover_scale = old_cscale;
            }
        });
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let active = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        assert!(
            active,
            "旧密度 cover 不得触发早退摘罩（就绪=服务当前密度 cover；撤 A1 就绪收紧 = 红）"
        );
    }
    // 注入**新密度** cover（= 当前 Facing 密度 render_scale(page_card_display_w(0),sf,dims[0].0)）
    // → 目标带全部页服务当前密度 → 下帧摘罩。
    let (new_cscale, n) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
            v.dims.len(),
        )
    });
    assert!(
        (new_cscale - old_cscale).abs() > 0.1,
        "前置：新旧密度须可判别（new={new_cscale:.3} old={old_cscale:.3}——夹具/几何变化则重推密度）"
    );
    let new_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(new_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    // Path-K：先推过 SLIDE（400ms）让滑动到位（progress ≥ 1）——就绪谓词只是「早退」
    // 阈值，滑动未到位不摘（撤 progress_full 门 = 该帧就摘 = 红）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(420));
    // 下帧摘罩（headless「refresh 排的帧有时不跑」→ 循环推进直到某帧真跑、状态已移除）。
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "新密度 cover 全部在位 + 滑动到位 → 就绪摘罩（撤 A1 就绪收紧 = 红）"
    );
}

/// **A1 判别：只注 thumb（无 cover）→ 就绪恒 false → 覆盖层 hold 到 cap**。全带页注入
/// thumb（每页 `switch_body_base` 有图、宁糊不白），但就绪谓词要求「cover 服务当前密度」
/// → 恒 false。判别 = 撤谓词收紧（任一档 base is_some 即就绪）→ thumb 也算 base → 立即摘
/// → 红。
#[gpui::test]
async fn switch_ready_thumb_only_holds_to_cap(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // **翻转前**给全带页注入 thumb（无 cover）：`begin_switch_overlay` 捕捉时读侧底图链即
    // 有 thumb（overlay 页 0 内容 = thumb 图，宁糊不白），但就绪谓词 = cover 服务当前密度
    // → 翻转后恒 false。
    let img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let (active, p0_img) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.switch_overlay_active(), v.switch_overlay_page_image(0))
        });
        assert!(
            active,
            "只 thumb 无 cover → 就绪恒 false（就绪=cover 服务当前密度；撤 A1 = thumb 即摘 = 红）"
        );
        assert!(
            p0_img.is_some(),
            "thumb 宁糊不白：overlay 页 0 应有图（非纸白）"
        );
    }
}

/// **A2 判别：cap 自 96ms 提升到 400ms——advance 100ms 仍活跃、advance 至新 cap+余量才摘**。
/// thumb-only（全带注 thumb、无 cover）→ 就绪恒 false → 唯一摘罩通道是 cap。判别 = cap 未
/// 提升（96ms）→ 100ms 即摘 → 红（同步既有 `switch_overlay_shows_image_...` 的 advance 断言）。
#[gpui::test]
async fn switch_hold_cap_extends_beyond_96ms(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let img = render_image_from_bgra(vec![0x32; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    // advance 100ms → dt=100 < SLIDE(400) → 覆盖层仍活跃（滑动未到位；旧 cap=96ms 则
    // 此帧已摘 = 红）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    let _ = cx.refresh();
    cx.run_until_parked();
    let active_at_100 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_at_100,
        "advance 100ms（< SLIDE 400ms）覆盖层应仍活跃（cap 未提升 = 红）"
    );
    // advance 到 SLIDE+UNVEIL 余量（100+750=850 > 800）→ grace 到点摘罩。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(750));
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "advance 超 SLIDE+UNVEIL(800ms) 覆盖层应自动摘除（撤 grace/to_rect 活求 = 红）"
    );
}

/// **A3 判别：pump 续拍 merge 新带页进 overlay——Facing→Continuous 时新带含旧带外页，
/// 帧 2+ 后 `switch_overlay_pages()` 覆盖新带全部页（含旧带外页）**。10 页竖长页
/// （600×1200pt）：Facing 首屏带 = 行 0 仅页 0-1（cell_h≈959>视口 700）；Continuous
/// keep_window(±MARGIN=3) = [0,3] → 新带含旧带外页 {2,3}（K177：几何由
/// `switch_visible_band_for_test` 实算、不自揣测）。判别 = 撤 pump merge → 新带页不在
/// overlay → 红。
#[gpui::test]
async fn switch_overlay_covers_new_band_pages(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(600.0, 1200.0); 10]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 先进 Facing、pump 使布局装配，捕获 from（Facing）带。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let old_band = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_visible_band_for_test(PageMode::Facing)
    });
    let (os, oe) = old_band.expect("Facing 布局装配后带应可算");
    // Facing→Continuous 翻转：建 overlay（from 带 = Facing），pump 帧 2+ 触发 A3 merge。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (new_band, pages, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_visible_band_for_test(PageMode::Continuous),
            v.switch_overlay_pages(),
            v.switch_overlay_active(),
        )
    });
    assert!(active, "无 cover → 覆盖层应仍 hold（断言窗口在场）");
    let (ns, ne) = new_band.expect("切换后 Continuous 新带应可算");
    for p in ns..=ne {
        assert!(
            pages.contains(&p),
            "overlay 应含新带页 {p}（A3 merge；撤 A3 = 新进页不在册 = 红）"
        );
    }
    let outside: Vec<usize> = (ns..=ne).filter(|&p| p < os || p > oe).collect();
    assert!(
        !outside.is_empty(),
        "前置：Continuous 新带应含 Facing 旧带外页（判别有意义）——old={old_band:?} new={new_band:?}"
    );
    for p in outside {
        assert!(
            pages.contains(&p),
            "旧带外页 {p} 应被 A3 merge 进 overlay（撤 A3 = 红）"
        );
    }
}

/// **Path-K 诊断（Facing→Continuous 闪帧，2026-12-02 用户新报）**：合成夹具逐帧采样，
/// 断言「无任何闪帧」——①slide 期每个与窗口相交的 overlay 页必有图（img=None = 纸白占位）；
/// ②摘罩帧目标（Continuous）带每页须服务当前密度（旧 Facing 封面被拉伸 = 切换糊）。
/// 无 pdfium（worker=None）→ 手工注入封面模拟真实 app 已调度态：Facing 带 + 邻近带为
/// Facing 密度 cover（app 长期双页态的真实缓存）；`set_page_mode(Continuous)` 后 pump 若干
/// 帧（simulate worker 已把 Continuous 带的新密度 cover 排到位），观察摘罩帧是否服务密度。
/// DIAG 打印汇总；判别 = 撤 ready 谓词 / page_base_chain 单源导致摘罩过早 / img 纸白。
/// 修复（2026-12-02）：A3 在 `restore_pending` 未落地首帧跳过（旧滚动算出非目标带无图页 →
/// 纸白），white_frames 恒空。
#[gpui::test]
async fn facing_to_continuous_no_flash_frames(cx: &mut TestAppContext) {
    // 40 页 A4，视口 1000×700，sf=1（Facing cell≈479、连续 page_width≈840 → 密度可判别）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 进 Facing、装配布局、滚到第 20 页（中间页）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (fb, fdens) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let band = v.switch_visible_band_for_test(PageMode::Facing);
        let d = if let Some(&(s, _)) = band.as_ref() {
            v.dims
                .get(s)
                .map(|dim| render_scale(v.page_card_display_w(s), v.scale_factor, dim.0))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        (band, d)
    });
    let (fs, fe) = fb.expect("Facing 布局装配后带应可算");
    eprintln!("[DIAG] facing band=({fs},{fe}) density={fdens:.3}");
    // 注入 Facing 密度 cover：带 + 邻近 ±6 页（模拟双页态真实调度窗已缓存）。
    let fimg = render_image_from_bgra(vec![0x41; 4 * 8 * 8], 8, 8).expect("Facing 封面");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| {
                let lo = fs.saturating_sub(6);
                let hi = (fe + 6).min(v.dims.len());
                for p in lo..hi {
                    v.slots[p].cover = Some(fimg.clone());
                    v.slots[p].cover_scale = fdens;
                }
            });
    });
    // 真实翻转 Facing→Continuous：建轻过渡覆盖层。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    // DIAG：翻转后立即读 restore_pending / reading_progress（验证 restore 是否被设置）。
    cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        eprintln!(
            "[DIAG] after flip: page_mode={:?} restore_pending={:?} reading_progress={:?} scroll_y={:.0}",
            v.page_mode(),
            v.restore_pending,
            v.reading_progress(),
            f32::from(-v.scroll.offset().y)
        );
    });
    // 逐帧泵 + 采样（slide 期，帧起始 Continuous 封面尚未回填，只有 Facing 封面在位）；
    // fr==6（~200ms，滑动中段）注入 Continuous 带新密度 cover（模拟 worker 已就位）。
    let mut white_frames: Vec<String> = Vec::new();
    let mut removed = false;
    let mut removed_at = 0usize;
    let mut uncover_ok = true;
    let mut uncover_detail = String::new();
    let mut injected = false;
    for fr in 0..48 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(33));
        let _ = cx.refresh();
        cx.run_until_parked();
        if fr == 6 && !injected {
            injected = true;
            let cimg =
                render_image_from_bgra(vec![0x51; 4 * 8 * 8], 8, 8).expect("Continuous 封面");
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, _cx| {
                        if let Some((bs, be)) =
                            v.switch_visible_band_for_test(PageMode::Continuous)
                        {
                            let d = render_scale(
                                v.page_card_display_w(bs),
                                v.scale_factor,
                                v.dims[bs].0,
                            );
                            for p in bs..=be {
                                v.slots[p].cover = Some(cimg.clone());
                                v.slots[p].cover_scale = d;
                            }
                        }
                    });
            });
        }
        let (active, white) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let white: Vec<usize> = v
                .switch_overlay_pages()
                .iter()
                .filter(|p| {
                    v.switch_overlay_page_image(**p).is_none()
                        && v.switch_overlay_page_rect(**p).map_or(false, |r| {
                            r.x < 1000.0 && r.x + r.w > 0.0 && r.y < 700.0 && r.y + r.h > 0.0
                        })
                })
                .copied()
                .collect();
            if fr == 0 {
                let cband = v.switch_visible_band_for_test(PageMode::Continuous);
                let rows: Vec<String> = v
                    .switch_overlay_pages()
                    .iter()
                    .map(|p| {
                        format!(
                            "p{p}:img={} f={:?} t={:?} cur={:?}",
                            v.switch_overlay_page_image(*p).is_some(),
                            v.switch_overlay_page_from_rect(*p),
                            v.switch_overlay_page_to_rect(*p),
                            v.switch_overlay_page_rect(*p),
                        )
                    })
                    .collect();
                eprintln!(
                    "[DIAG] fr=0: active={} cband={cband:?} scroll_y={:.0} pw={:.0} tops20={:?} total={:.0} disp_h20={:.0} scroll_bounds={:?} rows: {}",
                    v.switch_overlay_active(),
                    f32::from(-v.scroll.offset().y),
                    v.page_width(),
                    v.page_tops.get(20),
                    v.total_height,
                    display_height(v.dims[20], v.page_width()),
                    v.scroll.bounds(),
                    rows.join(" | ")
                );
            }
            (v.switch_overlay_active(), white)
        });
        if !active && !removed {
            removed = true;
            removed_at = fr;
            // 摘罩帧：目标带是否全部服务当前密度。
            let (bad, d) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                if let Some((bs, be)) = v.switch_visible_band_for_test(PageMode::Continuous) {
                    let d = render_scale(
                        v.page_card_display_w(bs),
                        v.scale_factor,
                        v.dims[bs].0,
                    );
                    let bad: Vec<usize> = (bs..=be)
                        .filter(|&p| {
                            let s = &v.slots[p];
                            !(s.cover.is_some() && (s.cover_scale - d).abs() <= 1e-4)
                        })
                        .collect();
                    (Some(bad), d)
                } else {
                    (None, 0.0)
                }
            });
            if let Some(bad) = bad {
                if !bad.is_empty() {
                    uncover_ok = false;
                    uncover_detail =
                        format!("摘罩帧目标带未服务 Continuous 密度 pages={bad:?} density={d:.3}（旧 Facing 封面被拉伸=闪糊）");
                    eprintln!("[DIAG] @fr={fr} UNCOVER-FLASH: {uncover_detail}");
                } else {
                    uncover_detail =
                        format!("摘罩帧目标带全部服务 density={d:.3}，OK");
                    eprintln!("[DIAG] @fr={fr} uncover OK：{uncover_detail}");
                }
            }
        } else if !white.is_empty() {
            white_frames.push(format!("fr{fr}:p{white:?}"));
            // DIAG：白页的 cur 与当前 Continuous 滚动偏移（验证确实是「A3 在 restore 前按旧
            // 滚动 merge 的非目标带页」）。
            let probe = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sc = f32::from(-v.scroll.offset().y);
                let p5 = v.switch_overlay_page_rect(5);
                let p6 = v.switch_overlay_page_rect(6);
                (sc, p5, p6)
            });
            eprintln!(
                "[DIAG] @fr={fr} white={white:?} scroll_y={:.0} p5cur={:?} p6cur={:?}",
                probe.0, probe.1, probe.2
            );
        }
    }
    eprintln!(
        "[DIAG] Facing→Continuous fs={fs} fe={fe} fdens={fdens:.3} removed_at≈{removed_at} \
         white_frames={white_frames:?} {uncover_detail}"
    );
    assert!(removed, "覆盖层应最终摘除（grace/就绪）");
    assert!(
        white_frames.is_empty(),
        "slide 期不应出现与窗口相交的纸白 overlay 页（宁糊不白）：{white_frames:?}"
    );
    assert!(uncover_ok, "{uncover_detail}");
}

/// **正式回归（原诊断红测改造，2026-12-02）：Facing→Continuous「位置抖动/重影/对不齐」**。
///
/// 真机时序 = `ensure_window` 顶部 `pump_switch_overlay`（ensure.rs:16）**先**于
/// `apply_restore_pending`（ensure.rs:202）→ 翻转**首帧** overlay 的 `to_rect` 若按**旧 Facing
/// 滚动**算（撤修复），`cur = mix(from,to_stale,s)` 滑向错误远端（本夹具 ≈+17061px），restore
/// 落地后次帧 `to` 校正、`cur` 非单调回跳 ≈−329px → 同一页在 overlay 与 body 两处错位显示
/// ≈1 帧 = **重影/对不齐碎闪**。
///
/// 修复（2026-12-02）：pump 在 `restore_pending` 置位期用**投影滚动**
/// （`switch.rs::restore_target_scroll_y`，与 `apply_restore_pending` 连续分支逐式一致）算每页
/// `to`/可见带 → 翻转首帧 overlay 几何 == 落地后 body 几何，全程 `cur` 单调、零错位帧。
///
/// 合成夹具 worker=None → `ensure_window` 在 restore 之前提前 return（ensure.rs:104）→ restore
/// 永不自动落地。本测试**手工复刻真机时序**：翻转后第 1 帧泵完（`restore_pending` 仍置位）注入
/// `apply_restore_pending` 连续分支同款滚动（镜像 ensure.rs：`sy = top[page] + frac·disp_h`，
/// clamp `total_height`）**并清 `restore_pending`**，逐帧采样每 overlay 页 `from/to/cur`。
///
/// 断言（每帧、每可见页）：
/// ① `to.y` 与「body 期望 y」（该页在连续布局按投影/当前滚动的显示 y =
///    `snap(page_tops[p] + sy, sf) − 2·sy`，与 body `build_visible_page_cards` 放置公式同源、
///    独立于 overlay getter——K153 防镜像假绿）偏差 ≤ 2px——撤修复（`to` 首帧回旧滚动
///    ≈+17061px）= 偏差 >2px = 红（判别式）。
/// ② `cur.y` 沿 from→to 方向逐帧单调（非回跳）且不得越出 [from,to] 段——撤修复（`cur` 先向
///    stale-to 滑、被正确 `to` 拉回 ≈−329px）= 红。
/// ③ 滑动到位后 `cur.y` 收敛到 `to.y` == body 期望 y（摘罩即 body 位置、零跳）。
#[gpui::test]
async fn facing_to_continuous_position_jitter_diag(cx: &mut TestAppContext) {
    // 40 页 A4（与 no_flash 同口径），视口 1000×700，sf=1。
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 滚到中间页（第 20 页 = index 19）顶对齐。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 翻转前捕获：Facing 当前滚动 + 连续分支 restore 目标滚动（镜像 ensure.rs 连续分支，
    // 与 switch.rs `restore_target_scroll_y` 同式——body 期望 y 的滚动真值）。
    let (sy_facing, sy_target) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let sy_facing = f32::from(-v.scroll.offset().y);
        let (page, frac, _z) = v.reading_progress().expect("Facing 阅读进度");
        let k = page.min(v.dims.len().saturating_sub(1));
        let disp_h = display_height(v.dims[k], v.page_width()).max(1.0);
        let top = v.page_tops.get(k).copied().unwrap_or(0.0);
        let sy_target = (top + frac.clamp(0.0, 1.0) * disp_h).min(v.total_height.max(0.0));
        (sy_facing, sy_target)
    });
    assert!(
        (sy_target - sy_facing).abs() > 1000.0,
        "前置：Facing→Continuous restore 投影滚动应显著移动（判别有意义）Δ={:.0}px",
        sy_target - sy_facing
    );
    // 真实翻转 Facing→Continuous（建 overlay + `set_page_mode` 置 restore_pending）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    {
        let pending = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .restore_pending
                .is_some()
        });
        assert!(
            pending,
            "前置：阅读翻转必须置 restore_pending（修复作用相；撤修复首帧 to 回旧滚动的判别依赖它）"
        );
    }
    // 逐帧泵 + 采样（33ms/帧，slide 400ms → ~12 帧滑动 + grace）。
    // fr=0 泵完（restore_pending 仍置位）后注入 restore 滚动**并清 restore_pending**——复刻
    // 真机「pump 先于 apply_restore_pending」两相：置位相（修复用投影滚动）+ 落地相（pump
    // 回落当前滚动 == 投影值）。
    let mut injected = false;
    let mut prev_cur: std::collections::HashMap<usize, f32> = Default::default();
    let mut to_dev: Vec<(usize, usize, f32, f32, f32)> = Vec::new(); // (fr, p, |Δ|, to.y, body)
    let mut backtracks: Vec<(usize, usize, f32)> = Vec::new(); // (fr, p, curΔ)
    let mut out_of_seg: Vec<(usize, usize, f32)> = Vec::new(); // (fr, p, cur.y)
    let mut slid_to_end = false; // 有 from≠to 的页实际滑到位（防断言真空）
    let mut completed = false;
    for fr in 0..30 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(33));
        let _ = cx.refresh();
        cx.run_until_parked();
        // 本帧泵已跑 → 采样本帧 overlay 几何（fr=0 读取正是在注入之前 = 修复作用相）。
        let active = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            // 期望滚动：restore_pending 仍置位 → 投影滚动（修复用它）；已清 → 当前真实滚动
            //（== 投影值，两相同几何）。
            let expected_sy = if v.restore_pending.is_some() {
                sy_target
            } else {
                f32::from(-v.scroll.offset().y)
            };
            for p in v.switch_overlay_pages() {
                let (Some(frm), Some(t), Some(c)) = (
                    v.switch_overlay_page_from_rect(p),
                    v.switch_overlay_page_to_rect(p),
                    v.switch_overlay_page_rect(p),
                ) else {
                    continue;
                };
                // ① to.y vs body 期望 y：独立于 overlay 的 body 放置公式（continuous.rs
                // `build_visible_page_cards`：DOM top = snap(top_base+sy)−sy，视觉再加
                // 滚动容器平移 offset.y=−sy → 显示 y = snap(page_tops+sy)−2·sy）。
                let top_y = v.page_tops.get(p).copied().unwrap_or(0.0);
                let body_y =
                    crate::pdf::layout::snap_to_device(top_y + expected_sy, v.scale_factor)
                        - 2.0 * expected_sy;
                let dev = (t.y - body_y).abs();
                if dev > 2.0 {
                    to_dev.push((fr, p, dev, t.y, body_y));
                }
                // ② cur 单调性：沿 from→to 方向推进、不得反向回跳 >2px（to==from 页应静止）。
                if let Some(&pc) = prev_cur.get(&p) {
                    let dir = (t.y - frm.y).signum();
                    let delta = c.y - pc;
                    let backtrack = if dir > 0.0 {
                        delta < -2.0
                    } else if dir < 0.0 {
                        delta > 2.0
                    } else {
                        delta.abs() > 2.0
                    };
                    if backtrack {
                        backtracks.push((fr, p, delta));
                    }
                }
                // ③ cur 不得越出 [from,to] 滑动段（±2px，防滑向错误远端"重影"）。
                let lo = frm.y.min(t.y) - 2.0;
                let hi = frm.y.max(t.y) + 2.0;
                if c.y < lo || c.y > hi {
                    out_of_seg.push((fr, p, c.y));
                }
                // ④ 有 from≠to 的页真正滑到位（cur 收敛到 to）→ 防断言真空。
                if (t.y - frm.y).abs() > 2.0 && (c.y - t.y).abs() <= 2.0 {
                    slid_to_end = true;
                }
                prev_cur.insert(p, c.y);
            }
            v.switch_overlay_active()
        });
        if fr == 0 && !injected {
            injected = true;
            // 复刻真机 `apply_restore_pending`（ensure.rs:202 在本帧 pump **之后**落地）：
            // 用翻转前捕获的 restore 目标滚动 `sy_target`（= restore_pending (page,frac) 的
            // 逆换算值），并清 restore_pending 镜像 apply 的 take。
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.scroll
                        .set_offset(gpui::point(gpui::px(0.), gpui::px(-sy_target)));
                    v.restore_pending = None;
                });
            });
        }
        if !active {
            completed = true;
            break;
        }
    }
    eprintln!(
        "[DIAG] Facing→Continuous to_dev(fr,p,|Δ|,to,body)={to_dev:?} \
         backtracks(fr,p,curΔ)={backtracks:?} out_of_seg(fr,p,cur)={out_of_seg:?} \
         slid_to_end={slid_to_end} completed={completed}"
    );
    assert!(completed, "覆盖层应最终摘除（grace 到点）");
    assert!(
        slid_to_end,
        "滑动应真实发生（from≠to 页收敛到 to）——测试不应真空"
    );
    assert!(
        to_dev.is_empty(),
        "每帧每页 `to.y` 必须与 body 期望 y 偏差 ≤2px（重影/对不齐判别；撤修复首帧回旧滚动=红）：{to_dev:?}"
    );
    assert!(
        backtracks.is_empty(),
        "`cur.y` 必须沿 from→to 单调推进（非回跳判别；撤修复 cur 回跳 ≈−329px=红）：{backtracks:?}"
    );
    assert!(
        out_of_seg.is_empty(),
        "`cur.y` 不得越出滑动段 [from,to]（防滑向错误远端重影）：{out_of_seg:?}"
    );
}

/// **D3 簇 2 判别（zoom_base 马赛克接管 → overlay 宁糊不白，2026-12-02 本批修复）**：
/// `switch_body_base` 改走 `page_base_chain` 单源后，`zoom_base 非空 ∧ 无当前密度 cover` 时
/// chain.base = None（连续 body 铺马赛克）——但 overlay 覆盖层 = 不透明遮罩（盖住 body 无
/// 双影）、只能画单张整页图，**不随 chain 降级 None**，落到低于 cover 的首个在档图（中清 →
/// 缩略 → 纸白）：该页若有 mid/thumb（HEAD 旧链语义），overlay 必须有图而非纸白。本测试在
/// Facing band 页注入 zoom_base + mid（模拟用户缩放后残留 zoom_base 又切模式），断言翻转后
/// overlay 页 20 仍有图（宁糊不白）。判别 = 撤 switch_body_base 的 zoom_base 兜底（mid/thumb）
/// → overlay 页 20 返 None = 纸白 → 红。
#[gpui::test]
async fn facing_to_continuous_zoom_base_residue_degrade_white(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let tile_img =
        render_image_from_bgra(vec![0x61; 4 * 4 * 4], 4, 4).expect("zoom_base 瓦片");
    let mid_img = render_image_from_bgra(vec![0x71; 4 * 8 * 8], 8, 8).expect("中清图");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| {
                // 模拟：缩放残留 zoom_base（马赛克）+ 中清底图，但无当前密度整页 cover。
                for p in [18usize, 19, 20, 21, 22, 23] {
                    let s = &mut v.slots[p];
                    s.zoom_base = vec![TileSlot {
                        image: tile_img.clone(),
                        x0: 0,
                        y0: 0,
                        w: 4,
                        h: 4,
                    }];
                    s.zoom_base_scale = 4.0;
                    s.mid = Some(mid_img.clone());
                    s.cover = None;
                    s.cover_scale = 0.0;
                }
            });
    });
    // 翻转 Facing→Continuous，翻转后立即取样 overlay 页 20 的 img。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let (p20_img, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.switch_overlay_page_image(20), v.switch_overlay_active())
    });
    eprintln!(
        "[DIAG] zoom_base 残留场景：active={active} p20 overlay img is_some={}（HEAD 旧链=Some(中清) / 本批 page_base_chain=本判）",
        p20_img.is_some()
    );
    assert!(
        active,
        "zoom_base 残留场景翻转后覆盖层应在场"
    );
    assert!(
        p20_img.is_some(),
        "zoom_base 接管页 overlay 也应有图（宁糊不白，中清 > 纸白）——本批 switch_body_base \
         的 zoom_base 显式降级 None 把「有图页」变纸白 = 闪（HEAD 旧链返回中清 Some）"
    );
}

/// **A4 判别：切换期交互取消 overlay（滚轮 / 鼠标按下）**。翻转建覆盖层 → 派发真实
/// `ScrollWheelEvent`（普通滚轮）→ 覆盖层取消；再翻转建新覆盖层 → `simulate_click`
/// （鼠标按下）→ 覆盖层取消。判别 = 撤 A4 取消调用点 → 交互后仍活跃 → 红。
#[gpui::test]
async fn switch_overlay_cancelled_on_wheel_and_click(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let flip = |holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
                cx: &mut VisualTestContext,
                mode: PageMode| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(mode, vcx));
        });
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let active = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        assert!(active, "真实翻转应立即有成覆盖层（前置）");
    };
    // 场景 1：普通滚轮取消。
    flip(&holder, cx, PageMode::Facing);
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_wheel = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_wheel,
        "普通滚轮应取消切换覆盖层（撤 A4 on_scroll_wheel 调用点 = 红）"
    );
    // 场景 2：鼠标按下取消（切回 Continuous 触发新覆盖层）。
    flip(&holder, cx, PageMode::Continuous);
    cx.simulate_click(gpui::point(px(500.), px(350.)), gpui::Modifiers::default());
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_click = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_click,
        "鼠标按下应取消切换覆盖层（撤 A4 on_mouse_down 调用点 = 红）"
    );
}

// ---- Path-K（2026-12-02）三态统一滑动过渡：插值/摘罩/原位升级/中断续跑/帧泵/冷页 ----

/// Path-K B2/B3 **滑动插值 + 到位后 grace 摘罩**：翻转建覆盖层，advance 中段（200ms，
/// t=0.5 → smoothstep=0.5）→ `cur(0)` 严格介于 `(from,to)` 且 ≠ 两端；`≥SLIDE+UNVEIL` 且
/// 无 cover（不就绪）→ 由像素等价静候 grace 摘。判别：撤 per-frame to-rect 活求（静态
/// from）→ `cur` 恒 == from / 无变化 = 红；撤 grace → 无 cover 永不摘 = 红。
#[gpui::test]
async fn switch_slide_interpolates_and_completes(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    // 等布局装配（帧 2+ Facing band 才 Some；pump 的 to 走活求）。
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 推进 200ms → t=0.5 → s=smoothstep=0.5；泵帧直到 pump 真把 cur 插值推进（判别 1：
    // 撤 per-frame to-rect 活求（静态 from）→ cur 恒 == from、条件永不成立 = 红）。
    advance_pump(cx, 200, 4);
    let (from, to, cur, active) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        // 以 w 轴判「真插值」（from 全宽 840 vs to 半宽 480 → cur 中途必严格介于）；
        // x/h 轴同理（from=to 的轴除外，见下方几何断言）。
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((f, t, c, v.switch_overlay_active()))
        } else {
            None
        }
    });
    assert!(active, "滑动中段（progress<1）覆盖层应仍活跃");
    // 前置：from/to 须可判别（连续全宽 vs Facing 半宽，w 差 ~480px）。
    assert!(
        (from.w - to.w).abs() > 1.0 || (from.h - to.h).abs() > 1.0,
        "前置：from/to 应可判别（from={from:?} to={to:?}）"
    );
    // 几何：`cur` = mix(from,to,0.5)——对 from≠to 的轴严格介于，from==to 的轴相等，
    // 且 cur 不得停在 from/to 端点（仍滑动中）。
    let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    let in_box = |a: f32, b: f32, m: f32| a.min(b) <= m && m <= a.max(b);
    assert!(
        strictly(from.x, to.x, cur.x)
            && in_box(from.y, to.y, cur.y)
            && strictly(from.w, to.w, cur.w)
            && strictly(from.h, to.h, cur.h),
        "中段 cur 应位于 from/to 之间（smoothstep 插值；撤活求 to = 红）from={from:?} to={to:?} cur={cur:?}"
    );
    assert!(
        cur != from && cur != to,
        "中段 cur 不得停在端点（仍滑动中）from={from:?} to={to:?} cur={cur:?}"
    );
    // 判别 2：无 cover（不就绪）→ 只有 grace 能摘（≥SLIDE+UNVEIL = 800ms，累计 850ms）。
    advance_pump(cx, 650, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "无 cover → SLIDE+UNVEIL grace 到点应摘（撤 grace = 永不摘 = 红）"
    );
}

/// Path-K **只在就绪或 grace 摘**（B2/B3/A1 组合）：①thumb-only（不就绪）在滑动到位
/// 后仍不摘（`切换先糊` 判别）；②注入就绪 cover 且**滑动未到位**（progress<1）→ 不提前
/// 摘（早退判别 = 撤 progress_full 门即红）；③滑动到位 + 就绪 → 下帧摘；④无 cover →
/// SLIDE+UNVEIL grace 摘。
#[gpui::test]
async fn switch_slide_lifts_only_at_ready_or_grace(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    let flip = |holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
                cx: &mut VisualTestContext,
                mode: PageMode| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(mode, vcx));
        });
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        advance_pump(cx, 200, 4); // 推进 200ms（progress<1）+ 泵帧兜底
    };
    // 场景 1：thumb-only → 滑动到位后仍不摘（t=420ms progress 满）→ grace 摘（850ms）。
    flip(&holder, cx, PageMode::Facing);
    advance_pump(cx, 220, 4); // 420ms：progress 满
    let active_420 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_420,
        "thumb-only 滑动到位后仍不应摘（就绪=cover 服务当前密度；thumb 也算就绪 = 红）"
    );
    advance_pump(cx, 430, 4); // 850ms：grace
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "thumb-only → SLIDE+UNVEIL grace 到点应摘（撤 grace = 红）"
    );
    // 场景 2：翻转回 Continuous 建新覆盖层；注入就绪 cover（progress 仍 <1）→ 不提前摘
    // （早退判别）；推满 progress → 下帧摘（< grace）。
    flip(&holder, cx, PageMode::Continuous);
    let (n, new_cscale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
        )
    });
    let ready_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(ready_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let active_pre_full = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_pre_full,
        "progress<1 注入就绪 cover 不得提前摘（滑动必须到位；撤 progress_full 门 = 红）"
    );
    advance_pump(cx, 300, 4); // 累计 500ms：progress 满 + 就绪 → 下帧摘
    let mut removed2 = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed2 = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed2 {
            break;
        }
    }
    assert!(
        removed2,
        "滑动到位 + 就绪 → 下帧摘罩（早于 grace；撤 A1 就绪收紧 = 红）"
    );
}

/// Path-K B3 **原位升级**：滑动中在本页槽位注入更锐封面（服务当前密度）→ pump 后
/// `switch_overlay_page_image(p)` Arc 换新（`Arc::ptr_eq` 反证 + 指向新注入图）且矩形
/// `cur` 不变（图像升级不动几何）。判别：撤 pump 的活图重读（原位升级）→ Arc 恒旧 = 红。
#[gpui::test]
async fn switch_overlay_upgrades_image_in_place(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let old_img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.slots[0].thumb = Some(old_img.clone());
        });
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (first, rect_before) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_image(0)
                .expect("页 0 初始应有 thumb 图"),
            v.switch_overlay_page_rect(0).expect("页 0 cur"),
        )
    });
    assert!(
        std::sync::Arc::ptr_eq(&first, &old_img),
        "前置：overlay 页 0 图即捕捉时读侧 thumb（同 Arc）"
    );
    let (n, new_cscale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
        )
    });
    let new_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(new_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    // 原位升级（不推进时钟 → t≈0、矩形不动；pump_until 兜底 headless 帧延迟执行）。
    // 条件：overlay 页 0 图 Arc 已 != 旧 thumb（图片在 pump 后原位升级）。
    let (second, rect_after) = pump_until_capture(&holder, cx, 20, |v| {
        let img = v.switch_overlay_page_image(0)?;
        if !std::sync::Arc::ptr_eq(&img, &old_img) {
            Some((img, v.switch_overlay_page_rect(0)?))
        } else {
            None
        }
    });
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "原位升级应换新 Arc（撤 pump 活图重读 = 恒旧 = 红）"
    );
    assert!(
        std::sync::Arc::ptr_eq(&second, &new_img),
        "升级后图应为在位注入的更锐 cover"
    );
    let eps = 0.5;
    assert!(
        (rect_before.x - rect_after.x).abs() < eps
            && (rect_before.y - rect_after.y).abs() < eps
            && (rect_before.w - rect_after.w).abs() < eps
            && (rect_before.h - rect_after.h).abs() < eps,
        "图像原位升级不得改变插值矩形（rect_before={rect_before:?} rect_after={rect_after:?}）"
    );
}

/// Path-K **中断续跑**（快速重切）：t=200ms 处再翻转（Facing→Continuous），共享页
/// `from_rect` 应 == 旧 overlay 的 `cur`（= mix(旧from,旧to,0.5)）——连续滑动不跳变。
/// 判别：撤中断续跑（from 重置为新态 rect）→ from_rect == mix 恒不成立 = 红。
#[gpui::test]
async fn switch_interrupted_by_reflip_resumes_from_mix(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 推进到 t=200ms → s=smoothstep(0.5)=0.5；泵帧直到 pump 真把 cur 插值推进（w 轴
    // from 840 vs to 480 → 中途严格介于）。
    advance_pump(cx, 200, 4);
    let (from0, to0, cur0, active) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((f, t, c, v.switch_overlay_active()))
        } else {
            None
        }
    });
    assert!(active, "t=200ms 覆盖层应仍活跃（progress<1）");
    // 再翻转回 Continuous → 中断续跑：shared 页 from_rect == 旧 cur（= mix 0.5）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let new_from = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_from_rect(0)
            .expect("重切后页 0 from")
    });
    for (a, b, name) in [
        (cur0.x, new_from.x, "x"),
        (cur0.y, new_from.y, "y"),
        (cur0.w, new_from.w, "w"),
        (cur0.h, new_from.h, "h"),
    ] {
        assert!(
            (a - b).abs() < 1e-3,
            "重切共享页 from_rect 应 == 旧 cur（mix(旧from,旧to,0.5)）：{name} {a} vs {b}"
        );
    }
    // 显式复核 mix(0.5) 期望值（K177：smoothstep(0.5)=0.5，期望由公式推导）。
    let exp = |a: f32, b: f32| a + (b - a) * 0.5;
    assert!(
        ((from0.x + (to0.x - from0.x) * 0.5) - new_from.x).abs() < 1e-3
            && ((from0.y + (to0.y - from0.y) * 0.5) - new_from.y).abs() < 1e-3
            && ((from0.w + (to0.w - from0.w) * 0.5) - new_from.w).abs() < 1e-3
            && ((from0.h + (to0.h - from0.h) * 0.5) - new_from.h).abs() < 1e-3,
        "期望值公式复核：new_from 应 == mix(from,to,0.5)（exp x={}）",
        exp(from0.x, to0.x)
    );
}

/// Path-K K222 **帧源保证**：无任何输入（不派发交互），仅 advance 时钟 + refresh 帧泵 →
/// 覆盖层最终摘除（滑动到位 + grace 到点收敛）。判别：删 pump 的 `on_next_frame` 续拍 →
/// 静止窗无下一帧源、过渡永不收敛（headless 以 refresh 驱动逼近，生产路径靠帧泵） = 红。
#[gpui::test]
async fn switch_frame_source_completes_without_input(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(active0, "翻转后覆盖层应活跃（无输入也由帧泵续拍）");
    // 无输入：仅 advance 到 grace 超点 + 帧泵推进。
    advance_pump(cx, 850, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "无输入 + advance → 帧泵推进终摘（SLIDE+UNVEIL grace；删 on_next_frame = 红）"
    );
}

/// Path-K B4 **冷页纸白兜底（非白卡）**：冷页（任何档都无图）overlay `img = None`，渲染
/// 层走 `pdf-switch-ph-{page}` 占位且实际底色 = `placeholder_paper_bg`（与 body 占位同源
/// 纸色，非纯白卡）。判别：改回硬白卡（非 paper）→ 渲染层观测色断言红（K173 反假绿）。
#[gpui::test]
async fn switch_cold_pages_show_paper_not_white(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 不注入任何底图 → 全部冷页。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let p0_img = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_image(0)
    });
    assert!(
        p0_img.is_none(),
        "冷页任何档都无图 → overlay img None（纸白兜底）"
    );
    let _ = cx.refresh();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("pdf-switch-ph-0").is_some(),
        "冷页覆盖层应渲染纸白占位元素 pdf-switch-ph-0"
    );
    let ph = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .last_placeholder_paper
            .get()
    });
    let paper = super::render::placeholder_paper_bg(None);
    assert!(
        ph.is_some() && ph.unwrap() == paper,
        "冷页占位底色须为 placeholder_paper_bg（body 同源纸色，非硬白卡；K173 反假绿）ph={ph:?} paper={paper:?}"
    );
}

/// Path-K B6（P1）**网格退出保留缓存**：进网格等可视带全部 FULL 卡落地 → 记录
/// `grid_bytes`/FULL 页集；退出 → `grid_bytes > 0 && grid_thumbs 非空 && pending_grid 空`；
/// 重入 → `grid_dispatch_order` **不含**任何退出保留的 FULL 卡（命中缓存零重派）。
/// 判别：恢复退出清空（`clear_grid_resources`）→ 重入必然重派（FULL 页重现于 dispatch
/// order）= 红。
#[gpui::test]
async fn grid_enter_exit_keeps_thumb_cache(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 等可视带全部 FULL 卡落地（idle 全清升级；同 grid_idle_upgrade 轮询姿势）。
    let full_bucket = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_bucket_width(v.grid_card_width())
    });
    let mut all_full = false;
    for _ in 0..240 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        all_full = cx.update(|_w, cx| {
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
            let mut ok = true;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    if !v
                        .grid_thumbs
                        .get(&p)
                        .is_some_and(|t| t.bucket == full_bucket)
                    {
                        ok = false;
                    }
                }
            } else {
                ok = false;
            }
            ok
        });
        if all_full {
            break;
        }
    }
    assert!(all_full, "进网格 240 帧内可视带应全部升级到全清桶");
    let (exit_bytes, exit_full_pages) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let full: Vec<usize> = v
            .grid_thumbs
            .iter()
            .filter(|(_, t)| t.bucket == full_bucket)
            .map(|(&p, _)| p)
            .collect();
        (v.grid_bytes, full)
    });
    assert!(
        exit_bytes > 0 && !exit_full_pages.is_empty(),
        "前置：应有 FULL 卡缓存"
    );
    // 退出网格 → 紧凑（保留）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (thumbs, pending, bytes) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_thumbs.len(), v.pending_grid.len(), v.grid_bytes)
    });
    assert!(
        thumbs > 0 && bytes > 0,
        "退出网格应保留网格缩略图缓存（B6 P1；恢复清空 = 红）thumbs={thumbs} bytes={bytes}"
    );
    assert_eq!(pending, 0, "退出网格应清空在途网格请求");
    // 重入网格：退出保留的 FULL 卡不得重派。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    // 推进若干帧让重入的正常调度发生（观测 dispatch_order 是否重派缓存页）。
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let dispatch = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.obs.grid_dispatch_order.clone()
    });
    let redispatch: Vec<usize> = dispatch
        .iter()
        .copied()
        .filter(|p| exit_full_pages.contains(p))
        .collect();
    assert!(
        redispatch.is_empty(),
        "退出保留的 FULL 卡重入不得重派（B6 P1；恢复清空 → 全重派 = 红）redispatch={redispatch:?} 保留={exit_full_pages:?}"
    );
}

/// Path-K B5 **滑动从阅读矩形到网格格**（进网格）：`from_rect(p) == 阅读态 rect`
/// （切换前 Continuous 矩形）；progress→1（滑动到位）→ `cur == grid cell（Toolbar + 入口
/// 滚动偏移，K177 手算同式）`。判别：撤进网格 capture → from_rect 无/不为阅读矩形 = 红；
/// 撤网格 cell 几何 → cur 不等于手算格位 = 红。
#[gpui::test]
async fn grid_slide_animates_from_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 进网格已发生（open_grid_host_fixture 内含 enter_grid；t≈0 滑动刚起步）：
    // from_rect(0) == 切换前阅读（Continuous）rect。
    let (from0, reading0, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_from_rect(0).expect("页 0 from"),
            v.switch_page_rect_for_test(PageMode::Continuous, 0)
                .expect("页 0 阅读 rect"),
            v.switch_overlay_active(),
        )
    });
    assert!(active, "进网格滑动应活跃（t≈0 progress<1）");
    let eps = 2.0;
    assert!(
        (from0.x - reading0.x).abs() < eps
            && (from0.y - reading0.y).abs() < eps
            && (from0.w - reading0.w).abs() < eps
            && (from0.h - reading0.h).abs() < eps,
        "进网格 from_rect(0) 应 == 阅读态 rect（撤网格 capture = 红）from={from0:?} reading={reading0:?}"
    );
    // 推满滑动（t→0.9975，cur≈to，但未到 grace/就绪摘罩窗口）→ cur == 网格格位手算。
    // （pump_until 兜底 headless 帧延迟执行：每次读当前真实几何 + 待 cur 收敛到格位。）
    advance_pump(cx, 399, 4);
    let (cur0, expected) = pump_until_capture(&holder, cx, 20, |v| {
        let cur = v.switch_overlay_page_rect(0)?;
        // 手算（K177）：cell_rect(0) 内容坐标 + GridToolbar 高 + 网格滚动偏移（entry_off
        // 已消费 = -grid_scroll.offset().y）。
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (cx0, cy, cw, ch) = l.cell_rect(0)?;
        let off_y = v.grid_scroll.offset().y.as_f32();
        let expected = crate::pdf::layout::Rect {
            x: cx0,
            y: cy + GRID_TOOLBAR_H + off_y,
            w: cw,
            h: ch,
        };
        if (cur.x - expected.x).abs() < eps
            && (cur.y - expected.y).abs() < eps
            && (cur.w - expected.w).abs() < eps
            && (cur.h - expected.h).abs() < eps
        {
            Some((cur, expected))
        } else {
            None
        }
    });
    assert!(
        (cur0.x - expected.x).abs() < eps
            && (cur0.y - expected.y).abs() < eps
            && (cur0.w - expected.w).abs() < eps
            && (cur0.h - expected.h).abs() < eps,
        "滑动到位 cur(0) 应 == 网格格位（Toolbar+entry_off 手算；撤网格 cell 几何 = 红）\ncur={cur0:?}\nexpected={expected:?}"
    );
}

/// Path-K **进网格滑动中滚轮/点卡即取消**：进网格建覆盖层（活跃）→ 派发真实网格滚轮
/// → 取消；重进建新覆盖层 → 点卡 → 取消。判别：撤 B7 取消调用点（render/grid.rs
/// on_mouse_down + on_scroll_wheel 既有）→ 交互后仍活跃 = 红。真实夹具（网格事件链路
/// 需真实 worker 管线；合成 viewer 无 worker → ensure_window_grid 早退、B7 兜底不生效）。
#[gpui::test]
async fn grid_scroll_or_click_cancels_transition(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 进网格刚发生（t≈0 滑动）→ 覆盖层应活跃（前置）。
    let active_enter = pump_until_capture(&holder, cx, 20, |v| {
        if v.switch_overlay_active() {
            Some(())
        } else {
            None
        }
    });
    let _ = active_enter;
    // 场景 1：普通网格滚轮 → 取消（on_scroll_wheel 顶部 cancel；事件先到网格内容监听）。
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_wheel = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_wheel,
        "进网格滑动中滚轮应取消覆盖层（撤 B7/on_scroll_wheel = 红）"
    );
    // 场景 2：退网格再进网格建新覆盖层 → 点卡 → 取消（B7 render/grid.rs on_mouse_down）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_enter2 = pump_until_capture(&holder, cx, 20, |v| {
        if v.switch_overlay_active() {
            Some(())
        } else {
            None
        }
    });
    let _ = active_enter2;
    let c0 = cx
        .debug_bounds("pdf-grid-item-0")
        .expect("网格卡 0 应在场")
        .center();
    cx.simulate_click(c0, gpui::Modifiers::default());
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_click = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_click,
        "进网格滑动中点卡应取消覆盖层（撤 B7 grid on_mouse_down = 红）"
    );
}

// ---- Path-K delta（2026-12-02）退出网格也滑动：toggle / 双击卡 ----

/// Path-K **toggle 退出网格滑动回阅读**：进网格 → 等 FULL 卡 → `set_grid_mode(false)`
/// （状态栏/快捷键 toggle 内部即此）→ 退出过渡建立、`from==网格卡 rect`（K177 手算）、
/// advance 中段 `cur∈(from,to)\端点`、终态（grace）摘罩。判别：撤 toggle 捕获（退出硬切、
/// 不建 overlay）→ 本章全部 `switch_overlay_page_*` 访问 None → pump_until 超时 = 红。
#[gpui::test]
async fn grid_exit_toggle_slides_to_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 等 FULL 卡落地（退出滑动的前提：网格 from 有图）。
    pump_until(&holder, cx, 240, |v| !v.grid_thumbs.is_empty());
    // 推过入场过渡的 grace（SLIDE+UNVEIL=800ms）让入场 overlay 摘除——否则退出捕获的
    // 「中断续跑」会取入场 overlay 的 cur（≈阅读位）当 from，测不到「网格卡 from」。
    advance_pump(cx, 850, 4);
    assert!(
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "前置：应在网格"
    );
    let entry_done = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(!entry_done, "前置：入场过渡应已摘罩（静置 850ms）");
    // toggle 退出（等效 toggle_grid 的 set_grid_mode(false)）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    // 退出过渡应建立：页 0 from=网格卡 rect、to=阅读旧位 rect。用**实时阅读 rect**
    // （`switch_page_rect_for_test`，与 pump 同式）作目标判定 + 泵帧兜底 headless 延迟；
    // 夹具 base_w 首个阅读帧才 refit 到容器宽 → 以「to 收敛到实时值」替代固定期望免假跳。
    let (from0, to0) = pump_until_capture(&holder, cx, 40, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let exp = v.switch_page_rect_for_test(PageMode::Continuous, 0)?;
        let eps = 3.0;
        if (t.w - f.w).abs() > 1.0
            && (t.x - exp.x).abs() < eps
            && (t.y - exp.y).abs() < eps
            && (t.w - exp.w).abs() < eps
            && (t.h - exp.h).abs() < eps
        {
            Some((f, t))
        } else {
            None
        }
    });
    // 手算期望（K177）：网格卡 = grid cell(0) + Toolbar + 滚动偏移（退出后 grid_scroll
    // 保留）；阅读 rect = 退出前阅读旧位（打开时阅读页 0 顶，scroll 保持原样）。
    let (exp_grid, exp_reading) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (gx, gy, gw, gh) = l.cell_rect(0).expect("页 0 格");
        let off_y = v.grid_scroll.offset().y.as_f32();
        let exp_grid = crate::pdf::layout::Rect {
            x: gx,
            y: gy + GRID_TOOLBAR_H + off_y,
            w: gw,
            h: gh,
        };
        let exp_reading = v
            .switch_page_rect_for_test(PageMode::Continuous, 0)
            .expect("页 0 阅读 rect");
        (exp_grid, exp_reading)
    });
    let eps = 3.0;
    assert!(
        (from0.x - exp_grid.x).abs() < eps
            && (from0.y - exp_grid.y).abs() < eps
            && (from0.w - exp_grid.w).abs() < eps
            && (from0.h - exp_grid.h).abs() < eps,
        "退出 from(0) 应 == 网格卡 rect（K177 手算；撤 toggle 捕获 = 红）from0={from0:?} exp={exp_grid:?}"
    );
    assert!(
        (to0.x - exp_reading.x).abs() < eps
            && (to0.y - exp_reading.y).abs() < eps
            && (to0.w - exp_reading.w).abs() < eps
            && (to0.h - exp_reading.h).abs() < eps,
        "退出 to(0) 应 == 阅读旧位 rect（Toggle 回旧位）to0={to0:?} exp={exp_reading:?}"
    );
    // advance 中段：cur 严格介于 from/to（w 轴），且 ≠ 端点（仍滑动中）。
    advance_pump(cx, 200, 4);
    let (cur0, from0m, to0m) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((c, f, t))
        } else {
            None
        }
    });
    let strict = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    assert!(
        strict(from0m.x, to0m.x, cur0.x)
            && strict(from0m.w, to0m.w, cur0.w)
            && strict(from0m.h, to0m.h, cur0.h),
        "退出中段 cur 应严格介于 from/to（smoothstep 插值）from={from0m:?} to={to0m:?} cur={cur0:?}"
    );
    assert!(cur0 != from0m && cur0 != to0m, "中途不得停在端点");
    // 终态：grace（SLIDE+UNVEIL=800ms）→ 摘罩。
    advance_pump(cx, 650, 4); // 累计 850ms
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "退出过渡 SLIDE+UNVEIL grace 到点应摘罩");
}

/// Path-K **双击卡退出网格滑动到目标页**：进网格点卡双击 → 退出过渡 from 含被点卡 rect、
/// `to == 目标页阅读 rect`（reading 已定位 press.page，K177 手算）且**首个 pump to 即目标位**
/// （`to != 网格卡 rect` —— 不中途跳变）；中段 cur 介于；终态摘罩。判别：撤双击捕获
/// （双击硬切、不建 overlay）→ from 访问 None → pump_until 超时 = 红。
#[gpui::test]
async fn grid_exit_double_click_slides_to_target_page(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    pump_until(&holder, cx, 240, |v| !v.grid_thumbs.is_empty());
    // 推过入场过渡 grace 摘除（否则双击退出捕获取入场 overlay cur 当 from，测不到网格卡 from）。
    advance_pump(cx, 850, 4);
    // 双击卡 1（0 基页下标 1）→ 退出网格 + 跳页 + 滑动。
    let c1 = cx
        .debug_bounds("pdf-grid-item-1")
        .expect("带内第 2 卡应在场")
        .center();
    simulate_grid_double_click(cx, c1);
    // 退出过渡应建立，页 1（被点卡）from=网格卡 rect、to=目标页阅读 rect。用实时阅读
    // rect（scrolled 到 press.page）作目标判定 + 泵帧兜底（同 toggle 测试，base_w refit）。
    let (from1, to1) = pump_until_capture(&holder, cx, 40, |v| {
        let f = v.switch_overlay_page_from_rect(1)?;
        let t = v.switch_overlay_page_to_rect(1)?;
        let exp = v.switch_page_rect_for_test(PageMode::Continuous, 1)?;
        let eps = 3.0;
        if (t.w - f.w).abs() > 1.0
            && (t.x - exp.x).abs() < eps
            && (t.y - exp.y).abs() < eps
            && (t.w - exp.w).abs() < eps
            && (t.h - exp.h).abs() < eps
        {
            Some((f, t))
        } else {
            None
        }
    });
    // 手算期望（K177）：from=网格 card(1) + Toolbar + 滚动偏移；to=阅读 Continuous rect
    // （scroll 已定位到页 1 顶 —— 双击路径先 scroll_to_page 再退出）。
    let (exp_grid, exp_reading) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (gx, gy, gw, gh) = l.cell_rect(1).expect("页 1 格");
        let off_y = v.grid_scroll.offset().y.as_f32();
        let exp_grid = crate::pdf::layout::Rect {
            x: gx,
            y: gy + GRID_TOOLBAR_H + off_y,
            w: gw,
            h: gh,
        };
        let exp_reading = v
            .switch_page_rect_for_test(PageMode::Continuous, 1)
            .expect("页 1 阅读 rect");
        (exp_grid, exp_reading)
    });
    let eps = 3.0;
    assert!(
        (from1.x - exp_grid.x).abs() < eps
            && (from1.y - exp_grid.y).abs() < eps
            && (from1.w - exp_grid.w).abs() < eps
            && (from1.h - exp_grid.h).abs() < eps,
        "双击退出 from(1) 应 == 网格卡 rect（K177 手算；撤双击捕获 = 红）from1={from1:?} exp={exp_grid:?}"
    );
    // 判别 to 即目标位（不跳变）：to == 目标页阅读 rect（非网格卡/非旧位）。
    assert!(
        (to1.x - exp_reading.x).abs() < eps
            && (to1.y - exp_reading.y).abs() < eps
            && (to1.w - exp_reading.w).abs() < eps
            && (to1.h - exp_reading.h).abs() < eps,
        "双击退出 to(1) 应 == 目标页阅读 rect（scroll 先定位；首 pump 即目标位 = 红）to1={to1:?} exp={exp_reading:?}"
    );
    // 切到阅读模式（grid 退出）。
    assert!(
        !cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "双击后应退出网格模式"
    );
    // 中段 cur 介于 + 终态摘罩。
    advance_pump(cx, 200, 4);
    let (cur1, f, t) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(1)?;
        let t = v.switch_overlay_page_to_rect(1)?;
        let c = v.switch_overlay_page_rect(1)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((c, f, t))
        } else {
            None
        }
    });
    let strict = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    assert!(
        strict(f.x, t.x, cur1.x) && strict(f.w, t.w, cur1.w) && strict(f.h, t.h, cur1.h),
        "双击退出中段 cur(1) 应严格介于 from/to from={f:?} to={t:?} cur={cur1:?}"
    );
    assert!(cur1 != f && cur1 != t, "中途不得停在端点");
    advance_pump(cx, 650, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "双击退出过渡 grace 到点应摘罩");
}

// ---- Path-K Folio 进网格「全部页同时归位」（2026-12-03）----

/// Path-K **Folio 进网格：视口外页从阅读位淡入滑到格位**（核心判别式）——阅读视口外的带内
/// 页 p（`open_grid_host_fixture` 从页 0 顶进入，p 的阅读矩形远在视口下方）进网格后：
/// `from_rect(p) == switch_page_rect(阅读模式,p)`（其阅读矩形，**≠ 格 cell**）、t 中段
/// `cur(p)` 严格介于阅读位与格位、`alpha(p) ∈ (0,1)` 淡入中、t≈0（首 pump）`alpha≈0`。
/// 判别：撤进网格全页 capture（A3 from=to 静态预设）→ from_rect==cell 且 alpha=1 → 红。
#[gpui::test]
async fn grid_entry_other_pages_animate_from_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 页 5：阅读视口外（reading rect 远在下方）但网格带内（顶部行）→ 从阅读位淡入到格。
    // 首 pump（t≈0, s≈0）：to 已成格位（≠ from）、alpha(5)≈0。
    let (from5, to5, alpha0) = pump_until_capture(&holder, cx, 30, |v| {
        let f = v.switch_overlay_page_from_rect(5)?;
        let t = v.switch_overlay_page_to_rect(5)?;
        let a = v.switch_overlay_page_alpha(5)?;
        // 泵已跑（to 是格位，w 与阅读矩形差极大）+ 视口外页首帧淡出态 alpha≈0。
        if (t.w - f.w).abs() > 1.0 && a < 0.1 {
            Some((f, t, a))
        } else {
            None
        }
    });
    // 手算期望（K177）：from = 阅读 Continuous rect（scroll 0、页顶）。
    let exp_reading = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.switch_page_rect_for_test(PageMode::Continuous, 5)
            .expect("页 5 阅读 rect")
    });
    let eps = 3.0;
    assert!(
        (from5.x - exp_reading.x).abs() < eps
            && (from5.y - exp_reading.y).abs() < eps
            && (from5.w - exp_reading.w).abs() < eps
            && (from5.h - exp_reading.h).abs() < eps,
        "进网格视口外页 from(5) 应 == 阅读矩形（非格 cell；撤全页 capture/A3 from=to = 红）\nfrom5={from5:?}\nreading={exp_reading:?}"
    );
    assert!(
        (from5.w - to5.w).abs() > 10.0,
        "前置：from（阅读宽）与 to（格宽）须可判别"
    );
    assert!(
        alpha0 < 0.1,
        "首 pump 视口外页 alpha(5) 应 ≈0（淡入起点；撤 Folio opacity = 红）alpha={alpha0}"
    );
    // 中段（t≈0.5, s=0.5）：cur 严格介于阅读位与格位、alpha 淡入中（0<alpha<1）。
    advance_pump(cx, 200, 4);
    let (cur5, f5, t5, alpha5) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(5)?;
        let t = v.switch_overlay_page_to_rect(5)?;
        let c = v.switch_overlay_page_rect(5)?;
        let a = v.switch_overlay_page_alpha(5)?;
        let strict = |x: f32, y: f32, m: f32| x.min(y) < m && m < x.max(y);
        if strict(f.w, t.w, c.w) {
            Some((c, f, t, a))
        } else {
            None
        }
    });
    let strict = |x: f32, y: f32, m: f32| x.min(y) < m && m < x.max(y);
    assert!(
        strict(f5.x, t5.x, cur5.x) && strict(f5.w, t5.w, cur5.w) && strict(f5.h, t5.h, cur5.h),
        "中段 cur(5) 应严格介于阅读位与格位（fly 到格）f={f5:?} t={t5:?} cur={cur5:?}"
    );
    assert!(
        alpha5 > 0.1 && alpha5 < 1.0,
        "中段视口外页 alpha(5) 应淡入中（∈(0,1)）alpha={alpha5}"
    );
    // 当前浏览页（页 0，阅读视口内）from_opacity / alpha 恒 1（可见缩小，Folio 语义）。
    let (a0, f0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_alpha(0).expect("页 0 alpha"),
            v.switch_overlay_pages().contains(&0),
        )
    });
    assert!(
        f0 && (a0 - 1.0).abs() < 1e-3,
        "当前浏览页 alpha(0) 应恒 1（全程可见）a0={a0}"
    );
}

/// Path-K **Folio 进网格：当前浏览页可见缩小到格（保持项）**——阅读视口内的当前页
/// `from_opacity=1`、`alpha=1` 全程可见；既有 `grid_slide_animates_from_reading_rect`
/// （from==阅读 rect、cur 收敛到格位）保持绿即覆盖「可见缩小」；本测试补显式 alpha 断言。
#[gpui::test]
async fn grid_entry_current_page_visible_from_start(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 首 pump：当前页（阅读视口内）from_opacity=1 → alpha=1（无淡入）。
    let a0 = pump_until_capture(&holder, cx, 30, |v| {
        let a = v.switch_overlay_page_alpha(0)?;
        if (a - 1.0).abs() < 1e-3 {
            Some(a)
        } else {
            None
        }
    });
    assert!(
        (a0 - 1.0).abs() < 1e-3,
        "当前浏览页 alpha 应恒 1（可见缩小）a0={a0}"
    );
    // 退到 grace：过渡收敛摘罩。
    advance_pump(cx, 850, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "进网格过渡 grace 到点应摘罩");
}

/// S2 T5c（真实夹具端到端，补 T5b 合成直驱的接线盲区）：「rotate → `apply_loaded`
/// 登记 `grid_rotate_pending` → 真实 `ensure_window_grid` 帧消费 → `prepare_grid_rotate`
/// → `pump_grid_rotate_anim`（render 借 anim 上屏）→ 新全清栅格替换 → anim 摘下」。
/// 只能在真实 worker 管线证（合成 viewer 无 worker → `ensure_window_grid` 被守卫早退，
/// 见 T5b 注释——故不锁合成姿势的 e2e）。
/// 断言（全 wiring 级、时序无关判据）：
/// ① 旋转重载后动画**经 ensure 管线启动**（`grid_rotate_anim` Some 且被转页 0 目标带
///    非空 anim 纹理）——撤启动接线 = 红；
/// ② 最终新全清栅格替换后动画**摘下**（`grid_rotate_anim` None 且 `grid_rotate_anim_image`
///    None，渲染回退 S1 路径）——撤摘下接线 = 红。
/// 不锁「applied 先于替换」的竞争序（260ms 虚拟时长 vs 真 pdfium 重渲到达的真实时序
/// 不确定）——applied/终帧字节语义由 T5b + 上方 IM1/IM2 泵级判别测试确定性覆盖。
#[gpui::test]
async fn grid_rotation_e2e_ensure_consumes_pending_and_clears(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, d0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims[0])
    });
    assert!(n >= 2 && d0.0 != d0.1, "夹具页 0 应为非正方形且页数 >=2");
    // 前置：页 0 缩略图就位（旋转才有动画源；真图非占位）。
    let mut primed = false;
    for _ in 0..900 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.grid_thumbs.contains_key(&0)
        });
        if primed {
            break;
        }
    }
    assert!(primed, "前置：页 0 应有网格缩略图（动画源）");
    // 旋转页 0（+90°，网格 seam 保持网格模式）。锁重载落定（dims 互换）作为启动观察起点。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_apply_rotate(vec![0], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[0] == (d0.1, d0.0)
    });
    // ① + ② 轮询：应见动画经 ensure 启动（含页 0 目标 + 纹理），随后被新栅格替换摘下。
    let mut saw_start = false;
    let mut saw_clear = false;
    for _ in 0..1500 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (start, cleared) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let started = v
                .grid_rotate_anim
                .as_ref()
                .is_some_and(|a| a.targets.iter().any(|t| t.page == 0 && t.anim.is_some()));
            (started, v.grid_rotate_anim.is_none())
        });
        saw_start = saw_start || start;
        if cleared {
            saw_clear = true;
            break;
        }
    }
    assert!(
        saw_start,
        "旋转重载后动画应经真实 ensure 管线启动（grid_rotate_anim 含页 0 目标 + 纹理）——撤启动接线 = 红"
    );
    assert!(
        saw_clear,
        "新全清栅格替换后动画应摘下（grid_rotate_anim → None）——撤摘下接线 = 红"
    );
    let anim_img = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_rotate_anim_image(0)
    });
    assert!(
        anim_img.is_none(),
        "摘下后 grid_rotate_anim_image(0) 应为 None（渲染回退 S1 路径，不留半态）"
    );
}

/// 切3：旋转后 view 命中链与切2 烘焙坐标一致 —— 旋转某页 +90° → 重载文本层 → 取该页
/// 某非 synthetic 字符盒中心 (px,py)（**旋转后显示空间**，切2 `rotation_quarters=1` 烘焙）
/// → `pt_to_window` 逆映射到窗口点 → `hit_test`（window_to_pt + hit_char）应重回同一字符
/// 下标（K138 对位量；判别式：烘焙坐标与命中链任一侧失配即红）。
#[gpui::test]
async fn rotated_hit_char_aligned(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 预载前若干页找一页有非 synthetic 字符盒的（命中断言需要真实文本层；夹具文本页）。
    let mut page = None;
    for cand in 0..n.min(12) {
        let ok = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, _| v.load_text_for_test(cand))
        });
        if !ok {
            continue;
        }
        let has = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.text_pages
                .get(&cand)
                .map(|t| t.chars.iter().any(|c| !c.synthetic))
                .unwrap_or(false)
        });
        if has {
            page = Some(cand);
            break;
        }
    }
    let Some(page) = page else {
        eprintln!("SKIP: 夹具前 {n} 页无文本层（无字符盒可命中）");
        return;
    };
    let (w0, h0) = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims[page]);
    assert!(w0 != h0, "命中页应为非正方形（互换才可判别）");
    // 旋转该页顺旋 90°（quarter=+1）→ dims[page] 宽高互换。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![page], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (h0, w0)
    });
    // 重载后文本层已清（open_from_bytes 失效渲染派生缓存）→ 重载文本 + 取旋转后
    // 显示空间字符盒中心。
    let loaded = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(page))
    });
    assert!(loaded, "旋转页文本应可重载");
    let (ci, cxp, cyp) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let t = v.text_pages.get(&page).expect("重载后文本应已缓存");
        let (i, c) = t
            .chars
            .iter()
            .enumerate()
            .find(|(_, c)| !c.synthetic)
            .expect("旋转页应有非 synthetic 字符盒");
        (i, (c.left + c.right) / 2.0, (c.bottom + c.top) / 2.0)
    });
    // 逆映射：PDF 点 → 窗口坐标（pt_to_window 与 window_to_pt 同源互逆）→ 正映射命中。
    let wpos = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pt_to_window(w, page, cxp, cyp)
    });
    let hit = cx.update(|w, cx| holder.borrow().as_ref().unwrap().read(cx).hit_test(w, wpos));
    assert_eq!(
        hit,
        Some((page, ci)),
        "旋转后 view 命中链应命中同一字符下标"
    );
}

/// 切3 评审 ISSUE 返工：rotate_pages 后待存注释 quads 必须随 /Rotate 同步烘焙到新显示
/// 空间（否则叠加层错位 + 命中失效 + 写回错坐标）。判别式（K201/K173）：
/// rot=0 下按选区 R 造一条 pending 高亮（quads=selection_spans_pt(text,R)，与
/// `annotate_selection` 同源）→ `rotate_pages([p],+1)` 重载 → 新文本 `selection_spans_pt`
/// 应**逐点吻合**旋转后的 pending quads（±0.5pt，K138 对位量）；且命中链路
/// `pt_to_window`+`focus_annot_at_window_pos`（走 window_to_pt→pending_annot_at_pt）在
/// 新位置应命中同一条注释。撤销（RestoreMemory = 旧字节+旧快照配对）应把 quads 还原到
/// 旋转前坐标（自洽不破坏）。**撤掉 ops.rs 变换=旧 quads 漂移=红**。
#[gpui::test]
async fn rotate_pending_annot_quads_follow_content(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 预载前若干页找「非正方形 + 有连续非 synthetic 字符盒」的页（命中/烘焙需真实文本层）。
    let mut target = None;
    for cand in 0..n.min(12) {
        let ok = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, _| v.load_text_for_test(cand))
        });
        if !ok {
            continue;
        }
        let (w0, h0, run) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let (w0, h0) = v.dims[cand];
            let mut run = None;
            if let Some(t) = v.text_pages.get(&cand) {
                for i in 0..t.chars.len().saturating_sub(1) {
                    if !t.chars[i].synthetic && !t.chars[i + 1].synthetic {
                        run = Some((i, i + 1));
                        break;
                    }
                }
            }
            (w0, h0, run)
        });
        if w0 != h0 && run.is_some() {
            target = Some((cand, w0, h0, run.unwrap()));
            break;
        }
    }
    let Some((page, w0, h0, (lo, hi))) = target else {
        eprintln!("SKIP: 夹具前 {n} 页无「非正方形 + 连续非 synthetic 字符盒」可用");
        return;
    };
    // 选区 R 的旋转前显示空间 quads（rot=0：显示空间≡内容空间，selection_spans_pt 输出
    // 即 annotate_selection 落盘用几何）。
    let old_spans = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let text = v.text_pages.get(&page).expect("扫描页文本应已缓存");
        selection_spans_pt(text, lo, hi)
    });
    assert!(!old_spans.is_empty(), "选区 R 应产出至少一个 quad");
    // 造一条 pending 高亮（quads 与 annotate_selection 同源：selection_spans_pt 逐行矩形）。
    let id = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            let quads = old_spans.iter().map(|&(l, b, r, t)| [l, b, r, t]).collect();
            v.add_annotation(page, AnnotKind::Highlight, quads, cx);
            v.pending_annots.last().map(|a| a.id).expect("应已加入一条")
        })
    });
    // 旋转该页顺旋 90°（quarter=+1）→ dims[page] 宽高互换。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![page], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (h0, w0)
    });
    // 重载后文本层已清 → 重载旋转后文本，取同一选区 R 的新显示空间 spans 作期望值。
    let loaded = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(page))
    });
    assert!(loaded, "旋转页文本应可重载");
    let new_spans = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let text = v.text_pages.get(&page).expect("旋转后文本应已缓存");
        selection_spans_pt(text, lo, hi)
    });
    assert_eq!(
        new_spans.len(),
        old_spans.len(),
        "旋转前后选区应同构（同字符集同行组）"
    );
    // 判别式断言：旋转后 pending quads 应逐点吻合新显示空间 spans（±0.5pt）。
    let within = |a: f32, b: f32| (a - b).abs() <= 0.5;
    let got = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.pending_annots
            .iter()
            .find(|a| a.page == page)
            .map(|a| a.quads_pt.clone())
            .expect("旋转后该页应仍有待存注释")
    });
    assert_eq!(got.len(), new_spans.len(), "pending quads 数 = 新 spans 数");
    for ((l, b, r, t), q) in new_spans.iter().zip(got.iter()) {
        assert!(
            within(q.x0, *l) && within(q.y0, *b) && within(q.x1, *r) && within(q.y1, *t),
            "pending quad 应吻合旋转后新空间 spans：quad=({},{},{},{}) vs span=({l},{b},{r},{t})",
            q.x0,
            q.y0,
            q.x1,
            q.y1
        );
    }
    // 命中在旋转后新 quads 内应命中同一条注释（pt_to_window 逆映射回窗口 → 正向往返）。
    let (pcx, pcy) = (
        (new_spans[0].0 + new_spans[0].2) * 0.5,
        (new_spans[0].1 + new_spans[0].3) * 0.5,
    );
    let wpos = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pt_to_window(w, page, pcx, pcy)
    });
    let hit = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.focus_annot_at_window_pos(w, wpos, cx))
    });
    assert_eq!(hit, Some(id), "旋转后命中应落在该注释新 quads 内");
    // 撤销：RestoreMemory 恢复旧字节 + 旋转前快照 → quads 还原（不间断旋转后的变换改造）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.undo_last(cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (w0, h0)
    });
    let restored = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.pending_annots
            .iter()
            .find(|a| a.page == page)
            .map(|a| a.quads_pt.clone())
            .expect("撤销后该注释应仍在 pending")
    });
    assert_eq!(restored.len(), old_spans.len(), "撤销后 quads 数 = 旋转前");
    for ((l, b, r, t), q) in old_spans.iter().zip(restored.iter()) {
        assert!(
            within(q.x0, *l) && within(q.y0, *b) && within(q.x1, *r) && within(q.y1, *t),
            "撤销应还原旋转前 quads：quad=({},{},{},{}) vs span=({l},{b},{r},{t})",
            q.x0,
            q.y0,
            q.x1,
            q.y1
        );
    }
}

/// item 5：网格模式下插入空白页 → 插入后**保持网格模式**（`grid_hold_on_reload` 姿势）
/// 且**不滚动到新页**（anchor 抑制——网格不消费阅读滚动，退出网格仍回原阅读位置）；
/// 页数 +1、`pdf-grid` 容器在场（已回网格渲染）、新页出现在网格可视数据（页数已 +1）。
/// 单列模式插入保持 index 定位由既有 lib.rs mem op 测试覆盖，此处不重复。
#[gpui::test]
async fn grid_mode_insert_blank_page_stays_in_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, scroll_y0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), f32::from(-v.scroll.offset().y))
    });
    assert!(n >= 2, "夹具页数需 ≥2，实际 {n}");
    assert!(
        cx.debug_bounds("pdf-grid").is_some(),
        "插入前应处于网格视图"
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.insert_blank_page_after(0, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n + 1
    });
    let (count, mode, scroll_y) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.grid_mode(), f32::from(-v.scroll.offset().y))
    });
    assert_eq!(count, n + 1, "插入后页数 +1");
    assert!(
        mode,
        "网格模式插入空白页应保持网格模式（grid_hold_on_reload）"
    );
    assert!(
        cx.debug_bounds("pdf-grid").is_some(),
        "插入重载后 `pdf-grid` 容器应在场（仍在网格视图）"
    );
    assert!(
        (scroll_y - scroll_y0).abs() < 1.0,
        "插入后单列滚动应保持原位（grid 下 anchor 被抑制、不跳新页），{scroll_y0} → {scroll_y}"
    );
}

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

#[gpui::test]
#[ignore]
async fn pdf_scroll_storm_waste(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    // 既有 worker 计时通道（env 门控，OnceLock 惰性初始化 → 任何渲染前 set 即生效）；
    // edition 2024 下 set_var 走 unsafe 块。
    unsafe { std::env::set_var("VUICK_PDF_TIMING", "1") }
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
    let mut last_err: Option<String> = None;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (ok, err) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.is_loaded(),
                v.state.load_error.as_ref().map(|e| e.to_string()),
            )
        });
        last_err = err;
        if ok {
            loaded = true;
            break;
        }
    }
    if !loaded {
        eprintln!("DIAG_STORM_WASTE|NOT_LOADED（长档加载超时） load_error={last_err:?}");
        return;
    }
    // 打开后清尾到停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }

    let (pages, max_off, view_h, pw, dims) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height);
        (
            v.dims.len(),
            (v.total_height - vh).max(0.0),
            vh,
            v.page_width(),
            v.dims.clone(),
        )
    });

    // ---- 阶段 F（第一趟，缓存最冷）：中速拖（每帧 ~0.5 页 → Fast 带，无世代步进，满密
    // 封面每帧派发且全部渲染——suspect「已滚走页封面全量渲 + 结算滞后」的恶劣区）----
    const FAST_PPF: f32 = 0.5;
    let page_h_est = if pages > 0 {
        (max_off + view_h) / pages as f32
    } else {
        900.0
    };
    let frames_f = 160; // ~80 页冷扫，观滞后/回账
    let step_f = FAST_PPF * page_h_est;
    let out_f = run_storm_pass("FAST_0_5ppf", &holder, vcx, frames_f, step_f, max_off);
    // 排回顶部（冷扫只到部分；下一趟从头）。
    storm_drain_and_to_top(&holder, vcx);

    // ---- 阶段 A：极快 flick（每帧 ~8 页 >> 7 页大跳门 → nav_gen 每帧步进 → 队前 drop）----
    const FLICK_PPF: f32 = 8.0;
    const DRAG_PPF: f32 = 2.4;
    let frames_a = ((max_off / (FLICK_PPF * page_h_est)).ceil() as usize + 1)
        .max(20)
        .min(40);
    let out_a = run_storm_pass("FLICK_8ppf", &holder, vcx, frames_a, 0.0, max_off);
    // 阶段 A 后：滚回顶部 + 排空（含走廊），为阶段 B 清干净 worker 队列。
    storm_drain_and_to_top(&holder, vcx);
    // ---- 阶段 B：中快拖（每帧 ~2.4 页 < 7 页 → 无世代步进 → 已派走廊封面不被队前 drop；
    // 此趟 warm cache：显示重拖被 worker raw 缓存抹平）----
    let frames_b = ((max_off / (DRAG_PPF * page_h_est)).ceil() as usize + 1)
        .max(60)
        .min(150);
    let out_b = run_storm_pass("DRAG_2_4ppf", &holder, vcx, frames_b, 0.0, max_off);

    // ---- 阶段 G：网格风暴（「浏览全部页」= 网格视图；task 所述风暴低清 8/帧 + 带宽预熟 +
    // worker 侧 SetGridPrewarm 随中心重定，started 走 VUICK_PDF_TIMING 小尺度 PAGE-RENDER）----
    enter_grid(&holder, vcx);
    for _ in 0..30 {
        storm_pump_frame(vcx);
    }
    let out_g = run_grid_storm_pass(&holder, vcx);

    // ---- 最小需求 floor：直接渲最后 pass 的最终可见页 @ cover scale（理想系统只渲这组）----
    let (worker, doc_id, sf) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.worker.clone().expect("应已连 worker"),
            v.doc_id,
            v.scale_factor,
        )
    });
    let final_vis = out_b.1.clone();
    let (nav_now, zoom_now) = (out_b.5, out_b.6);
    eprintln!("DIAG_STORM_WASTE|BEGIN_MINIMAL");
    let t_min = Instant::now();
    let rxs: Vec<_> = final_vis
        .iter()
        .map(|&p| {
            let s = cover_scale(dims[p], pw, sf);
            worker.request_render(
                doc_id,
                RenderRequest { page: p, scale: s },
                nav_now,
                zoom_now,
            )
        })
        .collect();
    for rx in rxs {
        let _ = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("floor 渲染应成功")
            .expect("floor 渲染结果应为 Some");
    }
    let min_ms = t_min.elapsed().as_secs_f64() * 1e3;

    // ---- 汇总（各 pass + floor）----
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_F frames={frames_f} ppf={FAST_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_f.7,
        out_f.8,
        out_f.9,
        out_f.10,
        out_f.0,
        out_f.1.len(),
        out_f.2,
        out_f.3,
        out_f.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_A frames={frames_a} ppf={FLICK_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_a.7,
        out_a.8,
        out_a.9,
        out_a.10,
        out_a.0,
        out_a.1.len(),
        out_a.2,
        out_a.3,
        out_a.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_B frames={frames_b} ppf={DRAG_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_b.7,
        out_b.8,
        out_b.9,
        out_b.10,
        out_b.0,
        out_b.1.len(),
        out_b.2,
        out_b.3,
        out_b.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_FLOOR final_needed={} floor_final_ms={min_ms:.0}",
        final_vis.len()
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_G grid_settle_ms={:.0} visible_needed={} consumed={} storm_frames={}/{}",
        out_g.0, out_g.1, out_g.2, out_g.3, out_g.4
    );
}

/// **B2 单密度决策探针（K199 受理门，断言-free）**：只探 worker `request_grid` API 的
/// 延迟/带宽属性，不跑 view 调度器（几何走纯函数、请求直发 worker，零生产代码改动）——
/// 主 agent 按数字裁决「纯单密度 / 双档 / 超帧降密度」。四段 + 基线：
///  - S1 串行延迟表：T_full（=grid_card_width×sf）/ T_512 / T_640（ms/卡，远页冷，3 轮中位）；
///  - S2 并行带填 floor：`grid_visible_range` 全带页**同时**发 640 请求、recv 全部；
///  - S3 预算逐帧结算：模拟单密度调度器每帧放 B 个 640 请求（16ms/帧），统计带 100% 填满帧数/墙钟；
///  - S4 QUICK 温解码三查：同页 T_640冷 vs T_quick vs T_640温（复用解码缓存否）；
///  - 基线：同场景 `run_grid_storm_pass`（现双档）→ settle_dual_ms/needed/consumed。
/// 先进性：进网格 → 清尾到「可视带全员在场 + 视图在途空」→ **空几何沉默 worker 带宽预熟**
/// 再探测（防入口调度 backlog / 预熟后台栅格污染）；sf=1/2 各自独立跑、同一构建（K94）。
///
/// ```text
/// cargo test -p pdf grid_single_density_settle_probe --release -- --ignored --nocapture --test-threads=1
/// （前置：VUICK_PDFIUM=<dist\bin\pdf\pdfium-154.0.8035.0.dll>；夹具 target/pdf测试长.pdf，缺则回退 pdf测试2.pdf）
/// ```
#[gpui::test]
#[ignore]
async fn grid_single_density_settle_probe(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    use std::time::{Duration, Instant};

    // 夹具：优先长档 242p（真实极值 16MB）；缺则回退 pdf测试2.pdf（87p，口径弱一档）。
    let paths = test_util::test_pdf_paths();
    let long = paths[0].parent().expect("夹具父目录").join("pdf测试长.pdf");
    let path = if long.exists() {
        long
    } else {
        eprintln!("NOTE: pdf测试长.pdf 缺失 → 回退 pdf测试2.pdf（87p，密度口径偏弱）");
        paths[0].clone()
    };

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(path.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor().advance_clock(Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    // 清尾停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..120 {
        storm_pump_frame(vcx);
    }

    for &sf in &[1.0f32, 2.0] {
        // sf 覆写走既有测试钩子：窗口 scale_factor（`ensure_window` 每帧重写 `v.scale_factor`）。
        vcx.update(|w, _| w.set_scale_factor(sf));
        for _ in 0..3 {
            let _ = vcx.refresh();
            vcx.run_until_parked();
        }
        // 进入网格取真实滚动容器几何（sf 不改逻辑布局，只改 worker 目标设备 px）。
        enter_grid(&holder, vcx);
        let (worker, doc_id, vw, vh, dims, grid_card) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            (
                v.worker.clone().expect("应已连 worker"),
                v.doc_id,
                b.size.width.as_f32(),
                b.size.height.as_f32(),
                v.dims.clone(),
                v.grid_card_width(),
            )
        });
        // 清尾：待可视带全员在场 + 视图在途空（入口调度 backlog 真清空），再开始探测。
        let layout = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, vw);
        let ok_band = grid_visible_range(&layout, 0.0, vh);
        let Some((b0, b1)) = ok_band else {
            eprintln!("DIAG_GRID_SINGLE|sf={sf:.0}|NO_VIS_BAND vw={vw:.0} vh={vh:.0}");
            continue;
        };
        for _ in 0..1500 {
            storm_pump_frame(vcx);
            let (pg, textured) = vcx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_grid.len(),
                    (b0..=b1).all(|p| v.grid_thumbs.contains_key(&p)),
                )
            });
            if pg == 0 && textured {
                break;
            }
        }
        // 空几何沉默 worker 带宽预熟（近/中带空 → 不再后台逐页栅格，防污染探测窗）。
        let quick_target = grid_quick_target_px(grid_card * sf);
        worker.set_grid_prewarm(
            doc_id,
            grid_card,
            quick_target / sf,
            sf,
            crate::pdf::parser::GridPrewarmGeom {
                center_page: 0,
                window: (0, 0),
                near: (0, 0),
                storm: false,
            },
        );
        for _ in 0..5 {
            storm_pump_frame(vcx);
        }

        // 清残留 view 风暴窗状态：探针模拟**单密度调度**，不继承上一 sf 的突发窗（worker
        // 出队 Grid 若页出 `grid_storm_window_mirror` 直接 drop → 返 None）。世代用合成
        // `u64::MAX`：只测纯 worker 延迟/带宽，禁被 view 调度器镜像世代 drop 污染（K94）。
        worker.set_grid_storm_window(doc_id, None);

        // S1 冷区：每次 sf 用上一 sf 未碰过的区域 + 桶，防 grid 缓存 LRU 残留污染。
        //  sf=1 用 3/4 区；sf=2 用尾区（sf=1 已把 0..62/141..171/181..195/末页 渲进 640 桶）。
        let s1_base = if sf == 1.0 {
            dims.len() * 3 / 4
        } else {
            dims.len().saturating_sub(16)
        };
        let card640 = 640.0f32 / sf;
        let wait = |rx: std::sync::mpsc::Receiver<Option<RenderResult>>| {
            rx.recv_timeout(Duration::from_secs(120)).ok().flatten()
        };
        // 诊断（sf=None 根因排查，最终修为合成世代）：worker 存活 / 缓存态 / 首请求 recv 判别。
        {
            let cache_len = worker.grid_cache_len(doc_id);
            let probe = worker.request_grid(doc_id, s1_base, card640, sf, u64::MAX, u64::MAX);
            let disc = match probe.recv_timeout(Duration::from_secs(10)) {
                Ok(Some(r)) => format!("Ok(Some {}x{})", r.width, r.height),
                Ok(None) => "Ok(None)".to_string(),
                Err(e) => format!("Err({e:?})"),
            };
            eprintln!(
                "DIAG_GRID_SINGLE|sf={sf:.0}|doc_id={doc_id} pages={} cache_len={cache_len} card640={card640:.1} probe_rx={disc}",
                dims.len()
            );
        }

        // ---- S1 串行延迟表（远页冷；3 轮 × 5 页不相交，逐 target 中位）----
        let mut t_full = 0.0f64;
        let mut t_512 = 0.0f64;
        let mut t_640 = 0.0f64;
        for (name, target_px) in [
            ("full", grid_card * sf),
            ("512", 512.0f32),
            ("640", 640.0f32),
        ] {
            let card = target_px / sf;
            let mut rounds = [0.0f64; 3];
            for r in 0..3 {
                let t0 = Instant::now();
                for k in 0..5 {
                    let rx = worker.request_grid(
                        doc_id,
                        s1_base + r * 5 + k,
                        card,
                        sf,
                        u64::MAX,
                        u64::MAX,
                    );
                    let _ = wait(rx);
                }
                rounds[r] = t0.elapsed().as_secs_f64() * 1e3 / 5.0;
            }
            rounds.sort_by(|a, b| a.partial_cmp(b).unwrap());
            match name {
                "full" => t_full = rounds[1],
                "512" => t_512 = rounds[1],
                _ => t_640 = rounds[1],
            }
        }

        // ---- S2 并行带填 floor（全带同发 640、recv 全部）----
        let cards = b1 - b0 + 1;
        let t0 = Instant::now();
        let rxs: Vec<_> = (b0..=b1)
            .map(|p| worker.request_grid(doc_id, p, card640, sf, u64::MAX, u64::MAX))
            .collect();
        let mut got = 0usize;
        for rx in rxs {
            if wait(rx).is_some() {
                got += 1;
            }
        }
        let fill_640_ms = t0.elapsed().as_secs_f64() * 1e3;

        // ---- S3 预算逐帧结算（快滚占位填满延迟，B=4/8/12/16；70% 档冷区）----
        // 注意：同一 sf 内各 B 用同一 640 桶 → B4 为「本轮首次冷填」（render 受带宽限），
        // B8+ 命中 B4 已缓存 → 测「已温带 release-bound 上限」——两者一起构成快滚填满全相
        // （冷首曝 render-bound ≈ cards×T_640；回看/后续带 warm ≈ ceil(cards/B) 帧）。
        let off3 = (layout.total_height - vh).max(0.0) * 0.7;
        let Some((c0, c1)) = grid_visible_range(&layout, off3, vh) else {
            eprintln!("DIAG_GRID_SINGLE|sf={sf:.0}|NO_BAND3 off3={off3:.0}");
            continue;
        };
        let mut settle = String::new();
        for b in [4usize, 8, 12, 16] {
            let mut pending: std::collections::VecDeque<usize> = (c0..=c1).collect();
            let mut inflight: Vec<(usize, std::sync::mpsc::Receiver<Option<RenderResult>>)> =
                Vec::new();
            let mut frames = 0usize;
            let mut done = 0usize;
            let t0 = Instant::now();
            while !pending.is_empty() || !inflight.is_empty() {
                frames += 1;
                for _ in 0..b {
                    if let Some(p) = pending.pop_front() {
                        inflight.push((
                            p,
                            worker.request_grid(doc_id, p, card640, sf, u64::MAX, u64::MAX),
                        ));
                    } else {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
                let mut i = 0;
                while i < inflight.len() {
                    match inflight[i].1.try_recv() {
                        Ok(Some(_)) => {
                            done += 1;
                            inflight.remove(i);
                        }
                        Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            inflight.remove(i);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            i += 1;
                        }
                    }
                }
            }
            settle.push_str(&format!(
                " B{b}={frames}f/{:.0}ms(done={done})",
                t0.elapsed().as_secs_f64() * 1e3
            ));
        }

        // ---- S4 QUICK 温解码三查（同页：640冷 → quick → 640温）----
        let p4 = dims.len() - 1;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, card640, sf, u64::MAX, u64::MAX));
        let t_640_cold = t0.elapsed().as_secs_f64() * 1e3;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, quick_target / sf, sf, u64::MAX, u64::MAX));
        let t_quick = t0.elapsed().as_secs_f64() * 1e3;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, card640, sf, u64::MAX, u64::MAX));
        let t_640_warm = t0.elapsed().as_secs_f64() * 1e3;

        // ---- 基线：现双档 `run_grid_storm_pass`（同场景；风暴首帧中心变 → 恢复真实预熟）----
        let out_g = run_grid_storm_pass(&holder, vcx);

        eprintln!(
            "DIAG_GRID_SINGLE|sf={sf:.0}|T_full/T_512/T_640={t_full:.1}/{t_512:.1}/{t_640:.1}ms/card|cards={cards} fill_640_ms={fill_640_ms:.0} got={got}/{cards}|settle:{settle}|640warm_vs_cold={t_640_warm:.1}/{t_640_cold:.1} quick={t_quick:.1}|settle_dual={:.0}ms needed={} consumed={} storm={}/{}|grid_card={grid_card:.0} quick_px={quick_target:.0}",
            out_g.0, out_g.1, out_g.2, out_g.3, out_g.4
        );

        // 退出网格（清 view 网格资源），供下一 sf 重新进入。
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_grid_mode(false, cx);
            });
        });
        for _ in 0..10 {
            storm_pump_frame(vcx);
        }
    }
}

/// 批S1 **判别式回归**：阅读模式 Fast 带滚动风暴「never-start」——已滚走页封面不派发/
/// 不被 worker 渲成浪费、停滚即回账。与 [`Self::pdf_scroll_storm_waste`] 探针同驱动
/// （长档 242p image、连续视图、0.5 页/帧 160 帧冷扫 = Fast 带常量速度），但改为**硬断言**
/// 而非纯打印；计时项（settle ≤60ms 等）仍留在探针（防 flaky，K53）。
///
/// 判别（K173/K201，撤掉批S1 必红，禁测「请求数」假绿——②用的是 worker **实际启动**的
/// 封面渲染数 `cover_render_started()`，非 view 派发计数）：
/// ① **结构断言（主判别，撤批S1 必红）**：风暴期任何时刻 `pending_cover` 都不含「距当前
///    可见中心 > [`config::pdf::FAST_COVER_HORIZON_PAGES`]」的页——批S1 的
///    「封面窗 horizon 收窄 + 在途驻留剪枝」把已滚走页封面挡在队外/尽快逐出队列；
///    撤掉任一本就红包（残余在途封面会象基线那样滞后中心 >3 页，见
///    `DIAG_STORM_DISC|horizon_violation`）。纯几何、与 worker 快慢无关，debug/release 都稳；
/// ② **松回归上限（非判别，仅防严重回潮）**：风暴窗口内 started covers ≤ 24——调试构建
///    单 worker ~10× 慢使计数升到 ~15、release ~7-8，跨环境不可用紧界（紧界会 flaky，故
///    不按 brief 建议的 ≤4 硬锁；权威计数/口径看 #[ignore] 探针的
///    `[PASS_FAST_0_5ppf storm] started=` 行）；
/// ③ **回账**：停滚后 ≤150 帧泵内最终可见页封面/瓦片必达（不能因世代放宽把当前可见页也误 drop）。
///
/// ```text
/// cargo test -p pdf fast_storm_never_start_discriminative --release -- --nocapture
/// （前置 VUICK_PDFIUM=<dist\bin\pdf\pdfium-154.0.8035.0.dll>）
/// ```
#[gpui::test]
async fn fast_storm_never_start_discriminative(cx: &mut TestAppContext) {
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
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    // 等长档加载完成（与探针同网格姿势）。
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    // 打开后清尾停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }
    let (pages, max_off, view_h) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height);
        (v.dims.len(), (v.total_height - vh).max(0.0), vh)
    });

    // ---- Fast 风暴：每帧 ~0.5 页（Fast 带常量速度、无大跳、无世代步进），冷扫 160 帧 ----
    let page_h_est = if pages > 0 {
        (max_off + view_h) / pages as f32
    } else {
        900.0
    };
    let step_f = 0.5 * page_h_est;
    let started0 = crate::pdf::parser::cover_render_started();
    let mut horizon_violation: Option<(usize, usize, usize)> = None; // (page, center, dist)
    let mut max_pending = 0usize;
    for k in 0..160usize {
        let off = ((k + 1) as f32 * step_f).min(max_off);
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(&mut vcx);
        // ① 结构断言：pending_cover 每页距「当前可见中心」≤ horizon（滚走页封面不进队）。
        let (center, pend) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let center = if vis.is_empty() {
                0
            } else {
                (vis[0] + vis[vis.len() - 1]) / 2
            };
            let pend: Vec<usize> = v.pending_cover.keys().copied().collect();
            (center, pend)
        });
        max_pending = max_pending.max(pend.len());
        for p in pend {
            let d = p.abs_diff(center);
            if d > config::pdf::FAST_COVER_HORIZON_PAGES {
                horizon_violation.get_or_insert((p, center, d));
            }
        }
    }
    assert!(
        horizon_violation.is_none(),
        "风暴期 pending_cover 含超出 horizon 的页（已滚走页封面不应留在队内）: {horizon_violation:?}"
    );
    // ② 松回归上限：worker 实际启动的封面渲染数（工人出队世代 drop 不计）。紧界跨 env 会 flaky
    // （debug ≈15 / release ≈7-8），这里只挡「撤批S1 后回潮」这种数量级回退；权威口径见探针。
    let started = crate::pdf::parser::cover_render_started() - started0;
    assert!(
        started <= 24,
        "风暴窗口 started covers={started}（>24 = 数量级回潮，已滚走页封面被 worker 大面渲染）",
    );
    // ③ 回账：停滚后 ≤150 帧泵内最终可见页封面/瓦片必达（不得因世代放宽误 drop 当前可见页）。
    let mut reached = false;
    let mut final_vis: Vec<usize> = Vec::new();
    for _ in 0..150usize {
        storm_pump_frame(&mut vcx);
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
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "停滚 150 帧内最终可见页 {final_vis:?} 仍无封面/瓦片（回账失败）"
    );
    eprintln!(
        "DIAG_STORM_DISC|started={started} max_pending={max_pending} final_vis={final_vis:?}"
    );
}

/// 批S2 **判别式回归**：网格风暴预熟/风暴派发不把 pdfium 时间花在「已滚走旧中心的整带」上，
/// 落底带（停滚最终可见带）及时供给。与 [`Self::pdf_scroll_storm_waste`] 探针同驱动（长档
/// 242p、进入网格、40 帧扫顶→底），但改**硬断言**。判别（K201/K173，撤批S2 修复必红）：
/// ① **风暴窗 never-start 有界**（2026-12-01 规格反转：从「每帧中心变 `grid_step_gen` 世代杀」
///    改为 `grid_storm_window_range` 区间化风暴窗——滚期每帧世代杀把在途全 drop 致 0 落地、
///    是「网格滚动加载空白」根因之一；2026-12-01 评审收紧：**集合级「窗外 0 渲」**——风暴
///    **期间新增**缩略图页 ⊆ 窗 union 区间（防单词计数 bound 被整档扫描大 union 稀释成
///    无判别力；整档扫描 union≈198/242，故计数界只挡「窗口失效/数量级越界」，**红测主力 =
///    ② 回账**——基线下落底带 0/22 整结算窗不可达判红）。
/// ② **回账**：停滚后 ≤[`GRID_SETTLE_FRAMES_BOUND`] 帧泵内最终可见带（落底带）每页「有图」
///    （`grid_thumbs` 含当前桶或低清桥）——窗内照常渲染 + 停滚即停窗（`None` + 一次世代步进）
///    让 idle 升级 → 落底带及时供给（基线 consumed 0/22 整结算窗 6s 不可达）。
/// ③ **结构（保留窗口径）**：风暴期 `pending_grid` 每页 ⊆ `grid_keep_range`（可视带 ±
///    [`GRID_ROW_BUFFER`]+[`GRID_KEEP_ROWS`] 行 = `evict_grid_thumbs` 的实际保留区间）——「派发/
///    驻留窗不越界到已滚走整带」的结构不变量。旧断言锁「距可视中心 ≤4 行」连可视带半宽都
///    容不下（本机视口 ~4.75 行即越界）属既有紧界伪断言，按 evict 结构口径重定位。
#[gpui::test]
async fn grid_storm_prewarm_no_scrolled_away_render(cx: &mut TestAppContext) {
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
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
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
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档网格判别式应加载完成");
    // 进入网格 + 首屏清尾（预熟把起滚首带填进 worker 缓存 → 首带卡不重复渲）。
    let (_vw, vh, rows, total_h) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32().max(1.0),
        );
        (
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            l.rows,
            l.total_height,
        )
    });
    enter_grid(&holder, &mut vcx);
    for _ in 0..60 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rows > 12, "长档网格需 ≥13 行，实际 {rows}");
    let max_off = (total_h - vh.max(1.0)).max(0.0);
    let frames = rows.max(12).min(40);

    // 风暴扫顶→底（每帧大步进 → 必入风暴态）。
    let gr0 = crate::pdf::parser::grid_render_started();
    // ①「窗外 0 渲」集合级对拍基准：风暴前已就绪卡（首屏清尾 + 进入网格 idle 铺满）——集合证
    // 断只锁「风暴**期间新增**缩略图页 ⊆ 窗 union」，不把预热既有卡误算成窗外。
    let thumbs0: std::collections::HashSet<usize> = vcx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_thumbs
            .keys()
            .copied()
            .collect()
    });
    // ① 收集风暴窗 union + ③ keep-range 结构检查（同帧、与 view 推送 `grid_storm_window_range`
    // 同一纯函数/同一布局 → 两路同源对拍）。
    let mut win_intervals: Vec<(usize, usize)> = Vec::new();
    let mut keep_violation: Option<(usize, usize, usize)> = None; // (page, k_start, k_end)
    for k in 0..frames {
        let off = max_off * (k + 1) as f32 / frames as f32;
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(&mut vcx);
        // ③ 结构断言：pending_grid 每页 ⊆ `grid_keep_range`（`evict_grid_thumbs` 的实际保留区间
        // = 可视 ± GRID_ROW_BUFFER+GRID_KEEP_ROWS 行）——「派发/驻留窗不越界到已滚走整带」的
        // 结构不变量（替代旧「距中心 ≤4 行」紧界伪断言，见函数文档③）。
        let (pending, keep) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            (
                v.pending_grid.keys().copied().collect::<Vec<_>>(),
                grid_keep_range(&l, off_y, b.size.height.as_f32().max(1.0)),
            )
        });
        if let Some((k_start, k_end)) = keep {
            for p in pending {
                if p < k_start || p > k_end {
                    keep_violation.get_or_insert((p, k_start, k_end));
                }
            }
        }
        // ① 风暴窗 union：与 view 推送同一纯函数（可视带 + 方向 GRID_STORM_AHEAD_ROWS 行）。
        // 方向恒 +1（单调下滚）；`grid_storm_window_range(dir=1)` 就等于 view 每帧中心变时的推送。
        if let Some(win) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            grid_storm_window_range(&l, off_y, b.size.height.as_f32().max(1.0), 1, v.dims.len())
        }) {
            win_intervals.push(win);
        }
    }
    assert!(
        keep_violation.is_none(),
        "风暴期 pending_grid 含保留窗(`grid_keep_range`)外页（派发不应越界到已滚走带）: {keep_violation:?}"
    );
    // ① 风暴窗 union 区间集：合并重叠/相邻区间（窗外 0 渲 + 每页 ≤1 次 → 渲染 ⊆ union）。
    win_intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for w in win_intervals {
        if let Some((_cs, ce)) = merged.last_mut()
            && w.0 <= *ce + 1
        {
            *ce = (*ce).max(w.1);
        } else {
            merged.push(w);
        }
    }
    let union_pages: usize = merged.iter().map(|(a, b)| b - a + 1).sum();
    // ① **集合级「窗外 0 渲」**：风暴**期间新增**进 `grid_thumbs` 的页（storm 开始前无卡、
    // sweep 结束后有卡 = 该页在风暴期内被 worker 渲出上屏）必须 ⊆ 窗 union 区间——窗外
    // never-start 被破坏（worker 渲了滚走的旧带页）即使计数侥幸在界内也会在此集合级红。
    let storm_added_outside: Vec<usize> = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_thumbs
            .keys()
            .copied()
            .filter(|&p| !thumbs0.contains(&p))
            .filter(|&p| !merged.iter().any(|&(a, b)| a <= p && p <= b))
            .collect()
    });
    assert!(
        storm_added_outside.is_empty(),
        "窗外 0 渲：风暴期新增缩略图页含窗 union 外页 {storm_added_outside:?}（worker 渲了已滚走旧带）"
    );
    // ① 计数 sanity bound（**非判别主体**）：`storm_renders` 在风暴结束时刻取样（结算期 FULL/
    // QUICK 升级会把落底带每页再渲一次 = 正常 idle 升级，不属风暴窗账）。整档扫描使窗 union
    // ≈ 全页（198/242），故本 bound 只挡「窗口完全失效/渲染数量级越界」——**红测主力是 ②
    // 回账**（基线 ≈152 不是靠计数界判，而是落底带 0/22 整结算窗不可达判红，见函数文档①）。
    let storm_renders = crate::pdf::parser::grid_render_started() - gr0;
    const STORM_WINDOW_SLACK: u64 = config::pdf::GRID_QUICK_PREFETCH_INFLIGHT as u64; // 每帧预算级余量
    assert!(
        storm_renders as u64 <= union_pages as u64 + STORM_WINDOW_SLACK,
        "风暴窗 never-start：sweep 期渲染 {storm_renders} > 窗 union {union_pages} + slack({STORM_WINDOW_SLACK})（窗外 0 渲 + 每页≤1 被破坏）"
    );

    // ② 回账：停滚后 ≤GRID_SETTLE_FRAMES_BOUND 帧内最终可见带（落底带）每页「有图」。
    const GRID_SETTLE_FRAMES_BOUND: usize = 900;
    let mut settle_frames = 0usize;
    let mut done = false;
    let mut final_band: (usize, usize) = (0, 0);
    for fi in 0..GRID_SETTLE_FRAMES_BOUND {
        storm_pump_frame(&mut vcx);
        settle_frames = fi + 1;
        let (ok, band) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            let Some((p0, p1)) = grid_visible_range(&l, off_y, b.size.height.as_f32().max(1.0))
            else {
                return (false, (0, 0));
            };
            let need = p1.saturating_sub(p0) + 1;
            let consumed = (p0..=p1).filter(|p| v.grid_thumbs.contains_key(p)).count();
            (consumed == need, (p0, p1))
        });
        final_band = band;
        if ok {
            done = true;
            break;
        }
    }
    // ② 终局断言：停滚 ≤GRID_SETTLE_FRAMES_BOUND 帧内落底带每页「有图」。
    let (need, consumed) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (final_band.1 - final_band.0 + 1, {
            let (p0, p1) = final_band;
            (p0..=p1).filter(|p| v.grid_thumbs.contains_key(p)).count()
        })
    });
    assert!(
        done && consumed == need,
        "停滚 {GRID_SETTLE_FRAMES_BOUND} 帧内落底带 {final_band:?} 应全有图（consumed {consumed}/{need}，基线 0/22 整结算窗不可达）"
    );
    assert!(
        settle_frames > 0 && settle_frames <= GRID_SETTLE_FRAMES_BOUND,
        "停滚应在 {GRID_SETTLE_FRAMES_BOUND} 帧内结算（实测 {settle_frames}）"
    );
    eprintln!(
        "DIAG_STORM_GRID_DISC|storm_renders={storm_renders} union_pages={union_pages} settle_frames={settle_frames} final_band={final_band:?} consumed={consumed}/{need}"
    );
}

/// 批S1 P1 配套回归：**多页可见 + Fast 带**下 never-start 的 horizon 必须与可见跨页宽耦合
/// （动态 horizon = `[`config::pdf::FAST_COVER_HORIZON_PAGES`].max(可见页数.div_ceil(2) + 1)`，
/// 见 [`PdfViewer::fast_cover_horizon_pages`] 与契约测试 `fast_cover_horizon_contract_*`）。
/// 背景（评审 P1 反例）：连续模式缩放到单屏 ≥8 页可见（900px 视口、页显示高 ≈110px、
/// zoom≈0.12，vis=0..8、center_vis=4 时边缘可见页 8 距 4）时，**固定 3 页** horizon 会把真可见页
/// 排除在派发窗外、且 `pending_cover.retain`/`evict_covers` 摘除其在途封面 → 风暴期边缘可见页
/// 降级为糊占位。
///
/// 判别（撤动态 horizon 回固定 3 必红，两条互补）：
/// ① **impl 内 `debug_assert` 契约门**：`schedule_fast_covers` 算出 `fast_horizon` 后
///    `debug_assert!(horizon ≥ 可见页数/2 + 1)`——本测试强制 Fast 带 + 9 页可见驱动该路径，
///    回退固定 3（horizon=3 < 5）即在 debug 构建断言红（测试即 debug 运行）；release 场景由
///    `fast_cover_horizon_contract_*` 纯函数契约测试兜底；
/// ② 结构断言：风暴期 `pending_cover` 每页距可见中心 ≤ 动态 horizon（prune 半套不越界）。
/// ③ 回账：停滚 ≤150 帧内全部最终可见页封面/瓦片必达（不回退持久糊占位）。
/// 复用探针/判别式同款驱动（长档 242p image、连续 1500×900），zoom 直接收缩至单屏 ≥8 页；
/// 速度态与位移解耦（强制 `scroll_velocity=400` 走 Fast 分支、位移 ~0.02 页/帧）——实测速度
/// EMA 被每帧多次 `ensure_window` 的零位移子调用稀释，物理位移到不了 Fast、而 9 页可见的封面
/// 在真实 Fast 速度下又必然追不上（背压淹没 horizon 差异），故解耦后确定性驱动评审路径。
#[gpui::test]
async fn fast_storm_multi_page_visible_never_start_keeps_all_visible(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard2 = test_util::lock().lock().unwrap();
    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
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
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }

    // 多页可见：直接收缩阅读缩放（绕过 ZOOM_MIN，构造「单屏 ≥8 页可见」的几何，评审 P1
    // 场景）——`page_width = base_w × zoom`，A4 页在 900px 视口下 zoom≈0.05（**fit-width
    // 默认 base_w = 内容宽 1460**；旧 contain 值 0.115 按 base_w=636 校准，页宽放大 2.3× 后
    // 显示高翻倍、单屏只剩 4 页——需按新基线下调）→ 显示高 ≈104px → ~8-9 页可见。
    // ① 设小 zoom；② 按新 `page_width` 重算 layout（`compute_layout`，同
    // `set_zoom` 姿势——`base_w` 与 zoom 正交，后续 `ensure_window` 不覆写）；③ 复核可见页数。
    vcx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.zoom = 0.05;
            let pw = v.page_width();
            let (tops, total) = compute_layout(&v.dims, pw);
            v.page_tops = tops;
            v.total_height = total;
            v.scroll.set_offset(gpui::point(px(0.), px(0.)));
            v.last_scroll_y = 0.0;
        });
    });
    storm_pump_frame(&mut vcx);
    let (pages, total_height, _view_h, vis0) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
        let off_y = f32::from(-v.scroll.offset().y);
        let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
        (v.dims.len(), v.total_height, vh, vis)
    });
    // 前提：单屏须 ≥8 页可见（否则「边缘可见页距中心 >3」的判别几何不成立）。
    assert!(
        vis0.len() >= 8,
        "前提：单屏应 ≥8 页可见（zoom 收缩后），实况 {} 页（vis0={vis0:?}）",
        vis0.len()
    );
    let page_h_est = (total_height / pages.max(1) as f32).max(1.0);

    // —— Fast 带风暴（评审 P1 场景：≥8 页可见 + Fast 带）。**速度态与位移解耦**：每帧把
    // `scroll_velocity` 强制到 400（[160,480) → Fast 带、非 VeryFast；实测速度 EMA 被每帧多次
    // ensure_window 的零位移子调用稀释，物理位移到不了 Fast），位移仅 2.1px/帧
    // （> STOP_DETECT_PX=2 防停稳直落 Slow、又小到可见页集合几乎不动）。每帧都走
    // `schedule_fast_covers`（评审对象）——其内含批S1 P1 的 `debug_assert` 契约门
    // （horizon ≥ 可见页数/2 + 1），9 页可见下若回退固定 3 即在其红（debug 构建，
    // 正测试运行覆盖该路径）。
    let mut max_pend_over_horizon: Option<(usize, usize, usize)> = None; // (page, center, dist)
    let mut max_vis_unsup = 0usize;
    for k in 0..30usize {
        let off = (k + 1) as f32 * 2.1;
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll.set_offset(gpui::point(px(0.), px(-off)));
                v.scroll_velocity = 400.0; // 强制 Fast 带（EMA 会被零位移子调用稀释）
            });
        });
        storm_pump_frame(&mut vcx);
        let (vis, pend, cover_has, tile_has) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let off_y = f32::from(-v.scroll.offset().y);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let pend: Vec<usize> = v.pending_cover.keys().copied().collect();
            let cover_has: std::collections::HashSet<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.cover.is_some())
                .map(|(i, _)| i)
                .collect();
            let tile_has: std::collections::HashSet<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.tiles.is_empty())
                .map(|(i, _)| i)
                .collect();
            (vis, pend, cover_has, tile_has)
        });
        assert!(!vis.is_empty(), "k={k}：可见页不应为空");
        // ① prune 半套结构：pending_cover 每页距可见中心 ≤ 动态 horizon（滚动已走页封面
        // 不进队/尽快被逐；可见页全部在 horizon 内不受影响）。结构与时序无关。
        let center_vis = (vis[0] + vis[vis.len() - 1]) / 2;
        let dyn_h = PdfViewer::fast_cover_horizon_pages(vis.len());
        for p in &pend {
            let d = p.abs_diff(center_vis);
            if d > dyn_h && max_pend_over_horizon.is_none() {
                max_pend_over_horizon = Some((*p, center_vis, d));
            }
        }
        max_vis_unsup = max_vis_unsup.max(
            vis.iter()
                .filter(|&&p| {
                    !(cover_has.contains(&p) || tile_has.contains(&p) || pend.contains(&p))
                })
                .count(),
        );
    }
    assert!(
        max_pend_over_horizon.is_none(),
        "pending_cover 含超出动态 horizon 的页（滚走页封面不应留队）: {max_pend_over_horizon:?}",
    );
    eprintln!(
        "DIAG_STORM_P1|vis0={} page_h={page_h_est:.0} max_pend_over_horizon={max_pend_over_horizon:?} \
             max_vis_unsup={max_vis_unsup}",
        vis0.len()
    );
    // ③ 回账：停滚 ≤150 帧内全部最终可见页封面/瓦片必达（不回退持久糊占位）。
    let mut reached = false;
    let mut final_vis: Vec<usize> = Vec::new();
    for _ in 0..150usize {
        storm_pump_frame(&mut vcx);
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
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "停滚 150 帧内最终可见页 {final_vis:?} 仍无封面/瓦片（多页可见回账失败）"
    );
    eprintln!("DIAG_STORM_P1|reached=true final_vis={final_vis:?}");
}

/// 批S1 P1 纯函数契约测试（无 pdfium、确定性）：
/// [`PdfViewer::fast_cover_horizon_pages`] 对任意可见页数必须同时满足
/// ① 不低于固定基线 `config::pdf::FAST_COVER_HORIZON_PAGES`（保守下限不变）；
/// ② 覆盖「可见跨页宽的一半 + 1」（可见跨页 len，每端分到 (len−1) ≈ ≤(len-1)/2 页，中心页 +1 页
///    余量）——即任意连续全屏跨页宽都完整落在派发窗/剪枝窗内，杜绝评审 P1 的
///    「≥8 页可见时固定 3 页 horizon 把边缘真可见页排除/摘除在途封面」。
/// 判别：撤动态 horizon（恒返固定 3）→ `h(8) >= 4` 断言红；本测试是 release/任何构建共用的
/// 契约门（impl 内 `debug_assert` 只在 debug 触发，两者互补见 `fast_storm_multi_page_visible_*`）。
#[test]
fn fast_cover_horizon_contract_covers_full_visible_span() {
    for len in 1..=24usize {
        let h = PdfViewer::fast_cover_horizon_pages(len);
        assert!(
            h >= config::pdf::FAST_COVER_HORIZON_PAGES,
            "动态 horizon {h} 低于固定基线 {}（可见页数 {len}）",
            config::pdf::FAST_COVER_HORIZON_PAGES
        );
        assert!(
            h >= (len.saturating_sub(1)).div_ceil(2),
            "动态 horizon {h} 未覆盖可见跨页 {len} 的远端边缘：应 ≥ (len-1)/2 = {}",
            (len.saturating_sub(1)).div_ceil(2)
        );
    }
    assert!(
        PdfViewer::fast_cover_horizon_pages(8) >= 4,
        "8 页可见必须 horizon ≥ 4（评审 P1 反例回退固定 3 即红）"
    );
    assert_eq!(PdfViewer::fast_cover_horizon_pages(1), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(2), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(3), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(4), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(5), 4);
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

/// 包4 4e 判别：`drain_slot_images` 整槽驱逐**完整性**（K14 防漏收）——全字段注入后调用，
/// 断言：cover / prev_cover / zoom_base 逐片 / thumb / mid / prefetch_cover / tiles 全部被收进
/// `out`（canonical 顺次 = cover→prev→zoom_base→thumb→mid→prefetch→tiles），槽位纹理字段
/// 清空、`zoom_base_scale` 归 0。今后新增纹理字段漏收即红（K14：漏 drop_image 累积显存）。
#[test]
fn drain_slot_images_collects_all_textures_in_order() {
    use crate::pdf::layout::{Slot, TileSlot};
    let make_img = |ch: u8| crate::render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("测试位图");
    let wrap = |img: std::sync::Arc<gpui::RenderImage>| TileSlot { image: img, x0: 0, y0: 0, w: 1, h: 1 };
    let mut slot = Slot::default();
    let (c, pc, z1, z2, th, m, pf, t1) = (
        make_img(1), make_img(2), make_img(3), make_img(4), make_img(5),
        make_img(6), make_img(7), make_img(8),
    );
    slot.cover = Some(c.clone());
    slot.prev_cover = Some(pc.clone());
    slot.zoom_base = vec![wrap(z1.clone()), wrap(z2.clone())];
    slot.zoom_base_scale = 2.0;
    slot.thumb = Some(th.clone());
    slot.mid = Some(m.clone());
    slot.prefetch_cover = Some(pf.clone());
    // 单瓦片（`tiles` 是 HashMap、顺次本就非确定——旧实现亦只保证「全收」，不保证瓦片间序，
    // 故上图只锁确定性部分 + 单瓦片收齐）。
    slot.tiles.insert((0, 0), wrap(t1.clone()));
    let mut out: Vec<std::sync::Arc<gpui::RenderImage>> = Vec::new();
    crate::pdf::view::drain_slot_images(&mut slot, &mut out);
    // canonical 顺次（确定性部分）：cover → prev_cover → zoom_base[z1, z2] → thumb → mid
    // → prefetch_cover → tiles[t1]。
    let expected = vec![&c, &pc, &z1, &z2, &th, &m, &pf, &t1];
    assert_eq!(out.len(), expected.len(), "应收集全部 8 个纹理");
    for (i, (got, want)) in out.iter().zip(expected.iter()).enumerate() {
        assert!(std::sync::Arc::ptr_eq(got, want), "第 {i} 个纹理应为注入顺序的原 Arc（canonical 序）");
    }
    assert!(
        slot.cover.is_none()
            && slot.prev_cover.is_none()
            && slot.thumb.is_none()
            && slot.mid.is_none()
            && slot.prefetch_cover.is_none(),
        "封面族字段应全部 take 清空"
    );
    assert!(slot.zoom_base.is_empty(), "zoom_base 应 drain 清空");
    assert!(slot.tiles.is_empty(), "tiles 应 drain 清空");
    assert_eq!(slot.zoom_base_scale, 0.0, "zoom_base_scale 应随 zoom_base 一并复位");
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

/// **判别 1（禁区证伪：交叉线不是“目标端不重叠→分数 scale 露缝”的几何洞）**：
/// 高倍（> cap）档位下，源端出血重叠恒在（内部接缝 4 bitmap px），且经**统一设备网格**
/// 推导后，相邻瓦片 dest 仍**恒重叠、无几何洞**（同一套整数网格 + 统一步长，重叠恒 ≥1
/// 设备 px）。判据：若把 TILE_BLEED 改 0（破坏源端重叠）→ 判据 1 红。
#[test]
fn crossing_seam_bleed_overlap_plus_snap_stays_covered() {
    let dim = (595.27f32, 841.89f32);
    assert_eq!(
        config::pdf::TILE_BLEED, 2,
        "出血常量应保持 2（源端 4px 重叠的前提）"
    );
    // sf 遍历整数 DPI（1.0 / 1.25 / 2.0）；card_w 取 400% / 450% 显示宽（高倍档）。
    for sf in [1.0f32, 1.25, 2.0] {
        for card_w in [840.0 * 4.0, 840.0 * 4.5] {
            let s = 4.0f32; // 马赛克源密度（上一档 tile_scale，> cap 才触发收割）
            let bmp = page_bitmap_size(dim, s);
            let card_h = display_height(dim, card_w);
            let (rows, cols) =
                crate::pdf::layout::tile_grid(bmp, config::pdf::TILE_SIZE);
            // 列向：源端重叠（页宽不裁剪内部边界时恒 4px，末列邻界 ≥3px）+ 统一网格全部接缝无洞。
            for c in 0..cols.saturating_sub(1) {
                let a = crate::pdf::layout::tile_rect(
                    c,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp,
                )
                .expect("列在页内");
                let b = crate::pdf::layout::tile_rect(
                    c + 1,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp,
                )
                .expect("列在页内");
                let src_overlap = (a.0 + a.2) as i64 - b.0 as i64;
                if (c + 1) * config::pdf::TILE_SIZE + 2 <= bmp.0 {
                    assert_eq!(
                        src_overlap,
                        4,
                        "sf={sf} card_w={card_w} 内部相邻列（col{c} 与后继列）源端应重叠 2×TILE_BLEED=4px"
                    );
                }
                assert!(
                    src_overlap >= 1,
                    "sf={sf} 列源端不得负重叠（末列边界至少 ≥1px）：col{c} 与后继列 {src_overlap}"
                );
                let da = crossing_seam_tile_dest_grid(c, 0, bmp, card_w, card_h, sf).expect("da");
                let db =
                    crossing_seam_tile_dest_grid(c + 1, 0, bmp, card_w, card_h, sf).expect("db");
                assert!(
                    da.2 >= db.0 - 1e-3,
                    "sf={sf} 统一网格相邻列不得出现几何洞（right_a={:.3} < left_b={:.3}）——交叉线不是缺口洞",
                    da.2, db.0
                );
            }
            // 行向：同口径无洞。
            for r in 0..rows.saturating_sub(1) {
                let da = crossing_seam_tile_dest_grid(0, r, bmp, card_w, card_h, sf).expect("da");
                let db =
                    crossing_seam_tile_dest_grid(0, r + 1, bmp, card_w, card_h, sf).expect("db");
                assert!(
                    da.3 >= db.1 - 1e-3,
                    "sf={sf} 统一网格相邻行不得出现几何洞（bottom_a={:.3} < top_b={:.3}）",
                    da.3, db.1
                );
            }
        }
    }
}

/// **判别 a + 内容相位有界（2026-12-07 评审加固，根因：覆盖 ≠ 无缝）**：高倍马赛克（旧密度
/// 上采样，分数 `sx_old/sy_old`）下，**旧码**每张瓦片 quad **独立** snap → 相邻内部瓦片各自
/// “有效设备缩放比（snap 后宽 ÷ 源宽）”逐片不同 → 接缝两侧内容以不同相位重采样 → 交叉线
/// （锁场景须非平凡：旧逐片方向有效缩放差扫描 max > 1e-5）。
/// **修复（生产 `tile_device_rect`，统一网格 + 相位有界宽度）**，对**整个分数档扫描**
/// （sf∈{1,1.25,2,3} × zoom∈{400,450,500,600,700}%，覆盖用户 >400% 报告带）断言：
/// - ① 相邻内部瓦片有效设备缩放比**恒相等**（判别 a，差 ≤1e-5）；
/// - ② 内容相位 `|T·scale_eff − step| ≤ 0.5` 设备 px（`scale_eff = devw/(T+2·bleed)`，
///   `step = round(T·sx·sf)`；评审实测 sf=3.0@450%、sf=1.0@500% 旧形式 ≈0.94–1.0 设备 px =
///   一物理 px 可成细线 → 新形式必须真亚像素 ≤0.5）；
/// - ③ 目标端重叠 `= devw − step ≥ 1` 设备 px（无洞）。
/// **判别式**：临时把 `tile_device_rect` 内部整格宽度还原成 `round((x0+w)·gx)−round(x0·gx)`
/// （旧逐片）→ ②在最坏对齐（sf=3.0@450%）红；改回 → 绿。本测试经生产
/// `crossing_seam_tile_dest_grid`（直调 `tile_device_rect`）**单源**锁生产网格数学（K153）。
/// 内部整格判定：源宽 = `TILE_SIZE + 2·TILE_BLEED`（边缘夹页残片不参与相位判别）。
#[test]
fn crossing_seam_high_zoom_snap_creates_phase_discontinuity() {
    let dim = (595.27f32, 841.89f32);
    let s_old = 4.0f32; // 马赛克 = 上一档密度（> cap 才触发收割采样）
    let bmp_old = page_bitmap_size(dim, s_old);
    let x = TILE_SIZE + 2 * config::pdf::TILE_BLEED; // 内部整格源宽（T+2·bleed）
    let t = TILE_SIZE as f32; // T（源像素/格）
    let mut max_old_variance = 0.0f32; // 旧逐片 snap：全扫描内部整格有效缩放差上界
    let mut max_grid_variance = 0.0f32; // 新统一网格：内部整格有效缩放差上界（判别 a）
    let mut max_phase = 0.0f32; // 新网格内容相位 |T·scale_eff − step| 上界（判别 ②）
    let mut min_overlap = f32::MAX; // 新网格目标端重叠 devw − step 下界（判别 ③ 无洞）
    let mut max_phase_old = 0.0f32; // 旧逐片形式内容相位上界（判别：旧形式必须 >0.5，撤新式=红）
    // 分数显示倍率扫描：sf 整数 DPI + >400% 各档（含评审最坏 3.0@450%、1.0@500%）。
    for sf in [1.0f32, 1.25, 2.0, 3.0] {
        for zoom in [400u32, 450, 500, 600, 700] {
            let card_w = 840.0 * (zoom as f32 / 100.0);
            let card_h = display_height(dim, card_w);
            let sx_old = card_w / bmp_old.0.max(1) as f32;
            let sy_old = card_h / bmp_old.1.max(1) as f32;
            assert!(
                sx_old > 1.0 && sy_old > 1.0,
                "马赛克应为放大显示（旧密度上采样）：sf={sf} zoom={zoom}% sx_old={sx_old:.4}"
            );
            // 生产网格的统一步长（与 `tile_device_rect` 内部同数学）。
            let step = crossing_seam_round_half_toward_zero(t * sx_old * sf);
            let (_, cols) = crate::pdf::layout::tile_grid(bmp_old, config::pdf::TILE_SIZE);
            let mut old_scales: Vec<f32> = Vec::new();
            let mut grid_scales: Vec<f32> = Vec::new();
            let mut grid_phases: Vec<f32> = Vec::new();
            let mut grid_overlaps: Vec<f32> = Vec::new();
            let mut old_phases: Vec<f32> = Vec::new();
            for c in 0..cols {
                let ra = crate::pdf::layout::tile_rect(
                    c,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp_old,
                )
                .expect("列在页内");
                if ra.2 != x {
                    continue; // 只收内部整格（边缘夹页残片不参与相位判别）
                }
                let ga = crossing_seam_tile_dest_grid(c, 0, bmp_old, card_w, card_h, sf)
                    .expect("ga");
                let devw = (ga.2 - ga.0) * sf; // 设备 px
                grid_scales.push(devw / x as f32);
                grid_phases.push(((t * devw / x as f32) - step).abs());
                grid_overlaps.push(devw - step);
                let da = crossing_seam_tile_dest_snapped(c, 0, bmp_old, sx_old, sy_old, sf)
                    .expect("da");
                let devw_old = (da.2 - da.0) * sf; // 旧逐片形式设备 px
                old_scales.push(devw_old / x as f32);
                old_phases.push(((t * devw_old / x as f32) - step).abs());
            }
            if grid_scales.len() >= 2 {
                for w in grid_scales.windows(2) {
                    max_grid_variance = max_grid_variance.max((w[0] - w[1]).abs());
                }
            }
            if old_scales.len() >= 2 {
                for w in old_scales.windows(2) {
                    max_old_variance = max_old_variance.max((w[0] - w[1]).abs());
                }
            }
            for &p in &grid_phases {
                max_phase = max_phase.max(p);
            }
            for &g in &grid_overlaps {
                min_overlap = min_overlap.min(g);
            }
            for &p in &old_phases {
                max_phase_old = max_phase_old.max(p);
            }
        }
    }
    eprintln!(
        "[crossing_seam] sf×zoom(>400%) 分数档扫描：bmp_old={bmp_old:?} \
         旧逐片 snap 有效缩放差上界={max_old_variance:.6}  新网格有效缩放差上界={max_grid_variance:.8}\n\
         [crossing_seam]   内容相位最大={max_phase:.5} 设备px（界 ≤{:.4}）  目标端重叠最小={min_overlap:.3} 设备px \
         旧逐片形式相位最大={max_phase_old:.5}（判别：须 >0.5）",
        (0.5 * t / (t + 2.0 * config::pdf::TILE_BLEED as f32))
    );
    assert!(
        max_old_variance > 1e-5,
        "旧码逐片独立 snap 在分数档扫描中必须存在有效缩放差（判别场景须非平凡，非舍入巧合）：\
         {max_old_variance:.6}"
    );
    assert!(
        max_grid_variance <= 1e-5,
        "判别 a：全部分数档下统一瓦片设备网格的「内部整格」有效设备缩放比必须恒相等\
         （撤网格/改回逐片独立 snap = 红）：{max_grid_variance:.8}"
    );
    assert!(
        max_phase <= 0.5 + 1e-3,
        "判别 ②：接缝内容相位 |T·scale_eff − step| 必须 ≤0.5 设备 px（亚像素、不成细线；\
         宽度还原成逐片 round((x0+w)·gx)−round(x0·gx) = 红）：{max_phase:.5}"
    );
    assert!(
        min_overlap >= 1.0 - 1e-3,
        "判别 ③：目标端重叠 = devw − step 必须 ≥1 设备 px（无洞）：{min_overlap:.3}"
    );
    assert!(
        max_phase_old > 0.5,
        "旧逐片形式在最坏对齐（sf=3.0@450% / sf=1.0@500%）必须相位 >0.5（锁判别非平凡、\
         新宽度式子确在起作用）：{max_phase_old:.5}"
    );
}

/// **zoomout_resid_ 判别（2026-12-07 Option-1 重写）**：用户「从 >400% 缩小每滚一格整页变白」。
/// 旧 D4 覆盖门 + 带机制下「S5 回收 cover → 无桥 → 单张链空 → 整页纸色」是闪帧根因。**Option-1
/// （稳定整页图过渡）**下 armed 期 S5 回收 `zoom_armed` 早退（evict.rs）+ `relocate_stale_zoomed_covers`
/// 把旧 cover 迁入 prev_cover 桥 → **缩小弧每档 base 链恒为不透明整页图**（prev_cover 桥 / stale
/// cover），绝不落 `base=None` 纸色。锁缩小弧每档的纯函数保证：
/// - **判别 A（无纸帧）**：弧上每档 `page_base_chain(...).base.is_some()`（不透明整页底）；
/// - **判别 B（桥随档走）**：每档 prev_cover 在槽（relocate 逐档迁）→ base=该档桥（比 stale 锐）。
/// 判别式：恢复「armed S5 不早退 + 不迁桥（链空）」→ 弧上某档 base=None → 红。
#[test]
fn zoomout_resid_band_broadening_exposes_paper_and_arc_stays_paper() {
    let dim = (200.0f32, 780.0f32);
    let sf = 3.0f32;
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let ladder: [f32; 8] = [1400.0, 1300.0, 1200.0, 1100.0, 1030.0, 960.0, 900.0, 850.0];
    let high_scale = crate::pdf::layout::render_scale(ladder[0], sf, dim.0);
    assert!(
        high_scale > config::pdf::COVER_DENSITY_EPS_ZOOM,
        "前置：高倍旧档须 > eps（>400% 区）：s={high_scale:.3}"
    );
    for (i, &cw) in ladder.iter().enumerate() {
        let sl = crate::pdf::layout::render_scale(cw, sf, dim.0);
        let serves = super::render::cover_serves_current_density(high_scale, sl);
        // 每档槽：cover = 高倍档在位（armed S5 早退 → 不回收、不迁）+ prev_cover = 前档迁移桥。
        let mut slot = Slot::default();
        let stale = mk(0x21);
        slot.cover = Some(stale.clone());
        slot.cover_scale = high_scale;
        if i > 0 {
            let bridge = mk(0x30);
            slot.prev_cover = Some(bridge.clone());
        }
        let sel = super::render::page_base_chain(&slot, sl, cw, dim, sf);
        assert!(
            sel.base.is_some(),
            "判别 A：弧上第 {i} 档 base 链必须为不透明整页图（无纸帧；还原 S5 不早退/链空 = 红）cw={cw:.0} s={sl:.3}"
        );
        if i == 0 {
            // 首档 cover 与当前密度相同 → cover_now 合法为 true（同密度不透明整页底仍满足 O1）。
            assert!(serves && sel.cover_now, "首档 cover 服务当前档 → cover_now=true");
        } else {
            assert!(!serves, "前置：高倍旧档 cover 不得服务下档（否则 cover_now 误判）：cw={cw:.0} s={sl:.3}");
            assert!(!sel.cover_now, "下档旧档 cover 不服务 → cover_now=false");
        }
    }
    // 对拍（证「无底帧」判别非平凡 + 桥的必要性）：无 stale cover、无 prev_cover（链全空）的
    // 同档槽 → base 必 None（= 旧闪帧根因组合，armed 期由 S5 早退 + relocate 桥保证不出现）。
    let mut empty_slot = Slot::default();
    empty_slot.cover = None;
    empty_slot.cover_scale = 0.0;
    let last_cw = ladder[ladder.len() - 1];
    let low = crate::pdf::layout::render_scale(last_cw, sf, dim.0);
    let sel_none = super::render::page_base_chain(&empty_slot, low, last_cw, dim, sf);
    assert!(
        sel_none.base.is_none(),
        "对拍：链全空 → base=None（纸色根帧；armed S5 早退 + 迁桥保证恒不出现）"
    );
}

/// **zoomstable_*（2026-12-07 Option-1 判别新增，缩放显示路径退役带机制）**：
/// (a) **带替换计数零**：缩放 armed 弧推进（逐档注入更高密度「worker 完成」的瓦片）下
/// `zoom_base` 恒空、`zoom_base_scale` 恒 0——显示路径不再 harvest 画带（`harvest_zoom_base`
/// 已删）。判别式：恢复「armed 画带」（把生产 harness 引回 harvest）→ 本断言红。
#[gpui::test]
async fn zoomstable_band_swaps_zero_during_armed_sweep(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    let (dim, scale0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(0);
        let dim = v.dims[0];
        let scale0 = render_scale(card_w, v.scale_factor, dim.0);
        (dim, scale0)
    });
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    // 递增密度弧（模拟 worker 逐档完成 → 旧 harvest 架构下每档必重灌带 → 替换计数 > 0）。
    for k in 1..=4u32 {
        let d = scale0 * (1.0 + 0.2 * k as f32);
        cx.update(|_w, cx| {
            let ent = holder.borrow().as_ref().unwrap().clone();
            ent.update(cx, |v, _| {
                let s0 = &mut v.slots[0];
                s0.tile_scale = d;
                s0.tiles.clear();
                let bmp = page_bitmap_size(dim, d);
                let (rows, cols) = crate::pdf::layout::tile_grid(bmp, TILE_SIZE);
                let mid_r = (rows / 2).min(rows.saturating_sub(1));
                for c in 0..cols.min(4) {
                    s0.tiles.insert(
                        (mid_r as u32, c as u32),
                        crate::pdf::layout::TileSlot {
                            image: mk(0x11 + k as u8),
                            x0: c as u32 * TILE_SIZE,
                            y0: mid_r as u32 * TILE_SIZE,
                            w: TILE_SIZE.min(bmp.0.saturating_sub(c as u32 * TILE_SIZE)),
                            h: TILE_SIZE.min(bmp.1.saturating_sub(mid_r as u32 * TILE_SIZE)),
                        },
                    );
                }
                v.zoom_armed = true;
                v.zoom_idle_frames = 0;
            });
        });
        for _ in 0..2 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let (band_empty, band_scale) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.slots[0].zoom_base.is_empty(), v.slots[0].zoom_base_scale)
        });
        assert!(
            band_empty && band_scale.abs() <= 1e-4,
            "带替换计数应恒 0（armed 档 {k} 注入 d={d:.3} 后 zoom_base 恒空/零档；恢复画带 = 红）"
        );
    }
    // settle 收口后带仍恒空（无残留）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.zoom_armed = false;
            v.settle_tile_burst = true;
        });
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (band_empty, band_scale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.slots[0].zoom_base.is_empty(), v.slots[0].zoom_base_scale)
    });
    assert!(band_empty && band_scale.abs() <= 1e-4, "settle 后 zoom_base 仍恒空（无残留带）");
}

/// **zoomstable_(b)**：armed 弧每帧每可见页 base 链为**不透明整页图**（cover@cur/prev_cover 桥
/// 恒在——armed 期 S5 回收早退 + relocate 迁桥）+ overlay（switch 单源）同链 + 渲染层
/// `loading_placeholder_hits` 零增长（无「整页纸色」帧）。判别式：还原「无底帧」路径
/// （armed 期不保 cover/prev_cover → 链空）→ 本断言红。
#[gpui::test]
async fn zoomstable_visible_base_whole_page_every_armed_frame(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0), (210.0, 800.0)]);
    let per_page: Vec<(usize, f32)> = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (0..v.dims.len())
            .map(|p| {
                let cw = v.page_card_display_w(p);
                let dim = v.dims[p];
                let scale = render_scale(cw, v.scale_factor, dim.0);
                (p, scale)
            })
            .collect()
    });
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            for &(p, scale) in &per_page {
                let s = &mut v.slots[p];
                let img = mk(0x30);
                s.cover = Some(img.clone());
                s.cover_scale = scale;
                s.prev_cover = Some(img.clone());
            }
        });
    });
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    let mut all_ok = true;
    for _ in 0..8 {
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.zoom_armed = true;
                v.zoom_idle_frames = 0;
            });
        });
        for _ in 0..2 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let (ok, overlay_ok) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let (s0, e0) = keep_window(&v.dims, &v.page_tops, pw, sy, vh);
            let sf = v.scale_factor;
            let mut ok = true;
            let mut overlay_ok = true;
            for p in s0..=e0 {
                if p >= v.dims.len() {
                    break;
                }
                let cw = v.page_card_display_w(p);
                let dim = v.dims[p];
                let scale = render_scale(cw, sf, dim.0);
                ok &= super::render::page_base_chain(&v.slots[p], scale, cw, dim, sf)
                    .base
                    .is_some();
                overlay_ok &= v.switch_body_base_for_test(p).is_some();
            }
            (ok, overlay_ok)
        });
        all_ok &= ok && overlay_ok;
    }
    let hits1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    assert!(
        all_ok,
        "armed 弧每帧每可见页 base 链/overlay 恒为不透明整页图（还原无底帧路径 = 红）"
    );
    assert_eq!(
        hits1, hits0,
        "armed 弧渲染层不得落加载纸色占位（loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
}

/// **zoomstable_(c)**：settle 原子换无白隙帧——旧档不透明底（prev_cover，非当前密度）+ 当前
/// 密度瓦片**整组**在槽（`group_complete`）→ render 走「组齐原子换」（`render_tiles` 翻真、
/// 底图在下方），`loading_placeholder_hits` 贯穿 settle **零增长**（无「底图消失→瓦片未齐」
/// 白隙帧）。判别式：撤掉底图（链空 → 占位命中增长）或撤掉整组（部分瓦片 → 不挂瓦片树）→ 红。
#[gpui::test]
async fn zoomstable_settle_swap_no_white_frame(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    let (scale, bmp) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(0);
        let dim = v.dims[0];
        let scale = render_scale(card_w, v.scale_factor, dim.0);
        let bmp = page_bitmap_size(dim, scale);
        (scale, bmp)
    });
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let (rows, cols) = crate::pdf::layout::tile_grid(bmp, TILE_SIZE);
    assert!(rows > 0 && cols > 0, "前置：网格非空（rows={rows} cols={cols}）");
    // 注入：当前密度 cover 缺席（走「组齐原子换」而非 cover-now 豁免）+ 旧档 prev_cover 底 +
    // 当前密度瓦片**整组**（全 row×col，overs「可见+margin」→ `group_complete` 必真）。
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let s0 = &mut v.slots[0];
            s0.cover = None;
            s0.cover_scale = 0.0;
            s0.prev_cover = Some(mk(0x30));
            s0.prefetch_cover = None;
            s0.mid = None;
            s0.thumb = None;
            s0.tile_scale = scale;
            s0.tiles.clear();
            for r in 0..rows {
                for c in 0..cols {
                    s0.tiles.insert(
                        (r as u32, c as u32),
                        crate::pdf::layout::TileSlot {
                            image: mk(0x11),
                            x0: c as u32 * TILE_SIZE,
                            y0: r as u32 * TILE_SIZE,
                            w: TILE_SIZE.min(bmp.0.saturating_sub(c as u32 * TILE_SIZE)),
                            h: TILE_SIZE.min(bmp.1.saturating_sub(r as u32 * TILE_SIZE)),
                        },
                    );
                }
            }
        });
    });
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    let mut tiles_drawn = 0usize;
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let td = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .obs
                .last_frame_tiles_drawn
                .get()
        });
        tiles_drawn = tiles_drawn.max(td);
    }
    let hits1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    assert!(
        tiles_drawn > 0,
        "settle 组齐应原子换（render_tiles 翻真、瓦片实际挂树）：tiles_drawn={tiles_drawn}"
    );
    assert_eq!(
        hits1, hits0,
        "settle 原子换贯穿无白隙帧（旧底在下方，loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
}

/// **zoomgt4_*（2026-12-07 判别新增：>5.2 S5 退休带恒有整页 4.0 封面垫底）**。
/// 根因：S5 `retire_high_scale_covers` 把 cap 截断的 4.0 cover **drop 成 None** + 低清
/// pref/mid/thumb 已被回收 → 该页 base 链恒空 → 进 armed（schedule_tiles drain 旧瓦片后
/// tiles 空）落纸色占位（「>400% 放大/缩小都闪」，每档重演）。修法（evict.rs S5 阶段二）：
/// 退休不再 drop，转存有界 `prev_cover` 桥——`page_base_chain` 把 prev_cover 作 `cover_stale`
/// 第一候选自动取作 base（4.0 整页图不透明），armed/滚动新行恒有底；settle→S5 又转桥，闭环。
///
/// 公共预滚：把 `page` 置「>5.2 退休带」稳态（cap cover + 当前密度瓦片整组）并直调生产
/// S5 退休 → cover 转存 prev_cover 桥。返回 `(cur, cscale, cover_img)`。
fn zoomgt4_preroll_s5(
    holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
    cx: &mut VisualTestContext,
    page: usize,
) -> (f32, f32, std::sync::Arc<gpui::RenderImage>) {
    let mk = |ch: u8| -> std::sync::Arc<gpui::RenderImage> {
        render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("构造 1×1 测试位图")
    };
    let (card_w, sf, cur, cscale, rows, cols) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(page);
        let dim = v.dims[page];
        let sf = v.scale_factor;
        let cur = render_scale(card_w, sf, dim.0);
        let cscale = crate::pdf::layout::cover_scale(dim, card_w, sf);
        let bmp = page_bitmap_size(dim, cur);
        let (rows, cols) = crate::pdf::layout::tile_grid(bmp, TILE_SIZE);
        (card_w, sf, cur, cscale, rows, cols)
    });
    assert!(
        cur > 5.2,
        "前置：页须落>5.2 S5 退休带（page={page} cur={cur:.2} card_w={card_w:.1} sf={sf}）"
    );
    assert!(
        cscale < cur - 1e-4 && cur > cscale * config::pdf::COVER_RETIRE_MIN_RATIO,
        "前置：cover 须被 cap 截断（cscale={cscale:.2} < cur={cur:.2}）"
    );
    let cover_img = mk(0x20);
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let s = &mut v.slots[page];
            s.cover = Some(cover_img.clone());
            s.cover_scale = cscale;
            s.prev_cover = None;
            s.tile_scale = cur;
            s.tiles.clear();
            for r in 0..rows {
                for c in 0..cols {
                    s.tiles.insert(
                        (r as u32, c as u32),
                        TileSlot {
                            image: mk(0x11),
                            x0: c as u32 * TILE_SIZE,
                            y0: r as u32 * TILE_SIZE,
                            w: TILE_SIZE,
                            h: TILE_SIZE,
                        },
                    );
                }
            }
            v.zoom_armed = false;
        });
    });
    cx.update(|window, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let vh = f32::from(v.scroll.bounds().size.height);
            v.retire_high_scale_covers(page, page, sy, vh, v.page_width(), v.scale_factor, window);
        });
    });
    (cur, cscale, cover_img)
}

/// 判别（核）：>5.2 S5 退休不再 drop cover，转存有界 `prev_cover` 桥。
/// **红验**：撤本 2 行（改回 `drops.push(old)`）→ prev=None → `page_base_chain.base=None`
/// → 红（armed 落纸色）。
#[gpui::test]
async fn zoomgt4_s5_retires_cover_to_prev_cover_bridge(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (cur, _cscale, cover_img) = zoomgt4_preroll_s5(&holder, cx, 0);
    let (cover_none, prev_some, same_arc) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let s = &v.slots[0];
        (
            s.cover.is_none(),
            s.prev_cover.as_ref().is_some(),
            s.prev_cover
                .as_ref()
                .is_some_and(|p| std::sync::Arc::ptr_eq(p, &cover_img)),
        )
    });
    eprintln!(
        "[zoomgt4-s5] cur={cur:.2} cover_none={cover_none} prev_some={prev_some} same_arc={same_arc}"
    );
    assert!(cover_none, "S5 应把 cover 离槽（cover=None、cover_scale=0 标记保留）");
    assert!(prev_some, "S5 应把旧 cover 转存 prev_cover 桥（撤本 2 行改回 drop → prev=None → base=None → 红）");
    assert!(same_arc, "prev_cover 应为同一 cover Arc（无缝接管，无重聚合）");
}

/// 判别：真实 Ctrl+滚轮 进入 armed 后，armed 弧每帧 `page_base_chain(...).base.is_some()`
/// （S5 转存的 4.0 prev_cover 桥供底）+ `loading_placeholder_hits` 零增长（无整页纸色帧）。
/// 判别式：还原 S5 drop（桥缺失 → armed 首帧 chain.base=None）→ 红。
#[gpui::test]
async fn zoomgt4_armed_arc_base_nonempty_hits_zero(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (_cur, _cscale, _cover_img) = zoomgt4_preroll_s5(&holder, cx, 0);
    let (card_w, dim, scale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(0);
        let dim = v.dims[0];
        let scale = render_scale(card_w, v.scale_factor, dim.0);
        (card_w, dim, scale)
    });
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    let wheel = || gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers {
            control: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut all_ok = true;
    let mut armed_seen = false;
    for _ in 0..6 {
        cx.simulate_event(wheel());
        for _ in 0..2 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let (armed, ok) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let ok =
                super::render::page_base_chain(&v.slots[0], scale, card_w, dim, v.scale_factor)
                    .base
                    .is_some();
            (v.zoom_armed, ok)
        });
        armed_seen |= armed;
        all_ok &= ok;
    }
    let hits1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    assert!(armed_seen, "前置：应有 armed 帧被真实 Ctrl+滚轮驱动");
    assert!(all_ok, "armed 弧每帧 base 链应非空（S5 转存 prev_cover 桥供底；还原 drop = 红）");
    assert_eq!(
        hits1, hits0,
        "armed 弧渲染层不得落加载纸色占位（loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
}

/// 判别（缩小弧对称）：13.8→12 高倍 armed 缩小弧（真实 Ctrl+滚轮向下）每帧 base 非空 +
/// hits 零增长——缩小方向 S5 转桥同保底。
#[gpui::test]
async fn zoomgt4_zoomout_from_high_settle_no_paper(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (_cur, _cscale, _cover_img) = zoomgt4_preroll_s5(&holder, cx, 0);
    let (dim, scale0, z0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let card_w = v.page_card_display_w(0);
        let dim = v.dims[0];
        let scale0 = render_scale(card_w, v.scale_factor, dim.0);
        (dim, scale0, v.zoom)
    });
    assert!(scale0 > 5.2, "前置：初始档须>5.2（scale0={scale0:.2}）");
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    let wheel_out = || gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-240.))),
        modifiers: gpui::Modifiers {
            control: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut all_ok = true;
    let mut zoom_moved = false;
    for _ in 0..12 {
        cx.simulate_event(wheel_out());
        for _ in 0..2 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let (z, ok) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            // 用**当前**卡片显示宽（缩放已变）计算密度与 base 链，勿用缩放前存档值；
            // render_scale 在本页宽下被 1.5·sf=6.0 clamp 饱和，缩放下移以 `v.zoom` 观测。
            let cw_now = v.page_card_display_w(0);
            let scale_now = render_scale(cw_now, v.scale_factor, dim.0);
            let ok = super::render::page_base_chain(&v.slots[0], scale_now, cw_now, dim, v.scale_factor)
                .base
                .is_some();
            (v.zoom, ok)
        });
        zoom_moved |= z < z0 - 0.01;
        all_ok &= ok;
        if zoom_moved {
            break;
        }
    }
    let hits1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    assert!(zoom_moved, "前置：应发生实际缩小（v.zoom 下移，z0={z0:.3}）");
    assert!(all_ok, "缩小 armed 弧每帧 base 链应非空（S5 转桥供底；还原 drop = 红）");
    assert_eq!(
        hits1, hits0,
        "缩小弧渲染层不得落加载纸色占位（loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
}

/// 判别：>5.2 rest 程序化滚动后**新行入视口**页 base = prev_cover（4.0 整页图）、
/// `loading_placeholder_hits` 零增长（滚动新行不再闪白）。判别式：还原 S5 drop → 新页无桥
/// → base=None → 红。
#[gpui::test]
async fn zoomgt4_high_zoom_scroll_new_rows_base_ok(cx: &mut TestAppContext) {
    // 短页让视口内同时可见第 0/1 页、滚动揭示第 2/3 页（均 >5.2 rest）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 160.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    for p in 0..4 {
        let _ = zoomgt4_preroll_s5(&holder, cx, p);
    }
    let hits0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .loading_placeholder_hits
            .get()
    });
    // 程序化滚动：落到第 2 页区域（新行入视口）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            let target = v.page_tops[2] + 10.0;
            v.scroll.set_offset(gpui::point(px(0.), px(-target)));
        });
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (all_base, hits1) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let pw = v.page_width();
        let sy = f32::from(-v.scroll.offset().y);
        let vh = f32::from(v.scroll.bounds().size.height);
        let (s0, e0) = keep_window(&v.dims, &v.page_tops, pw, sy, vh);
        let sf = v.scale_factor;
        let mut ok = true;
        for p in s0..=e0 {
            if p >= v.dims.len() {
                break;
            }
            let cw = v.page_card_display_w(p);
            let dim = v.dims[p];
            let scale = render_scale(cw, sf, dim.0);
            ok &= super::render::page_base_chain(&v.slots[p], scale, cw, dim, sf)
                .base
                .is_some();
        }
        (
            ok,
            v.obs.loading_placeholder_hits.get(),
        )
    });
    assert!(all_base, ">5.2 rest 滚动新行入视口页 base 链应非空（S5 转桥供底；还原 drop = 红）");
    assert_eq!(
        hits1, hits0,
        "滚动新行渲染层不得落加载纸色占位（loading_placeholder_hits {hits0}→{hits1} 零增长）"
    );
}

/// 判别：>5.2 rest 持 prev_cover 桥的页数有界（≤ covers 窗 ≤2）+ `est_total`（含 prev_cover
/// 字节）< 160MB——S5 转桥不禁增驻留（有界 1 张/页、且仅可见窗驻留）。
#[gpui::test]
async fn zoomgt4_held_cover_memory_bounded(cx: &mut TestAppContext) {
    // 短页双可见（200 宽 @sf=4 → render_scale=clamp(1.5·1·4)=6.0>5.2；160 高 → display_h≈672，
    // 视口 700 内页 0/1 双可见）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 160.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let _ = zoomgt4_preroll_s5(&holder, cx, 0);
    let _ = zoomgt4_preroll_s5(&holder, cx, 1);
    // 静态 rest（非 armed、无新调度）→ evict 不扩张 prev。
    let (prev_count, est_total_mb) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let mut prev_count = 0usize;
        let mut prev_bytes = 0u64;
        for (p, s) in v.slots.iter().enumerate() {
            if s.prev_cover.is_some() {
                prev_count += 1;
                // 独立于测试图实际尺寸：按 4.0 cap 位图估算真实 GPU 驻留。
                let bmp = page_bitmap_size(v.dims[p], config::pdf::COVER_SCALE_CAP);
                prev_bytes += (bmp.0 as u64) * (bmp.1 as u64) * 4;
            }
        }
        let est_total = v.tile_bytes + prev_bytes;
        (prev_count, est_total as f64 / (1024.0 * 1024.0))
    });
    eprintln!(
        "[zoomgt4-mem] prev_count={prev_count} est_total(含 prev)={est_total_mb:.1}MB"
    );
    assert!(prev_count <= 2, ">5.2 rest prev_cover 张数应有界（≤ covers 窗 ≤2）：{prev_count}");
    assert!(
        est_total_mb < 160.0,
        ">5.2 rest est_total(含 prev_cover 字节) 应 <160MB：{est_total_mb:.1}MB"
    );
}

/// **perfmeter（P2 探针口径判别）**：>5.2 rest 合成 slot 含 prev_cover/prefetch_cover **真实大图**
/// 时，`estimate_memory_waterline`/`log_memory_waterline` 的 `prev_bytes`/`prefetch_bytes`/`total`
/// **确实按 `Arc<RenderImage>` 实际位图像素字节计入**（非 dim×scale 重推——prev 可持非 cap
/// 密度 stale cover、pref 可持 0.5 preview，实际尺寸才是 GPU 驻留真值）。判别式：撤掉
/// prev/prefetch 计入（或误用理论密度重推错尺寸）→ `prev_bytes`/`prefetch_bytes` 归零或对不上
/// 注入位图实际字节 → est_total 变小 → 红。与生产日志同源（K199 口径单源，禁测试侧再自实现）。
#[gpui::test]
async fn perfmeter_waterline_counts_prev_prefetch_bytes(cx: &mut TestAppContext) {
    // 短页双可见（与 zoomgt4_mem 同几何前提：sf=4 → cur>5.2 S5 退休带前提）。测试无真 PDF
    // 依赖（合成 viewer，open_paged_host_pages 只喂 dims），无夹具门。
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 160.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 注入真实像素位图：prev 持 512×640（cap 4.0 整页量级）、pref 持 256×300（0.5 preview 量级），
    // 尺寸与理论密度不符，逼口径走「实际尺寸」而非「dim×scale 重推」。
    let (pw, ph) = (512u32, 640u32);
    let (fsw, fsh) = (256u32, 300u32);
    let prev_b = (pw as u64) * (ph as u64) * 4;
    let pref_b = (fsw as u64) * (fsh as u64) * 4;
    let prev_img =
        render_image_from_bgra(vec![0x30u8; (pw * ph * 4) as usize], pw, ph).expect("prev 测试位图");
    let pref_img = render_image_from_bgra(vec![0x40u8; (fsw * fsh * 4) as usize], fsw, fsh)
        .expect("prefetch 测试位图");
    cx.update(|_w, cx| {
        let ent = holder.borrow().as_ref().unwrap().clone();
        ent.update(cx, |v, _| {
            v.slots[0].prev_cover = Some(prev_img);
            v.slots[0].prefetch_cover = Some(pref_img);
            v.slots[0].prefetch_cover_scale = 0.5;
        });
    });
    let wl = cx.update(|w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.estimate_memory_waterline(w.scale_factor())
    });
    eprintln!(
        "[perfmeter] prev_count={} prev_bytes={}B({:.2}MB) pref_count={} pref_bytes={}B({:.2}MB) total={}B({:.2}MB)",
        wl.prev_count,
        wl.prev_bytes,
        wl.prev_bytes as f64 / 1048576.0,
        wl.prefetch_count,
        wl.prefetch_bytes,
        wl.prefetch_bytes as f64 / 1048576.0,
        wl.total,
        wl.total as f64 / 1048576.0,
    );
    assert_eq!(wl.prev_count, 1, "注入的 prev_cover 应被水位计数");
    assert_eq!(wl.prefetch_count, 1, "注入的 prefetch_cover 应被水位计数");
    assert_eq!(
        wl.prev_bytes, prev_b,
        "prev 必须按实际位图 512×640×4 字节计入（非 dim×scale 重推，撤 prev 计入 → 变小 → 红）"
    );
    assert_eq!(
        wl.prefetch_bytes, pref_b,
        "prefetch 必须按实际位图 256×300×4 字节计入（同理）"
    );
    // est_total 必须 = 各构成求和：撤掉 prev/prefetch 计入（total 不含它们）→ 求和不等 → 红。
    let parts = wl.tile_bytes
        + wl.cover_bytes
        + wl.prev_bytes
        + wl.prefetch_bytes
        + wl.mid_bytes
        + wl.thumb_bytes;
    assert_eq!(wl.total, parts, "est_total 应为各构成之和（prev+prefetch 已并入 total）");
    assert!(
        wl.total >= prev_b + pref_b,
        "est_total 至少含 prev+prefetch 实际像素字节（{} >= {}）",
        wl.total,
        prev_b + pref_b
    );
}

/// 判别：>5.2 settle 后 30 帧 cover 保持 None（S5 标记 cover_scale=0 防环守卫生效）、
/// `cover_re_renders` 零增长（无「回收→重派→再回收」死环重渲）。
#[gpui::test]
async fn zoomgt4_settle_no_cover_re_dispatch_loop(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(200.0, 780.0)]);
    cx.update(|w, _w| w.set_scale_factor(4.0));
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (_cur, _cscale, _cover_img) = zoomgt4_preroll_s5(&holder, cx, 0);
    let rr0 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).obs.cover_re_renders
    });
    let mut cover_none_all = true;
    for _ in 0..30 {
        let _ = cx.refresh();
        cx.run_until_parked();
        cover_none_all &= cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).slots[0].cover.is_none()
        });
    }
    let rr1 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).obs.cover_re_renders
    });
    assert!(cover_none_all, "settle 后 30 帧 cover 应保持 None（S5 标记防环守卫）");
    assert_eq!(rr1, rr0, "settle 后不得有 re-dispatch 重渲（cover_re_renders {rr0}→{rr1} 零增长）");
}


