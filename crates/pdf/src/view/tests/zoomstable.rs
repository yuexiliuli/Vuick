use super::*;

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
                ok &= crate::view::render::page_base_chain(&v.slots[p], scale, cw, dim, sf)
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
                crate::view::render::page_base_chain(&v.slots[0], scale, card_w, dim, v.scale_factor)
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
            let ok = crate::view::render::page_base_chain(&v.slots[0], scale_now, cw_now, dim, v.scale_factor)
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
            ok &= crate::view::render::page_base_chain(&v.slots[p], scale, cw, dim, sf)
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
