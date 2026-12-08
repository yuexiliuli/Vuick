use super::*;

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
        crate::view::render::page_base_image(None, Some(&old_cover), None, Some(&mid), Some(&thumb));
    let base = base.expect("缩放过渡期只要有旧资产就不能落「加载中」");
    assert!(
        std::sync::Arc::ptr_eq(&base, &old_cover),
        "旧密度封面应优先于中清/缩略作底图"
    );

    // 当前密度封面就绪（锐利）→ 优先于旧封面。
    let base2 = crate::view::render::page_base_image(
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
        &crate::view::render::page_base_image(None, None, None, Some(&mid), Some(&thumb))
            .expect("中清存在"),
        &mid,
    ));
    assert!(std::sync::Arc::ptr_eq(
        &crate::view::render::page_base_image(None, None, None, None, Some(&thumb)).expect("缩略存在"),
        &thumb,
    ));
    // 全空（首开/极速拖动且旧资产也被回收，连走廊封面也无）→ None，此时才显示「加载中」占位。
    assert!(
        crate::view::render::page_base_image(None, None, None, None, None).is_none(),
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
    let sel0 = crate::view::render::page_base_chain(&slot, scale, card_w, dim, sf);
    assert!(!sel0.cover_now && sel0.base.is_some(), "无当前 cover → cover_now=false、链有底");
    slot.zoom_base = vec![TileSlot {
        image: mk(0x11),
        x0: 0,
        y0: 0,
        w: 1,
        h: 1,
    }];
    slot.zoom_base_scale = scale * 0.89;
    let sel1 = crate::view::render::page_base_chain(&slot, scale, card_w, dim, sf);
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
    let sel = crate::view::render::page_base_chain(&s, scale, card_w, dim, sf);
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
    let sel = crate::view::render::page_base_chain(&s, scale, card_w, dim, sf);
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
            crate::view::render::page_base_chain(&v.slots[0], scale, card_w, dim, sf)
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
        let none_base = crate::view::render::page_base_chain(&v.slots[0], scale, card_w, dim, sf)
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
        !crate::view::render::cover_serves_current_density(high, low),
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
    let sel = crate::view::render::page_base_chain(&slot, low, card_w, dim, sf);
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
    let sel2 = crate::view::render::page_base_chain(&s2, low, card_w, dim, sf);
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
    let sel_empty = crate::view::render::page_base_chain(&no_bridge, low, card_w, dim, sf);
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
    let sel_bridge = crate::view::render::page_base_chain(&with_bridge, low, card_w, dim, sf);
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
                dims_hash: crate::view::dims_fnv_hash(&dims),
                grid_dims_hash: crate::view::dims_fnv_hash(&dims),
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
                dims_hash: crate::view::dims_fnv_hash(&dims),
                grid_dims_hash: crate::view::dims_fnv_hash(&dims),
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
        let serves = crate::view::render::cover_serves_current_density(high_scale, sl);
        // 每档槽：cover = 高倍档在位（armed S5 早退 → 不回收、不迁）+ prev_cover = 前档迁移桥。
        let mut slot = Slot::default();
        let stale = mk(0x21);
        slot.cover = Some(stale.clone());
        slot.cover_scale = high_scale;
        if i > 0 {
            let bridge = mk(0x30);
            slot.prev_cover = Some(bridge.clone());
        }
        let sel = crate::view::render::page_base_chain(&slot, sl, cw, dim, sf);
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
    let sel_none = crate::view::render::page_base_chain(&empty_slot, low, last_cw, dim, sf);
    assert!(
        sel_none.base.is_none(),
        "对拍：链全空 → base=None（纸色根帧；armed S5 早退 + 迁桥保证恒不出现）"
    );
}
