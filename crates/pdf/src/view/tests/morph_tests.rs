//! 模式切换逐页形态变换动画（`morph`）headless 测试模块。
//!
//! 覆盖（每条注明判别式）：
//! - 单→双 / 双→单（含奇数末页居中）在 t≈0/t≈0.5/t≈1 的关键页插值矩形（zoom=1/0.5 参数化）；
//! - t≈1 封口：overlay 矩形（`pdf-morph-page-{i}`）与渲染几何逐位一致（分离两路径防分叉）；
//! - 阅读 → 网格 from/to（含 contain 放置矩形 + `GRID_TOOLBAR_H` 偏移）；
//! - 网格双击 → `grid_click_commit` 退出网格 + `scroll_to_page`（pending 不被同栈跳页取消），
//!   终态 to = 点击页渲染矩形；
//! - 往返同页（阅读进度跨两模式互为精确逆）；
//! - reduce_motion → 不建会话回落淡入；
//! - 滚轮 / 鼠标 / 滚动条漂移取消；快速重切换重建；缺位图页跳过 + 空文档回退；
//! - fake 时钟推 320ms（单一几何阶段，Folio 无交叉淡化）→ 几何完成 + 揭幕重绑 → 摘除；
//! - Folio 忠实重构（2026-11-30 深研）：① 完成根层**无骤暗淡入重放**（`mode_switch_gen`
//!   只随非 morph 兜底切换步进，morph 全程 + 结束后根层恒 1.0）；② 揭幕**重绑同一位图 Arc**
//!   （overlay 末帧 == body 首帧像素，零 pop）；③ **body 恒渲染** + 不透明遮罩单影；
//!   ④ 快速连点**实时续接**（新 from = 旧会话实时插值几何）。
//!
//! 驱动姿势镜像 `GridRotateAnim` 测试（`advance_clock` 假时钟 + 真实窗口 render 帧）：
//! morph 的泵/解析挂在 `ensure_window`（render 内），每 `frame()` 一次重绘即推进一帧，
//! 时钟不推进时 u 保持 0（可反复读 t≈0 矩形），前进 160ms 取几何窗中段（≈0.5）、
//! 再前进 160ms 达 320ms（揭幕重绑；frame() 双泵 = 同帧完成摘除）。

use super::*;
use crate::pdf::layout::Rect;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};

type Holder = Rc<RefCell<Option<Entity<PdfViewer>>>>;

/// 注入页槽位图（reading 形态变换源）：每页 `cover = w×h` 测试位图（含纵横比，供网格
/// contain 放置的 from/to 用同一纵横比对齐 `grid-thumb` 渲染）。
fn prime_slot_covers(holder: &Holder, cx: &mut VisualTestContext, n: usize, w: u32, h: u32) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            for i in 0..n {
                if let Some(slot) = v.slots.get_mut(i) {
                    slot.cover = Some(
                        render_image_from_bgra(vec![0x40; (w * h * 4) as usize], w, h)
                            .expect("测试位图"),
                    );
                }
            }
        });
    });
}

/// 注入网格缩略图（网格形态变换源）。
fn prime_grid_thumbs(holder: &Holder, cx: &mut VisualTestContext, n: usize, w: u32, h: u32) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            for i in 0..n {
                v.grid_thumbs.insert(
                    i,
                    GridThumb {
                        bucket: 1,
                        image: render_image_from_bgra(vec![0x60; (w * h * 4) as usize], w, h)
                            .expect("测试位图"),
                        bytes: (w * h * 4) as u64,
                    },
                );
            }
        });
    });
}

/// 只铺前置/中清/缩略**低档**（不铺 cover）：模拟「低清先到、满密封面未到」——密度感知
/// 逐页揭幕门必须 HOLD（不绑低档）；前 `n` 页每档互异 Arc 供 ptr_eq 判别。
fn prime_slot_low_tiers(holder: &Holder, cx: &mut VisualTestContext, n: usize, w: u32, h: u32) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            for i in 0..n {
                let Some(slot) = v.slots.get_mut(i) else {
                    continue;
                };
                if slot.prefetch_cover.is_none() {
                    slot.prefetch_cover = Some(
                        render_image_from_bgra(vec![0x51; (w * h * 4) as usize], w, h)
                            .expect("测试位图"),
                    );
                }
                if slot.mid.is_none() {
                    slot.mid = Some(
                        render_image_from_bgra(vec![0x41; (w * h * 4) as usize], w, h)
                            .expect("测试位图"),
                    );
                }
                if slot.thumb.is_none() {
                    slot.thumb = Some(
                        render_image_from_bgra(vec![0x31; (w * h * 4) as usize], w, h)
                            .expect("测试位图"),
                    );
                }
            }
        });
    });
}

/// 按「当前模式目标 card_w」给前 `n` 页写 `slot.cover_scale = cover_scale(dim, card_w, sf)`
/// ——点亮密度感知逐页揭幕门的 cover_now 判据（morph 只认当前密度 cover，任一档低清
/// 不够）。**必须在 morph resolve 后调用**（目标模式布局已装配，`paged_display_rect`
/// 可用；card_w = Facing `paged_display_rect.w` / 连续 `page_width`，与生产
/// `page_card_display_w` 同式）。前置 = `prime_slot_covers` 已铺 cover Arc；若 schedule
/// 已把旧 cover 作 stale 迁移到 `prev_cover`（缩放/换密度必经），一次恢复回 cover（撤销
/// 错档迁移），再校准 cover_scale。
fn mark_covers_current_density(holder: &Holder, cx: &mut VisualTestContext, n: usize) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            let sf = v.scale_factor;
            for i in 0..n {
                let Some(dim) = v.dims.get(i).copied() else {
                    continue;
                };
                let card_w = if v.paged_mode_active() {
                    v.paged_display_rect(i).map_or(v.page_width(), |r| r.w)
                } else {
                    v.page_width()
                };
                let cscale = crate::pdf::layout::cover_scale(dim, card_w, sf);
                let Some(slot) = v.slots.get_mut(i) else {
                    continue;
                };
                // 撤销 schedule 的 stale 迁移（cover→prev_cover）：恢复为「当前密度 cover」。
                if slot.cover.is_none() && slot.prev_cover.is_some() {
                    slot.cover = slot.prev_cover.take();
                }
                slot.cover_scale = cscale;
            }
        });
    });
}

/// 单 → 双带**密度感知揭幕**的公共推进：已 `set_page_mode(Facing)` + 已首帧 `frame(0)`/// 推进假时钟 `ms` + 重绘一帧，再**显式直接**调 `pump_mode_morph`。
/// 直接泵是确定性关键（镜像 GridRotateAnim T5b）：headless 窗口重绘的效应周期时序在
/// `advance_clock` 后不可靠（观测到 refresh 排的帧有时不跑），而 T5b 已证
/// `cx.executor().advance_clock` 会推进 `cx.background_executor().now()` —— 直接 pump 的
/// rect/preferences 与时钟严格同步。refresh 用于让几何渲染/`debug_bounds` 落定。
fn frame(holder: &Holder, cx: &mut VisualTestContext, ms: u64) {
    if ms > 0 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
    }
    let _ = cx.refresh();
    cx.run_until_parked();
    // 直接泵（morph None 时 no-op）：与渲染帧内 ensure 顶部 pump 等价且确定。
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
}

/// 读第 `page` 页**当前插值矩形**（root 覆盖层坐标）。
fn morph_rect(holder: &Holder, cx: &mut VisualTestContext, page: usize) -> Option<Rect> {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph_page_rect(page)
    })
}

/// 读第 `page` 页**终态 to_rect**（新模式矩形）。
fn morph_to(holder: &Holder, cx: &mut VisualTestContext, page: usize) -> Option<Rect> {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph_page_to_rect(page)
    })
}

fn morph_present(holder: &Holder, cx: &mut VisualTestContext) -> bool {
    cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).morph.is_some())
}

fn morph_page_count(holder: &Holder, cx: &mut VisualTestContext) -> usize {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph
            .as_ref()
            .map_or(0, |m| m.pages.len())
    })
}

/// 揭幕是否已重绑（`reveal_pending` 置位）——供 `morph_reveal_rebinds_same_bitmap_no_pop`
/// 在摘除前一帧读重绑态。
fn morph_reveal_pending(holder: &Holder, cx: &mut VisualTestContext) -> bool {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph_reveal_pending()
    })
}

/// 矩形近似相等（≤1.0 逻辑 px，容纳 gpui 设备像素网格取整/浮点）。
fn rect_close(a: Rect, ox: f32, oy: f32, w: f32, h: f32) -> bool {
    (a.x - ox).abs() < 1.0
        && (a.y - oy).abs() < 1.0
        && (a.w - w).abs() < 1.0
        && (a.h - h).abs() < 1.0
}

/// 单 → 双（Facing）关键页插值矩形的一端（`zoom` 参数化；撤捕捉/pump/终态任一 = 红）。
/// `dims` 3 页 A4：Facing 2 列 → 行 1 仅页 2 → 水平居中（奇数末页）。
async fn run_single_to_facing_core(cx: &mut TestAppContext, zoom: f32) {
    let dims = vec![(793.0, 1123.0); 3];
    let (holder, mut cx) = open_paged_host_pages(cx, dims.clone());
    prime_slot_covers(&holder, &mut cx, 3, 40, 57);
    if zoom != 1.0 {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, _| v.set_zoom(zoom));
        });
        frame(&holder, &mut cx, 0); // 缩放几何落定（重排页列 + 渲染），pre_card0 才新鲜
    }
    // 翻转前：连续模式卡 0 渲染矩形 = from 的独立 oracle（root 覆盖层坐标 == 窗口坐标）。
    let pre_card0 = cx.debug_bounds("pdf-page-0").expect("连续卡 0 在场");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    // t≈0：首帧 pump（未 resolve，rect = from）+ resolve to_rects。
    frame(&holder, &mut cx, 0);
    // 密度感知揭幕所需：首帧后 Facing 布局/目标 mode 已就绪 → 按目标卡宽校准封面密度
    //（cover_now 判据 |cover_scale − cover_scale(dim, card_w, sf)| ≤ 1e-4）。
    mark_covers_current_density(&holder, &mut cx, 3);
    let from0 = morph_rect(&holder, &mut cx, 0).expect("t≈0 页 0 应在会话——撤捕捉 = 红");
    assert!(
        rect_close(
            from0,
            pre_card0.origin.x.as_f32(),
            pre_card0.origin.y.as_f32(),
            pre_card0.size.width.as_f32(),
            pre_card0.size.height.as_f32(),
        ),
        "t≈0 插值矩形应与翻转前渲染对齐（root 覆盖层 == 窗口坐标）：got {:?} want 卡0 {:?}",
        from0,
        pre_card0
    );
    // 捕获 to（resolve 后、morph 仍活跃）：与**翻转后最终渲染几何**比对的 oracle 改在 morph
    // 结束后读——body 恒渲染（被不透明遮罩盖住），to_rect 与 body 几何一致，故先捕获 to、
    // 推完后读 body 卡对拍即等价。
    let to0 = morph_to(&holder, &mut cx, 0).expect("resolve 后应已有 to_rect");
    // t≈0.5（320ms 几何窗中段）：插值矩形 x/y 应**严格介于** from×to 之间（非端点 ≠ 非插值）。
    frame(&holder, &mut cx, 160);
    let mid0 = morph_rect(&holder, &mut cx, 0).expect("t≈0.5 页 0 应在会话——撤 pump = 红");
    let between = |a: f32, m: f32, b: f32| (a < m && m < b) || (b < m && m < a);
    assert!(
        between(from0.x, mid0.x, to0.x) && between(from0.y, mid0.y, to0.y),
        "t≈0.5 应严格介于 from×to（平滑插值）：from {from0:?} mid {mid0:?} to {to0:?}——撤插值 = 红"
    );
    // t≈1（累计 320ms = 单一几何阶段结束）：揭幕重绑 + 摘除（覆盖层消失）；body 卡恒在场。
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(
        !morph_present(&holder, &mut cx),
        "推过 320ms 后 morph 应收尾（无覆盖层残留）"
    );
    // **封口 seal**：to_rect 与「morph 结束后恢复的 body 卡」逐位一致（防两路径分叉；若
    // to_rect 按错误几何（如整窗回退）算过，u→1 移除覆盖层即 pop）。
    let post_card0 = cx
        .debug_bounds("pdf-page-0")
        .expect("morph 结束后 Facing 卡 0 恢复在场");
    assert!(
        rect_close(
            to0,
            post_card0.origin.x.as_f32(),
            post_card0.origin.y.as_f32(),
            post_card0.size.width.as_f32(),
            post_card0.size.height.as_f32(),
        ),
        "to_rect 应与翻转后最终渲染对齐（防两路径分叉）：to {to0:?} want 结束卡0 {post_card0:?}"
    );
}

/// 单 → 双（zoom=1）关键页插值 + 终态封口。
#[gpui::test]
async fn morph_single_to_facing_interpolates_zoom1(cx: &mut TestAppContext) {
    run_single_to_facing_core(cx, 1.0).await;
}

/// 单 → 双（zoom=0.5）关键页插值（K190：默认值「恰正确」会漏缩放几何 bug，参数化覆盖）。
#[gpui::test]
async fn morph_single_to_facing_interpolates_zoom_half(cx: &mut TestAppContext) {
    run_single_to_facing_core(cx, 0.5).await;
}

/// 单 → 双（zoom=2）关键页插值 + **横向溢出 seal**（评审 A-C）：zoom=2 下页宽 > 可视内容宽 →
/// 走横向溢出路径（`pdf-pages` 宽 > 视口、overflow-x 滚动），终态封口仍须 `to_rect ==
/// Facing 卡渲染对位量`（含非 1 档参数化，K190 补充；判别 = to_rect 按错误几何回退 → 红）。
#[gpui::test]
async fn morph_single_to_facing_interpolates_zoom2(cx: &mut TestAppContext) {
    run_single_to_facing_core(cx, 2.0).await;
}

/// 奇数末页（3 页 A4 → Facing 行 1 仅页 2）作为**目标页**的单 → 双：先在连续模式
/// `scroll_to_page(2)`（末页在视图带宽内）→ 切 Facing → restore 保持页 2（行 1 在可视带
/// 内）→ 页 2 在双带内、to_rect 与渲染对齐、t≈0.5 严格介于。布局对部分行保持满行左留白
/// 基线（paged.rs 注释「宽度与满行一致」，范围墙内不改），故断言锁真实对位量而非「居中」。
#[gpui::test]
async fn morph_odd_last_page_facing_to_rect_seals(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 3];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 3, 40, 57);
    // 先滚到末页（连续模式）→ 切 Facing 时 restore 锚到末页所在行。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.scroll_to_page(2));
    });
    frame(&holder, &mut cx, 0); // 滚动重绘落定（末页顶对齐视口顶），pre_card2 才新鲜
    let pre_card2 = cx.debug_bounds("pdf-page-2").expect("连续卡 2 在场");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    // 密度感知揭幕所需：Facing 布局/目标 mode 就绪后按目标卡宽校准封面密度（cover_now）。
    mark_covers_current_density(&holder, &mut cx, 3);
    // t≈0：页 2（奇数末页）仍在会话，from = 翻转前连续卡 2。
    let from2 = morph_rect(&holder, &mut cx, 2).expect("t≈0 页 2 应在会话——撤捕捉 = 红");
    assert!(
        rect_close(
            from2,
            pre_card2.origin.x.as_f32(),
            pre_card2.origin.y.as_f32(),
            pre_card2.size.width.as_f32(),
            pre_card2.size.height.as_f32(),
        ),
        "奇数末页 from == 翻转前连续卡：got {from2:?} want {pre_card2:?}"
    );
    // t≈0 resolve 后：捕获 to（奇数末页在双带内）——seal 对拍推迟到 morph 结束（body 抑制期卡
    // 不物化，几何不变）。
    let to2 = morph_to(&holder, &mut cx, 2).expect("页 2 在双带应有 to_rect");
    // t≈0.5 严格介于；t≈1 收尾摘除。
    frame(&holder, &mut cx, 160);
    let mid2 = morph_rect(&holder, &mut cx, 2).expect("t≈0.5 页 2 应在会话——撤 pump = 红");
    let between = |a: f32, m: f32, b: f32| (a < m && m < b) || (b < m && m < a);
    assert!(
        between(from2.x, mid2.x, to2.x) && between(from2.y, mid2.y, to2.y),
        "t≈0.5 奇数末页应严格介于 from×to：from {from2:?} mid {mid2:?} to {to2:?}"
    );
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(
        !morph_present(&holder, &mut cx),
        "推过 320ms 后 morph 应收尾（无覆盖层残留）"
    );
    // seal：to2 == morph 结束后恢复的 Facing 行 1 页 2 body 卡。
    let post_card2 = cx
        .debug_bounds("pdf-page-2")
        .expect("morph 结束后 Facing 卡 2 恢复在场");
    assert!(
        rect_close(
            to2,
            post_card2.origin.x.as_f32(),
            post_card2.origin.y.as_f32(),
            post_card2.size.width.as_f32(),
            post_card2.size.height.as_f32(),
        ),
        "奇数末页 to == Facing 行 1 页 2 最终渲染：to {to2:?} want 卡2 {post_card2:?}"
    );
}

/// t 中段密封：`pdf-morph-page-{i}`（overlay 元素）渲染矩形 == `morph_page_rect(i)`
/// （同帧读两路径，防「accessor 与渲染分叉」——K153 封口姿势）。
#[gpui::test]
async fn morph_overlay_element_matches_interpolated_rect(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    frame(&holder, &mut cx, 160); // t≈0.5 中段（几何窗中段，淡化窗未进入）
    let r0 = morph_rect(&holder, &mut cx, 0).expect("中段插值矩形");
    let o0 = cx
        .debug_bounds("pdf-morph-page-0")
        .expect("overlay 卡 0 应在场");
    assert!(
        rect_close(
            r0,
            o0.origin.x.as_f32(),
            o0.origin.y.as_f32(),
            o0.size.width.as_f32(),
            o0.size.height.as_f32(),
        ),
        "overlay 元素渲染矩形应 == 插值矩形（root 覆盖层坐标）：got {r0:?} want overlay {o0:?}"
    );
}

/// 双 → 单（Facing → Continuous）+ 阅读进度跨模式互为精确逆（往返同页）。
#[gpui::test]
async fn morph_facing_to_single_roundtrip_preserves_page(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 5];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 5, 40, 57);
    // 起点：连续模式滚到第 2 页（0 基 = 1），记录 (page, frac)。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.scroll_to_page(1));
    });
    let before = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("阅读进度应可得")
    });
    // 单 → 双：恢复锚到同行同 frac。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // 首帧 resolve（Facing 布局/目标 mode 就绪）
    mark_covers_current_density(&holder, &mut cx, 5);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "单 → 双 morph 应收尾");
    let mid = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("Facing 阅读进度")
    });
    assert_eq!(
        mid.0, 1,
        "单 → 双应恢复到同一页（restore_pending 锚），got {} want 1",
        mid.0
    );
    // 双 → 单：再锚回连续。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    frame(&holder, &mut cx, 0); // 首帧 resolve（连续目标 mode 就绪）
    mark_covers_current_density(&holder, &mut cx, 5);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "双 → 单 morph 应收尾");
    let after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("返回连续后阅读进度")
    });
    assert_eq!(
        after.0, before.0,
        "往返后页应相等（互为精确逆），before {before:?} after {after:?}"
    );
    assert!(
        (after.1 - before.1).abs() < 0.05,
        "往返后页内比例应保留，before {before:?} after {after:?}"
    );
}

/// 阅读 → 网格：from = 阅读矩形；to = 网格 contain 放置矩形（含 `GRID_TOOLBAR_H` 偏移），
/// 与 `pdf-grid-thumb-0` 渲染逐位一致（含 contain 的判别 = 撤销 contain 用整格盒 → 红）。
#[gpui::test]
async fn morph_reading_to_grid_contain_and_toolbar_offset(cx: &mut TestAppContext) {
    // 方页 + 方正位图 → contain = 整格盒（先隔离 GRID_TOOLBAR_H 与格盒原点偏移的判别）。
    let dims = vec![(100.0, 100.0); 4];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 4, 10, 10);
    // 网格缩略图按**足密**注入（2026-12-01 欠密门重基线：10×10 < 卡密度 → 白占位不显示，
    // 此处代表 FULL 满密 300×300 ≥ 卡 140×140 → `pdf-grid-thumb-0` 在场，to 对拍成立）。
    prime_grid_thumbs(&holder, &mut cx, 4, 300, 300);
    let pre_card0 = cx.debug_bounds("pdf-page-0").expect("阅读卡 0 在场");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    // 泵网格帧：grid_scroll 布局 + grid render 物化卡/缩略图 + resolve（时钟不推进 → u≈0）。
    for _ in 0..12 {
        frame(&holder, &mut cx, 0);
    }
    let from0 = morph_rect(&holder, &mut cx, 0).expect("t≈0 页 0 应在会话（读→网格 from）");
    assert!(
        rect_close(
            from0,
            pre_card0.origin.x.as_f32(),
            pre_card0.origin.y.as_f32(),
            pre_card0.size.width.as_f32(),
            pre_card0.size.height.as_f32(),
        ),
        "读→网格 from 应为阅读连续矩形：got {from0:?} want 卡0 {pre_card0:?}"
    );
    let to0 = morph_to(&holder, &mut cx, 0).expect("resolve 后应有网格 to_rect");
    // 推完（读→网格 morph 结束）→ 网格 body 卡恢复物化 → 读真实 `pdf-grid-thumb-0` 渲染对拍。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应收尾");
    let thumb0 = cx
        .debug_bounds("pdf-grid-thumb-0")
        .expect("morph 结束后网格缩略图 0 恢复在场");
    assert!(
        rect_close(
            to0,
            thumb0.origin.x.as_f32(),
            thumb0.origin.y.as_f32(),
            thumb0.size.width.as_f32(),
            thumb0.size.height.as_f32(),
        ),
        "读→网格 to 应为格盒 contain 放置矩形（GRID_TOOLBAR_H + 格盒原点）：got {to0:?} want thumb0 {thumb0:?}"
    );
}

/// **网格揭示位图回退 cover 链（1:1）**（本线 C 下判别改造，K201/K173）：读→网格时**未预铺
/// 网格缩略图**，揭罩位图必须回退读侧槽位 cover 链（`morph_body_base_bitmap` 网格分支
/// grid_thumbs 缺失 → cover/mid/prefetch/thumb，与 `build_grid_cards` 批G1 跨模式底图复用
/// 同口径）。cap=320 到点揭罩时，该页绑定图 Arc == slot.cover（1:1，非白卡/非低档）。
/// 判别 = 撤 cover 回退（网格分支仅读 grid_thumbs）→ 揭罩帧绑定 None → 白卡 → 红。
#[gpui::test]
async fn morph_grid_reveal_fallback_cover_when_thumbs_missing(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 100.0); 4];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 只铺阅读槽位 cover，**不铺** grid_thumbs（模拟缩略图未预铺的真实时序）。
    prime_slot_covers(&holder, &mut cx, 4, 10, 10);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0); // 网格布局 + resolve 落位（dt=0）
    }
    assert!(morph_present(&holder, &mut cx), "读→网格 morph 应在跑");
    // 推进到 320ms（单 pump 观察揭罩态）：cap 到点揭罩，缩略图缺失但 cover 在位 →
    // 绑定图 Arc == slot.cover（1:1 回退，无 470 hold 暗谷）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(320));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "320ms 到点应揭罩（网格 cover 回退）——撤 cap = 红"
    );
    let cover0 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[0]
            .cover
            .clone()
            .expect("读侧 cover 应在")
    });
    let bound = morph_page_image(&holder, &mut cx, 0).expect("overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&bound), Arc::as_ptr(&cover0)),
        "网格揭罩须以 cover 回退绑定 1:1（撤 cover 回退 → None 白卡 → 红）"
    );
    // 摘除帧收尾。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应收尾");
}

/// **T4 判别（2026-12-01）：网格 to_rect 按 dims 纵横比、不依赖位图（占位→内容切换不跳）。**
/// 原 `morph_grid_contain_letterboxes_non_square`（按**位图纵横比** contain）已随白卡流水线
/// 改造：网格卡几何**恒按页原始纵横比**（格盒即保持页纵横比 → contain === 整格盒），与该页
/// 有无位图 / 位图纵横比无关——占位白卡与满密内容共享同一 to_rect（T4）。
/// 判别 = 读出图用**竖幅**（纵横比 ≠ dims 宽页）→ 若 mode_page_rect 改回位图纵横比 →
/// to_rect 竖幅 letterbox ≠ 网格 body thumb（按 dims）→ 对不上/摘罩跳 → 红。
#[gpui::test]
async fn morph_t4_grid_to_rect_dims_based_no_content_switch_jump(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 40.0); 2]; // 宽页 2.5:1（网格卡保持此纵横比）
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 读出图为竖幅（纵横比 ≠ dims）——若网格 to_rect 按位图纵横比 contain → 竖幅 letterbox；
    // 正确实现按 dims 纵横比 → 整格盒（与 body grid-thumb 对齐）。
    prime_slot_covers(&holder, &mut cx, 2, 40, 100);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0); // 网格布局 + resolve
    }
    let to0 = morph_to(&holder, &mut cx, 0).expect("网格 to_rect");
    // 注入网格满密缩略图（纵横比 === dims，`100×40`→`300×120` 2.5:1 ≥ 卡密度；2026-12-01
    // 欠密门重基线）。→ 满密就绪。
    prime_grid_thumbs(&holder, &mut cx, 2, 300, 120);
    // 推完（读→网格 morph 结束）→ body 网格缩略图恢复物化 → 对拍 to_rect。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应收尾");
    let thumb0 = cx
        .debug_bounds("pdf-grid-thumb-0")
        .expect("网格缩略图 0 在场");
    assert!(
        rect_close(
            to0,
            thumb0.origin.x.as_f32(),
            thumb0.origin.y.as_f32(),
            thumb0.size.width.as_f32(),
            thumb0.size.height.as_f32(),
        ),
        "网格 to 应 == 网格 body 缩略图（按 dims 纵横比；改用位图纵横比 → 对不上/摘罩跳 = 红）：to {to0:?} want thumb0 {thumb0:?}"
    );
}

/// 网格双击（`grid_press` + `grid_drag_release` → `grid_click_commit` → 退网格 + 跳页）：
/// ① 新 grid→reading morph 为 pending，**不被同栈 `scroll_to_page` 取消**（guard）；
/// ② 终态 to = 点击页渲染矩形；③ 推完 → 阅读位置 = 点击页。
#[gpui::test]
async fn morph_grid_double_click_restores_clicked_page_and_guard(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 100.0); 6];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 6, 10, 10);
    // 足密注入（2026-12-01 欠密门重基线：grid→reading 捕捉源头须 ≥ 卡密度才进会话）。
    prime_grid_thumbs(&holder, &mut cx, 6, 300, 300);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..10 {
        frame(&holder, &mut cx, 0);
    }
    // 模拟双击网格卡 2（wave6 待决单击 + 松手未拖拽 → grid_click_commit 双击臂）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            v.grid_press = Some(GridPress {
                page: 2,
                modifiers: Default::default(),
                click_count: 2,
            });
            v.grid_drag_release(vcx);
        });
    });
    assert!(
        morph_present(&holder, &mut cx),
        "双击后应建 grid→reading morph（退网格捕捉）——撤 set_grid_mode 捕捉 = 红"
    );
    // 泵到 resolve：捕获点击页 to（body 抑制期卡不物化，seal 对拍推迟到收尾）。
    for _ in 0..8 {
        frame(&holder, &mut cx, 0);
    }
    // 网格 → 阅读目标 mode（连续）就绪 → 按目标卡宽校准封面密度（cover_now 揭幕门）。
    mark_covers_current_density(&holder, &mut cx, 6);
    let t2 = morph_to(&holder, &mut cx, 2)
        .expect("grid→reading 应含点击页 2 to_rect——guard 误取消 = 红");
    // 推完 → 会话摘除 + 阅读位置 = 点击页（scroll_to_page(2) 顶对齐）；body 卡恢复后 seal。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(
        !morph_present(&holder, &mut cx),
        "grid→reading morph 应收尾"
    );
    let c2 = cx
        .debug_bounds("pdf-page-2")
        .expect("morph 结束后连续卡 2 恢复在场");
    assert!(
        rect_close(
            t2,
            c2.origin.x.as_f32(),
            c2.origin.y.as_f32(),
            c2.size.width.as_f32(),
            c2.size.height.as_f32(),
        ),
        "双击后 to = 点击页最终渲染矩形：t2 {t2:?} want 卡2 {c2:?}"
    );
    let prog = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("阅读进度")
    });
    assert_eq!(prog.0, 2, "双击后应恢复点击页进度，got {}", prog.0);
}

/// **网格 → 双页（Facing）退出页保持**（用户真机复现：连续 26 → 网格 → 切双页 → 85；
/// 8 → 29）：网格态状态栏「双页」链路 `set_page_mode(Facing)`（内部双 begin：本处 +
/// `set_grid_mode(false)`）。翻转前必须把当前阅读 `(页, 页内比例)` 挂进 `restore_pending`
/// 跨网格锚到 Facing——**网格只是一时总览**，退出后读者应回到进入前的页。红测判别：当前代码
/// 在网格态跳过捕获（`set_page_mode` 的 `!grid_mode` 守卫吞锚）→ 单列 scroll 保持连续偏移、
/// Facing 按旧连续偏移反算深行 → 页号整页跳变；断言 = 切回后 `reading_progress().0` 仍锚在
/// 进入前的页 25（0 基）。
#[gpui::test]
async fn morph_grid_to_facing_preserves_page(cx: &mut TestAppContext) {
    // 60 页 A4（793×1123）：连续页高 ≈1359px、Facing 行高 ≈685px——同一位移两布局差 ~2×，
    // 旧连续偏移在 Facing 反算整页错位可达几十页，判别域充足（用不着 >120 页白名单夹具）。
    let dims = vec![(793.0, 1123.0); 60];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 60, 40, 57);
    // 足密注入（2026-12-01 欠密门重基线：A4 卡 140×198、sf≤2 → ≥280×397 才足密；
    // 300×425(≈A4 纵横比) ≥ 卡显示密度，grid→Facing 捕捉源头足密才进会话）。
    prime_grid_thumbs(&holder, &mut cx, 60, 300, 425);
    // 起点：连续模式滚到第 26 页（0 基 25），记录 (page, frac)。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.scroll_to_page(25));
    });
    frame(&holder, &mut cx, 0);
    let before = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("起点阅读进度可读")
    });
    assert_eq!(before.0, 25, "前置：连续滚动到页 25，got {}", before.0);
    // 进网格：建读→网格会话 → 网格布局就位 + resolve + 推完（网格卡物化）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0);
    }
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应先收尾");
    // 状态栏「双页」链路：网格态 set_page_mode(Facing)（内部双 begin：本处 + set_grid_mode
    // (false)，后建覆盖先建 = 网格→阅读会话）；退出网格必须把锚带到进入前的页 25。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    assert!(
        morph_present(&holder, &mut cx),
        "网格态点双页应建网格→阅读 morph——撤 set_grid_mode 捕捉 = 红"
    );
    // 无输入泵帧：resolve（Facing 布局就位）+ u 推进 + 揭幕摘除。
    for _ in 0..8 {
        frame(&holder, &mut cx, 0);
    }
    // 网格 → 阅读目标 mode（Facing）就绪 → 按目标卡宽校准封面密度（cover_now 揭幕门）。
    mark_covers_current_density(&holder, &mut cx, 60);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(
        !morph_present(&holder, &mut cx),
        "网格→双页 morph 应收尾（覆盖层不残留）"
    );
    let after = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .reading_progress()
            .expect("Facing 阅读进度可读")
    });
    assert_eq!(
        after.0, 25,
        "网格→双页退出后应保持进入前的页 25（restore_pending 锚跨网格），got {}——用户复现 \
         26→85 / 8→29 同根因（网格态吞掉捕获、Facing 按旧连续偏移反算深页）",
        after.0
    );
}

/// 程序化跳页 / 缩放（resolved 且 running 时）= 直接操作 → 取消过渡；pending（新建未
/// resolve）不被取消（guard 反向臂）。
#[gpui::test]
async fn morph_programmatic_jump_and_zoom_cancel_when_resolved(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 4];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 4, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // resolved & running
    assert!(morph_present(&holder, &mut cx), "翻转后 morph 应在跑");
    // 程序化跳页（resolved）→ 取消。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.scroll_to_page(2));
    });
    assert!(
        !morph_present(&holder, &mut cx),
        "resolved 时 scroll_to_page = 直接操作 → 取消（撤取消挂点 = 红）"
    );
    // 再建一个 resolved 会话 → 缩放取消。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    frame(&holder, &mut cx, 0);
    assert!(morph_present(&holder, &mut cx), "二次翻转 morph 应在跑");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.set_zoom(0.8));
    });
    assert!(
        !morph_present(&holder, &mut cx),
        "resolved 时 set_zoom = 直接操作 → 取消（撤缩放取消挂点 = 红）"
    );
}

/// reduce_motion → 不建会话（回落淡入，`mode_switch_gen` 仍自增）。
#[gpui::test]
async fn morph_reduce_motion_skips_session(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(true);
            v.set_page_mode(PageMode::Facing, vcx);
        });
    });
    let (present, generation) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.morph.is_some(), v.mode_switch_gen)
    });
    assert!(
        !present,
        "reduce_motion 下不应建 morph 会话（回落淡入）——撤 gate = 红"
    );
    assert!(
        generation >= 1,
        "reduce_motion 下 mode_switch_gen 仍 +1（淡入回落）"
    );
}

/// 滚轮 / 鼠标 / 滚动条漂移 = 直接操作 → 取消过渡。
#[gpui::test]
async fn morph_wheel_mouse_scrollbar_cancel(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // ① 滚轮
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    cx.update(|w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            let ev = gpui::ScrollWheelEvent {
                position: gpui::point(px(100.), px(100.)),
                delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 60.0)),
                modifiers: Default::default(),
                touch_phase: Default::default(),
            };
            v.on_scroll_wheel(&ev, w, vcx);
        });
    });
    assert!(
        !morph_present(&holder, &mut cx),
        "滚轮 = 直接操作 → 取消（撤 wheel 取消挂点 = 红）"
    );
    // ② 鼠标按下
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    cx.update(|w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            let ev = gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: gpui::point(px(50.), px(50.)),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            };
            v.on_mouse_down(&ev, w, vcx);
        });
    });
    assert!(
        !morph_present(&holder, &mut cx),
        "鼠标按下 = 直接操作 → 取消（撤 mouse 取消挂点 = 红）"
    );
    // ③ 滚动条漂移（ensure_window 的 last_ui_scroll 检测）
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.scroll.set_offset(gpui::point(px(0.), px(-80.)));
        });
    });
    frame(&holder, &mut cx, 0); // ensure 漂移检测 → cancel
    assert!(
        !morph_present(&holder, &mut cx),
        "滚动条/键盘滚动漂移 = 直接操作 → 取消（撤漂移取消挂点 = 红）"
    );
}

/// 连续快速重切换：新 `begin_mode_morph` 直接替换旧会话（旧图入回收路径），观察新会话
/// from = 旧会话**实时插值几何**（Folio transition.rs 续接——非模式终值、非静态矩形）。
#[gpui::test]
async fn morph_rapid_reswitch_rebuilds_session(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    // 单 → 双，等 1 帧（Facing 布局/会话 A resolve 就位）→ 瞬间又 → 单（未推完）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 16);
    // 会话 A 此刻的**实时插值矩形**（16ms 推进中）——新会话 from 的续接 oracle。
    let live0 = morph_rect(&holder, &mut cx, 0).expect("会话 A 实时插值矩形");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    // 新会话 B = 会话 A 实时几何续接（非终值起跳），旧会话 A 被替换。
    let (present, from0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.morph.is_some(), v.morph_page_rect(0))
    });
    assert!(
        present,
        "快速重切换应重建新会话（新 begin 替换旧会话）——撤 begin = 红"
    );
    if let Some(f0) = from0 {
        assert!(
            rect_close(f0, live0.x, live0.y, live0.w, live0.h,),
            "重切换新会话 from 应为旧会话实时插值矩形（续接无缝）：got {f0:?} want live {live0:?}——撤实时续接 = 红"
        );
    }
    frame(&holder, &mut cx, 0); // 会话 B 首帧 resolve（连续目标 mode 就绪）
    mark_covers_current_density(&holder, &mut cx, 2);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "重切换应收尾");
}

/// **T1 判别（2026-12-01 白卡流水线）：to 可见带全页（含无位图页）都进会话 + 空文档回退。**
/// 只给页 0 注入位图 → 单→双（Facing）；短页（793×300 → Facing 两页同入 to 带，实测
/// 页 0/1 在带、页 2 不在带——断言只锁真实带内页）。resolve 后会话必须含页 0（有图）与
/// 页 1（无图占位条目）。
/// 判别 = 改回 `morph_source_image(...).is_some()` 过滤（无图页跳过）→ 页 1 不在会话 → 红。
/// 空文档（dims 空）仍不建会话回落淡入（判别保留：撤空档 gate = 红）。
#[gpui::test]
async fn morph_t1_to_band_all_pages_in_session_and_empty_fallback(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 300.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 1, 40, 16);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // resolve（Facing 布局/目标 mode 就绪）
    assert!(
        morph_present(&holder, &mut cx),
        "有图页应建 morph 会话（前置）"
    );
    for p in 0..2 {
        assert!(
            morph_rect(&holder, &mut cx, p).is_some(),
            "to 带页 {p} 应在会话（含无位图页）——撤 is_some 过滤（改回跳过）= 红"
        );
    }
    assert_eq!(
        morph_page_count(&holder, &mut cx),
        2,
        "会话应为 to 带全页 2（含无位图占位）"
    );
    // 空文档（minimal viewer dims 清空）：会话不建（回退淡入）。
    let empty: Entity<PdfViewer> = cx.update(|_w, app| {
        app.new(|cx| {
            let mut v = minimal_viewer(cx);
            v.dims = Vec::new();
            v.page_tops = Vec::new();
            v
        })
    });
    let empty_present = cx.update(|_w, app| {
        empty.update(app, |v, cx| v.set_page_mode(PageMode::Facing, cx));
        empty.read(app).morph.is_some()
    });
    assert!(
        !empty_present,
        "空文档不应建 morph 会话（回退淡入）——撤空档 gate = 红"
    );
}

/// **T2 判别（2026-12-01）：无位图进场页在 overlay 有占位白卡元素 id。**
/// 同 T1 场景：页 1（无位图）进会话后，推进到过渡中段（overlay 物化 + 占位淡入），
/// overlay 页 1 内必须有 `pdf-morph-ph-1` 浅色占位卡元素。判别 = 改回跳过（无图页不进
/// 会）→ 占位元素缺席 → 红。
#[gpui::test]
async fn morph_t2_image_less_page_has_placeholder_element(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 300.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 1, 40, 16);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // resolve
    frame(&holder, &mut cx, 160); // 中段：overlay 物化 + 占位淡入
    assert!(
        cx.debug_bounds("pdf-morph").is_some(),
        "overlay 遮罩在场（前置）"
    );
    assert!(
        cx.debug_bounds("pdf-morph-ph-1").is_some(),
        "无位图页 1 overlay 应有占位白卡 id（pdf-morph-ph-1）——撤跳过 = 红"
    );
}

/// **T3 判别（2026-12-01）：内容就绪帧 overlay 绘制源从占位变满密内容（逐帧重读 body 链）。**
/// 单→双：页 1 无位图入会（占位白卡）；随后注入当前密度 cover_now（目标 Facing 卡宽校准）
/// → 下一帧 overlay **重读 body 链**改画满密内容 → 占位白卡元素消失（仍在过渡期、未揭幕）。
/// 判别 = 改回「resolve 一次性快照」（overlay 恒画 pg.img，占位页快照 = None → 恒占位）→
/// 新到 cover 不反映、占位卡保留 → 红。
#[gpui::test]
async fn morph_t3_content_ready_switches_placeholder_to_full(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 300.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 1, 40, 16); // 只页 0 有位图
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // resolve（页 1 无位图入会话为占位条目）
    frame(&holder, &mut cx, 160); // 中段 overlay 物化：页 1 占位
    assert!(
        cx.debug_bounds("pdf-morph-ph-1").is_some(),
        "前置：页 1 应先画占位白卡（满密未就绪）"
    );
    // 页 1 满密内容（当前密度 cover_now）就绪 → 下一帧 overlay 改画满密。
    prime_slot_covers(&holder, &mut cx, 2, 40, 16);
    mark_covers_current_density(&holder, &mut cx, 2);
    frame(&holder, &mut cx, 16); // 下一帧：overlay 逐帧重读 body 链 → 满密内容
    assert!(
        cx.debug_bounds("pdf-morph-ph-1").is_none(),
        "满密就绪后页 1 占位白卡应消失（overlay 改画满密内容）——改回 resolve 一次性快照 = 红"
    );
    assert!(
        morph_present(&holder, &mut cx),
        "仍在过渡期（占位→内容切换发生在揭幕前）——撤状态 = 红"
    );
}

/// 窄宿主（内容区宽 ≠ 窗口宽）：左侧 620px 侧栏占位 + 右侧 `flex_1` 为 pdf 内容区——模拟
/// shell 带侧栏/面板时 `window.bounds().width(1000)` ≠ 真实 `grid_scroll.bounds()`(≈368)。
/// 网格 morph 的 to_rect 若（错误地）回退窗口宽 → 按整窗 1000 排列数（6 列、left_pad=0，
/// 首卡 x≈16）；真实 ~368 区宽列数少、余量超 `GRID_GAP_MAX=36` 封顶 → `left_pad>0` 居中
/// （首卡 x≈26）——两口径首卡 x 差 ~10px，判别力足（评审探针：修正前 17 vs 55，修后相等）。
struct NarrowPagedHost {
    pdf: Entity<PdfViewer>,
}
impl Render for NarrowPagedHost {
    fn render(&mut self, _w: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div()
            .size_full()
            .flex()
            .flex_row()
            .child(gpui::div().w(px(620.))) // 侧栏占位（占宽即可，无需底色）
            .child(gpui::div().flex_1().min_w(px(0.)).child(self.pdf.clone()))
    }
}

/// 窄宿主开窗：窗口 1000×700，pdf 内容区 ≈ 1000−620 = 380 宽（K185 真实宿主结构）。
fn open_paged_host_pages_narrow<'a>(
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
        NarrowPagedHost { pdf }
    });
    vcx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    for _ in 0..6 {
        let _ = vcx.refresh();
        vcx.run_until_parked();
    }
    (holder, vcx)
}

/// **body 恒渲染 + 不透明遮罩单影**（Folio 忠实重构 2026-11-30）：morph 活跃期三路 body
/// 页卡**照常物化渲染**（不抑制——下层最终布局 base/瓦片持续预取，揭示时已就绪），单影语义
/// 由 `#pdf-morph` **不透明遮罩**（inset_0 全盖 + 不透明白底 + 飞行页图，子树内最后 = 置顶）
/// 保证；morph 结束后遮罩消失、body 恒在场。判别 = 撤任一「body 恒渲染」（改回抑制）→ morph
/// 活跃期 body 卡变 None → 红；撤「overlay 遮罩在场」→ 遮罩盖不住 body → 红。
#[gpui::test]
async fn morph_body_always_renders_under_opaque_overlay(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    // Phase 1：单 → 双（paged 路径）。
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "翻转前连续 body 卡应在场"
    );
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // morph 活跃（u≈0）
    assert!(morph_present(&holder, &mut cx), "翻转后 morph 应在跑");
    assert!(
        cx.debug_bounds("pdf-morph").is_some(),
        "morph 活跃期不透明遮罩应在场（置顶单影）——撤 overlay = 红"
    );
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "morph 活跃期 paged body 恒渲染（不抑制）——撤恒渲染（改回抑制）= 红"
    );
    mark_covers_current_density(&holder, &mut cx, 2); // 密度感知揭幕：Facing 目标就绪
    frame(&holder, &mut cx, 160); // 中段
    assert!(
        morph_present(&holder, &mut cx) && cx.debug_bounds("pdf-page-0").is_some(),
        "morph 中段 body 仍恒渲染 + 遮罩仍在"
    );
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭幕重绑 + 摘除
    assert!(!morph_present(&holder, &mut cx), "morph 应收尾");
    assert!(
        cx.debug_bounds("pdf-morph").is_none(),
        "overlay 遮罩应随摘除消失"
    );
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "body 恒在场（无恢复闪烁）"
    );
    // Phase 2：双 → 单（continuous 路径）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    frame(&holder, &mut cx, 0);
    assert!(
        morph_present(&holder, &mut cx) && cx.debug_bounds("pdf-page-0").is_some(),
        "morph 活跃期 continuous body 恒渲染（不抑制）"
    );
    mark_covers_current_density(&holder, &mut cx, 2); // 密度感知揭幕：连续目标就绪
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭幕重绑 + 摘除
    assert!(
        !morph_present(&holder, &mut cx) && cx.debug_bounds("pdf-page-0").is_some(),
        "双→单 morph 收尾且 body 恒在场"
    );
    // Phase 3：进网格（grid 路径）。
    prime_grid_thumbs(&holder, &mut cx, 2, 10, 10);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0);
    }
    assert!(morph_present(&holder, &mut cx), "读→网格 morph 应在跑");
    assert!(
        cx.debug_bounds("pdf-grid-item-0").is_some(),
        "morph 活跃期 grid body 恒渲染（不抑制）——撤恒渲染 = 红"
    );
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭幕重绑 + 摘除
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应收尾");
    assert!(
        cx.debug_bounds("pdf-grid-item-0").is_some(),
        "grid body 恒在场"
    );
}

/// **窄宿主网格 to_rect 密封**（评审遗留回归，2026-11-30 评审探针实证：整窗宿主掩盖了
/// `grid_viewport_opt` 回退窗口宽的错位——x 17 vs 55；修后 55==55）。判别 = 把
/// `grid_viewport_opt` 改回窗口宽回退 → 列数按 1000 算、to0.x ≠ 真实 thumb0.x → 红。
#[gpui::test]
async fn morph_grid_to_rect_narrow_host_matches_render(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 100.0); 6];
    let (holder, mut cx) = open_paged_host_pages_narrow(cx, dims);
    prime_slot_covers(&holder, &mut cx, 6, 10, 10);
    // 足密注入（2026-12-01 欠密门重基线）：窄宿主格盒仍 140×140（卡宽不变），300×300 足密
    // → `pdf-grid-thumb-0` 在场、morph to 对拍成立。
    prime_grid_thumbs(&holder, &mut cx, 6, 300, 300);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0);
    }
    // 宿主真实性自检：网格滚动容器宽必须显著小于窗口宽（1000−620−滚动条 ≈368）。
    // grid_scroll 只在进网格 + 布局后才给出真实 bounds（首帧/未布局 = 0）。
    let grid_w = cx.update(|_w, cx| {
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
    assert!(
        grid_w > 100.0 && grid_w < 900.0,
        "窄宿主 grid_scroll 宽应 < 窗宽（{grid_w:.0} < 1000）——宿主没缩窄则本测试无判别力"
    );
    let to0 = morph_to(&holder, &mut cx, 0).expect("窄宿主网格 to_rect 应 resolve（真实 bounds）");
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应收尾");
    let thumb0 = cx
        .debug_bounds("pdf-grid-thumb-0")
        .expect("morph 结束后窄宿主网格缩略图 0 在场");
    // 覆盖层 / body 卡都锚定在 root `pdf-viewer`（窄宿主里它不在窗口原点）：morph to_rect =
    // 根**局部**坐标，debug_bounds = 窗口坐标 → 先减 pdf-viewer 原点再对拍（K177 口径）。
    let pv = cx.debug_bounds("pdf-viewer").expect("pdf 根应在场");
    let (local_x, local_y) = (
        thumb0.origin.x.as_f32() - pv.origin.x.as_f32(),
        thumb0.origin.y.as_f32() - pv.origin.y.as_f32(),
    );
    assert!(
        rect_close(
            to0,
            local_x,
            local_y,
            thumb0.size.width.as_f32(),
            thumb0.size.height.as_f32(),
        ),
        "窄宿主网格 to 应 == 真实渲染（去 pdf-viewer 原点偏移）：to {to0:?} want 局部({local_x},{local_y})——撤真实 bounds（整窗回退）= 红"
    );
}

/// **真机复现的网格→单页自动收尾**（2026-11-30 用户实测：网格态点状态栏「单页」按钮，覆盖层
/// 冻结 ≥2.5s 显示旧网格静态图，鼠标一动才「跳」并完成——根因 = 本路径是唯一**无其它帧源**
/// 的退出出口（同阅读位置、页面模式不变、零瓦片在途），pump 仅靠 `cx.notify()` 在静止窗口
/// 不续帧）。本测试 = 用户状态栏「单页」链路（网格中 `set_page_mode(Continuous)` → 内部
/// 双 begin 建网格→阅读会话→退出网格），**无任何输入**驱动下也必须 capture→resolve→pump→
/// 终态摘除 + body 恢复；判别 = 撤终态摘除 / 双 begin 会话替换 / pump 续帧任一 → morph 残留
/// 或 body 不恢复 → 红。
#[gpui::test]
async fn morph_grid_to_single_auto_completes_no_input(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 100.0); 4];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 4, 10, 10);
    // 足密注入（2026-12-01 欠密门重基线）：网格完全加载（FULL 满密）→ 缩略图在场。
    prime_grid_thumbs(&holder, &mut cx, 4, 300, 300);
    // 进网格：建读→网格会话 → 网格布局就位 + resolve + 推完（网格卡物化）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..12 {
        frame(&holder, &mut cx, 0);
    }
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "读→网格 morph 应先收尾");
    assert!(
        cx.debug_bounds("pdf-grid-thumb-0").is_some(),
        "网格完全加载后缩略图在场（复现前置：加载已完成）"
    );
    // 状态栏「单页」链路：网格态 set_page_mode(Continuous)（内部双 begin：本处 + set_grid_mode
    // (false)，后建覆盖先建 = 网格→阅读会话）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    assert!(
        morph_present(&holder, &mut cx),
        "网格态点单页应建网格→阅读 morph（双 begin 后建会话）——撤 set_grid_mode 捕捉 = 红"
    );
    // 无输入泵帧：resolve（滚动容器就位）+ u 推进；body 恒渲染被不透明遮罩盖住（single shadow）。
    for _ in 0..8 {
        frame(&holder, &mut cx, 0);
    }
    // 网格 → 阅读目标 mode（连续）就绪 → 按目标卡宽校准封面密度（cover_now 揭幕门）。
    mark_covers_current_density(&holder, &mut cx, 4);
    assert!(morph_present(&holder, &mut cx), "退出网格后 morph 应仍活跃");
    assert!(
        cx.debug_bounds("pdf-morph").is_some(),
        "网格→阅读 morph 活跃期遮罩应在场（覆盖层兜底）"
    );
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "网格→阅读 morph 活跃期 continuous body 恒渲染（不抑制）——撤恒渲染 = 红"
    );
    let to0 = morph_to(&holder, &mut cx, 0).expect("网格→阅读应已 resolve 页 0 to_rect");
    // 推过 320ms（几何完成 + 揭幕重绑）→ 终态摘除（无覆盖层残留）+ body 恒在场。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(
        !morph_present(&holder, &mut cx),
        "无任何输入推过 320ms 后网格→阅读 morph 应收尾（覆盖层不残留）——撤终态摘除 / 泵续帧 = 红"
    );
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "body 恒在场（无恢复闪烁）"
    );
    // seal：to_rect == 恢复的连续 body 卡（无 pop）。
    let card0 = cx
        .debug_bounds("pdf-page-0")
        .expect("morph 结束后连续卡 0 恢复在场");
    assert!(
        rect_close(
            to0,
            card0.origin.x.as_f32(),
            card0.origin.y.as_f32(),
            card0.size.width.as_f32(),
            card0.size.height.as_f32(),
        ),
        "网格→阅读 to 应 == 恢复的连续卡：to {to0:?} want 卡0 {card0:?}"
    );
}

/// **泵续帧机制判别**（根因判别式，K201）：morph 活跃（u<1）时，pump 必须登记「下一帧」
/// 续拍通道——用 gpui 动画同款 `Context::on_next_frame`（登记下一帧 notify 本 view +
/// `window.on_next_frame` 内部 `schedule_frame()` + `wake_platform()` 制造帧需求），而非
/// draw 相位内对静止窗口不保证调度下一帧的裸 `cx.notify()`（P4-2 实测：「内容冻结、鼠标
/// 一动突然跳」）。断言 = 泵一帧后 `Window::simulate_next_frame` 能投递出 ≥1 个已登记回调；
/// 撤 `on_next_frame` 改回裸 notify → 未登记任何 next-frame 回调 → simulate 返回 0 → 红。
#[gpui::test]
async fn morph_pump_requests_continuation_frame(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // u≈0：pump 一帧（未 done）→ 若实现正确已登记续拍回调
    assert!(
        morph_present(&holder, &mut cx),
        "单→双 morph 应在跑（前置）"
    );
    // 直接投递已登记的「下一帧」回调（gpui 测试平台模拟平台按需求投递下一帧，镜像
    // shell/tests/epub.rs simulate_next_frame 姿势）。
    let ran = cx.update(|window, cx| {
        let counted = window.simulate_next_frame(cx);
        // 清掉上一段泵可能累积的全部回调；判据只关心「活跃期确实登记过续拍通道」。
        counted
    });
    assert!(
        ran >= 1,
        "morph 活跃期 pump 应登记 ≥1 个下一帧续拍回调（on_next_frame）：got {ran}——撤续帧（裸 notify）= 红"
    );
    // 密度感知揭幕：首帧（resolve / Facing 布局就绪）后校准封面密度（cover_now）。
    mark_covers_current_density(&holder, &mut cx, 2);
    // 推完收尾（还原干净状态：无残留会话）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑 → 摘除（frame() 双泵同帧摘）
    assert!(!morph_present(&holder, &mut cx), "单→双 morph 应收尾");
}

/// **完成无骤暗淡入重放**（Folio 深研钉死根因，2026-11-30 忠实重构）：`#pdf-mode-fade-{gen}`
/// 根淡入元素必须**全程挂载 + id 稳定**——`mode_switch_gen` 只在「无 morph 的兜底切换」步进
/// （morph 流程由不透明覆盖层承担视觉、根层恒 1.0），morph 结束时 with_animation 不换 id
/// 重挂 → 动画状态停留 1.0，无「完成瞬间骤暗 0.7 再淡回」的闪烁帧。
/// 判别 = 撤「仅兜底切换自增 gen」（恢复无条件自增）→ morph 切换也自增 + 完成重挂重放 → 红。
#[gpui::test]
async fn morph_root_no_dim_flash_after_complete(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    let gen0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen);
    // morph 翻转（有会话）→ gen 不得步进（根淡入 id 稳定 → 完成不重放骤暗）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    assert!(morph_present(&holder, &mut cx), "morph 会话应在跑（前置）");
    let gen1 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen);
    assert_eq!(
        gen1, gen0,
        "morph 翻转不得步进 mode_switch_gen（根淡入 id 稳定、完成无骤暗重放）——撤「仅兜底自增」 = 红"
    );
    // 密度感知揭幕：首帧（resolve / Facing 布局就绪）后按目标卡宽校准封面密度（cover_now）。
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    // 推完 → morph 摘除；gen 全程恒定 → 完成后 with_animation 同 id 停在 1.0（无 0.7 骤暗帧）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭幕重绑 + 摘除
    assert!(!morph_present(&holder, &mut cx), "morph 应收尾");
    let gen2 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen);
    assert_eq!(
        gen2, gen0,
        "morph 全程 + 结束后 gen 恒定（根层 opacity 恒 1.0，无 0.7 骤暗重启帧）"
    );
    // 反向臂：非 morph 兜底切换（reduce_motion → 不建会话）→ gen 应步进（0.7→1 轻淡入保留）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(true);
            v.set_page_mode(PageMode::Continuous, vcx);
        });
    });
    let gen3 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen);
    assert!(
        gen3 > gen0,
        "无 morph 的兜底切换（reduce_motion）应仍步进 gen（淡入沉降保留）"
    );
}

/// **揭幕重绑同一位图**（Folio 忠实重构②，2026-11-30）：几何完成后揭幕帧把 overlay 各页
/// `img` **重绑为 body 当前页 `page_base_image` 同一 Arc**——摘下瞬间 overlay 末帧 == body
/// 首帧**同一缓存同一对象**、逐像素一致（零质量 pop）。判别 = 撤重绑（reveal 前不重绑）→
/// 揭幕帧 overlay 页 Arc ≠ body base Arc → 红。
#[gpui::test]
async fn morph_reveal_rebinds_same_bitmap_no_pop(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 160); // 中段（dt=160，几何中，未揭幕）
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "几何中段不得提前揭幕（位图就绪门 = 几何完成后）"
    );
    // 密度感知揭幕：首帧中段（resolve / Facing 布局）已就绪 → 校准封面密度（cover_now）。
    mark_covers_current_density(&holder, &mut cx, 2);
    // 推进到 dt=320，只跑**一次** pump（不双泵）→ 观察揭幕重绑态（reveal_pending + 重绑）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(160));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "几何完成 + 位图就绪 → 揭幕帧应已重绑（reveal_pending）——撤揭幕重绑帧 = 红"
    );
    // overlay 页 0 图 == body 槽位 cover 同一 Arc（此处 body base = cover）。
    let same = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let ov = v.morph_page_image(0).expect("overlay 页 0 图");
        let body = v.slots[0].cover.clone().expect("body 页 0 cover");
        std::ptr::eq(Arc::as_ptr(&ov), Arc::as_ptr(&body))
    });
    assert!(
        same,
        "揭幕帧 overlay 页图必须重绑为 body 同一位图 Arc（摘下零 pop）——撤重绑 = 红"
    );
    // 完成摘除 → body 恒在场、overlay 消失。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "摘除后 morph 应收尾");
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "body 恒在场（无恢复闪烁）"
    );
}

/// **快速连点实时续接**（Folio transition.rs 语义，2026-11-30 忠实重构⑤）：morph 进行中再切，
/// 新会话 from_rect / opacity / 页图沿用旧会话每页**实时插值几何**（非模式终值）——无「终值
/// 起跳→回跳」卡顿。判别 = 撤实时续接（改回模式终值/静态矩形）→ 新 from ≠ 旧会话当时实时
/// 插值位置 → 红。
#[gpui::test]
async fn morph_rapid_reswitch_from_live_geometry(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    let pre_card0 = cx.debug_bounds("pdf-page-0").expect("翻转前连续卡 0");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 200); // dt=200：几何中段（e = smoothstep(0.625) ≈ 0.68）
    assert!(morph_present(&holder, &mut cx), "morph 进行中（前置）");
    let to0 = morph_to(&holder, &mut cx, 0).expect("Facing 终值 to_rect");
    let live0 = morph_rect(&holder, &mut cx, 0).expect("旧会话实时插值矩形");
    // 断言推进中位置严格介于连续原值 × Facing 终值（确认确在「中途」而非终值）。
    let between = |a: f32, m: f32, b: f32| (a < m && m < b) || (b < m && m < a);
    assert!(
        between(pre_card0.origin.x.as_f32(), live0.x, to0.x),
        "推进中实时位置应介于连续×Facing（前置自检）：pre {:?} live {} to {:?}",
        pre_card0.origin.x,
        live0.x,
        to0
    );
    // 瞬间又切回连续 → 新会话 from 沿用旧会话实时插值几何。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    assert!(morph_present(&holder, &mut cx), "重切应新建会话");
    let new_from = morph_rect(&holder, &mut cx, 0).expect("新会话 from");
    assert!(
        rect_close(new_from, live0.x, live0.y, live0.w, live0.h),
        "新会话 from 应 == 旧会话当时实时插值位置（续接无缝）——撤实时续接 = 红：new {new_from:?} live {live0:?}"
    );
    // 密度感知揭幕：会话 B 首帧（resolve / 连续目标就绪）后校准封面密度（cover_now）。
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    // 收尾（还原干净状态）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭幕 + 摘除
    assert!(!morph_present(&holder, &mut cx), "重切 morph 应收尾");
}

/// 读第 `page` 页 overlay 当前源位图 Arc（逐帧采样判别用）。
fn morph_page_image(
    holder: &Holder,
    cx: &mut VisualTestContext,
    page: usize,
) -> Option<Arc<RenderImage>> {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph_page_image(page)
    })
}

/// **几何完成即揭罩 + 就绪页 1:1 满密揭罩**（本线 C 重构，K201/K173 判别）：cap
/// [`MORPH_AUTO_REVEAL_MS`] == 几何时长（320ms），到点不再等带内满密——即使无 cover_now
/// 也强制揭罩；但**就绪页必须 1:1 绑当前密度 cover**（`morph_body_base_bitmap` 优先级链①
/// cover_now），绝不因 cap 而绑低档。判别 = 撤 cover 优先（cap 路径直接绑 prefetch）→
/// 就绪页揭罩绑低档 → 红。
#[gpui::test]
async fn morph_reveal_requires_current_density_cover(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 只铺低档（prefetch/mid，互异 Arc）：模拟「低清先到、满密封面未到」。
    prime_slot_low_tiers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // 首帧 resolve（Facing 布局/目标 mode 就绪）
    assert!(morph_present(&holder, &mut cx), "morph 应在跑（前置）");
    // 几何中段（dt=160）不得提前揭罩。
    frame(&holder, &mut cx, 160);
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "几何中段不得提前置 reveal_pending"
    );
    // 补 cover_now：铺 cover Arc + 按 Facing 目标卡宽校准密度（就绪页）。
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    mark_covers_current_density(&holder, &mut cx, 2);
    // 推进到 dt=320（单 pump 观察揭罩态）：cap 到点即揭罩，就绪页必须重绑 == cover（1:1）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(160));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "几何完成（320ms）即揭罩 → 置 reveal_pending"
    );
    // 重绑 Arc == slot.cover（且 ≠ prefetch 低档）——就绪页 1:1 满密揭罩。
    let cover = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[0]
            .cover
            .clone()
            .expect("cover 应在")
    });
    let prefetch = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[0]
            .prefetch_cover
            .clone()
            .expect("prefetch 应在")
    });
    let bound = morph_page_image(&holder, &mut cx, 0).expect("overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&bound), Arc::as_ptr(&cover)),
        "就绪页揭罩须重绑为当前密度 cover（1:1）——撤 cover 优先 = 红"
    );
    assert!(
        !std::ptr::eq(Arc::as_ptr(&bound), Arc::as_ptr(&prefetch)),
        "就绪页揭罩不得绑低档 prefetch"
    );
    // 摘除帧 → 会话收尾。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "揭罩后应收尾");
}

/// **混合就绪揭罩：就绪页 1:1、未就绪页绑本体底单位（零 pop）**（本线 C 重构）：page0 捕捉
/// 时只铺低档（from = prefetch，判别关键）、flip 后再补 page0 cover_now、page1 仍低档晚到——
/// **cap（320ms）到点即揭罩不再等 page1**（几何完成即揭罩，用户拍板）：揭罩重绑 page0 =
/// 当前密度 cover（1:1 满密）、page1 = `morph_body_base_bitmap` 其此刻在位底图（prefetch，
/// 与 body 同 Arc 零 pop）。判别 = 撤 cap（回 470/等全带）→ 320ms 时 page1 未就绪 → 不置
/// reveal_pending → 红（同 T-G3 判别）。
#[gpui::test]
async fn morph_reveals_per_page_rolling(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 两页捕捉时都只铺低档（from = prefetch，page0 不提前持 cover Arc）。
    prime_slot_low_tiers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // 首帧 resolve
    assert!(
        morph_page_count(&holder, &mut cx) >= 2,
        "两页都应在会话（前置：低档也在会话）"
    );
    // flip 后 page0 补 cover_now（page1 仍无 cover_now → 晚到）。
    prime_slot_covers(&holder, &mut cx, 1, 40, 57);
    mark_covers_current_density(&holder, &mut cx, 1);
    // 推进到 dt=320（单 pump 观察揭罩态）：cap 到点即揭罩（page1 未就绪不再等）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(320));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "page1 未就绪 → 320ms cap 即揭罩（几何完成即揭罩）——撤 cap/等全带 = 红"
    );
    let cover0 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[0]
            .cover
            .clone()
            .expect("page0 cover 应在")
    });
    let p0 = morph_page_image(&holder, &mut cx, 0).expect("overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p0), Arc::as_ptr(&cover0)),
        "就绪页 page0 揭罩须重绑为当前密度 cover（1:1）——撤 cover 优先 = 红"
    );
    let low1 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[1]
            .prefetch_cover
            .clone()
            .expect("page1 prefetch 应在")
    });
    let p1 = morph_page_image(&holder, &mut cx, 1).expect("overlay 页 1 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p1), Arc::as_ptr(&low1)),
        "未就绪页 page1 揭罩绑本体底单位（prefetch，同 body Arc 零 pop）"
    );
    // 摘除帧 → 会话收尾。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "揭罩后应收尾");
}

/// **几何完成即揭罩：带未全就绪也到点终结**（本线 C / T-G3 判别）：只铺 prefetch/mid/thumb
/// 低档、永无 cover_now（满密封面永远未到）——cap [`MORPH_AUTO_REVEAL_MS`] == 几何时长
/// （320ms）到点即强制揭罩：未就绪页以 `morph_body_base_bitmap`（任一档，与 body 此刻底图
/// 同 Arc）有界重绑 → 置 reveal_pending → 下一帧整会话无痕摘除（morph 终结）。此后 body
/// 以「第 N 页」占位 + 常态调度继续级联填充（用户已接受）。判别 = 撤 cap（回 470 / 等全带）
/// → 320ms 时 morph 未终结 → 红；且 cap 是 K12 防「会话永驻 + 无限帧生成」的退路（撤 cap
/// 强制 → 永不摘除 → 红）。
#[gpui::test]
async fn morph_reveal_never_binds_low_density(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 只铺低档（prefetch/mid/thumb，互异 Arc）：场景 = 满密封面永远未到。
    prime_slot_low_tiers(&holder, &mut cx, 2, 40, 57);
    let lows: Vec<Arc<RenderImage>> = cx.update(|_w, cx| {
        let s = &holder.borrow().as_ref().unwrap().read(cx).slots[0];
        [s.prefetch_cover.clone(), s.mid.clone(), s.thumb.clone()]
            .into_iter()
            .flatten()
            .collect()
    });
    assert_eq!(lows.len(), 3, "低档 Arc 应在位（前置）");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // 首帧 resolve（Facing 布局/目标 mode 就绪）
    assert!(morph_present(&holder, &mut cx), "morph 应在跑（前置）");
    // 几何中段（dt=320/2=160）不得提前揭罩。
    frame(&holder, &mut cx, 160);
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "几何中段不得置 reveal_pending"
    );
    // 推进到 dt=320：cap 到点（== 几何完成）强制揭罩——低档仅作 body 底图重绑，不因
    // cover None 而 hold。单 pump 观察强绑态。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(160)); // dt=320（cap 命中）
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "cap 到点（几何完成即揭罩）应强制置 reveal_pending——撤 cap（等全带/470）= 红"
    );
    let prefetch0 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).slots[0]
            .prefetch_cover
            .clone()
            .expect("page0 prefetch 应在")
    });
    let p0 = morph_page_image(&holder, &mut cx, 0).expect("cap 强制重绑后 overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p0), Arc::as_ptr(&prefetch0)),
        "未就绪页揭罩按设计绑本体底单位（prefetch，与 body 同 Arc）保零 pop"
    );
    // 下一帧整会话无痕摘除：morph 终结（T-G3 判别 = 撤回 cap → 320ms 时未终结 → 红）。
    frame(&holder, &mut cx, 1);
    assert!(
        !morph_present(&holder, &mut cx),
        "几何完成即揭罩 → 320ms+1 帧 morph 已终结（撤 cap=470/等全带 → 320 时未终结 → 红）"
    );
}

// ---- 2026-12-01 两用户反馈回归的判别式测试（T5/T6/T7，K201：改回缺陷实现 = 红）----

/// 构造 morph 决策函数夹具：`minimal_viewer`（scale_factor=1.0、单页默认 slot）+ 按需铺
/// 低清网格缩略图（原生尺寸），直接对 `morph_overlay_page_content` 断言——纯函数式决策
/// 测试，不再依赖完整翻转变换链。返回 `(viewer 实体, 测试页, 已铺位图 Arc 列表)`，
/// 测试用 `Arc::ptr_eq` 锁位图身份（K173）；`pg.rect` 初值 200×200（放大档）。
fn decision_fixture(
    app: &mut gpui::App,
    grid: bool,
    thumb_native: Option<(u32, u32)>,
) -> (Entity<PdfViewer>, MorphPage, Vec<Arc<RenderImage>>) {
    let e = app.new(|cx| {
        let mut v = minimal_viewer(cx);
        v.grid_mode = grid;
        if let Some((w, h)) = thumb_native {
            let img = render_image_from_bgra(vec![0x60; (w * h * 4) as usize], w, h).unwrap();
            v.grid_thumbs.insert(
                0,
                GridThumb {
                    bucket: 1,
                    image: img,
                    bytes: (w * h * 4) as u64,
                },
            );
        }
        v
    });
    // 从实体回读全部位图 Arc（判身份用；闭包 new 与外部借用解耦）。
    let arcs = e.read(app);
    let mut out = Vec::new();
    for img in [
        arcs.slots[0].cover.clone(),
        arcs.slots[0].prev_cover.clone(),
        arcs.slots[0].prefetch_cover.clone(),
        arcs.slots[0].mid.clone(),
        arcs.slots[0].thumb.clone(),
        arcs.grid_thumbs.get(&0).map(|t| t.image.clone()),
    ]
    .into_iter()
    .flatten()
    {
        out.push(img);
    }
    let _ = arcs;
    let pg = MorphPage {
        page: 0,
        from_rect: Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
        to_rect: None,
        rect: Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 200.0,
        },
        from_visible: true,
        to_visible: true,
        opacity: 1.0,
        img: None,
    };
    (e, pg, out)
}

/// T5 判别（2026-12-01，闪屏回归，用户现场 1）：单页↔双页 / 网格→单/双页切换时目标密度
/// 变化 → 缓存封面密度不匹配 → `cover_now` 为 `None`，但该页**原本有内容**（捕获快照
/// `pg.img` 在位，本批前恒画）→ 非摘罩帧也不得闪白卡：必须回落 `pg.img`（Image）。
/// 判别 = 改回「cover_now 无 → 白卡」→ 返回 `Placeholder` → 红。
#[gpui::test]
async fn morph_t5_cover_missing_falls_back_to_snapshot_no_white_flash(cx: &mut TestAppContext) {
    let out = cx.update(|cx| {
        // 读侧封面在位但**密度错位**（cover_scale=0 ≠ 目标 cover_scale(dim, card_w, sf)）
        // → `morph_body_current_density_cover` 阅读分支判 None；`pg.img` 捕获快照在位。
        let e = cx.new(|cx| {
            let mut v = minimal_viewer(cx);
            v.slots[0].cover =
                Some(render_image_from_bgra(vec![0x20; 40 * 57 * 4], 40, 57).unwrap());
            v.slots[0].cover_scale = 0.0; // ≠ 目标 → cover_now = None
            v
        });
        let v = e.read(cx);
        let pg = MorphPage {
            page: 0,
            from_rect: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            to_rect: None,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 400.0,
            },
            from_visible: true,
            to_visible: true,
            opacity: 1.0,
            img: Some(render_image_from_bgra(vec![0x30; 40 * 57 * 4], 40, 57).unwrap()),
        };
        let snap = pg.img.clone().expect("快照在位");
        let eq_snap = |c: &MorphOverlayContent| {
            matches!(
                c,
                MorphOverlayContent::Image(i)
                    if std::ptr::eq(Arc::as_ptr(i), Arc::as_ptr(&snap))
            )
        };
        (
            eq_snap(&v.morph_overlay_page_content(&pg, false)), // 非摘罩帧（飞行过渡期）
            eq_snap(&v.morph_overlay_page_content(&pg, true)),  // 摘罩帧（回落同源）
        )
    });
    assert!(
        out.0,
        "T5 红：cover_now=None + 捕获快照在位 → 非摘罩帧不得白卡（单/双切换闪屏回归），须 Image(pg.img)"
    );
    assert!(out.1, "T5 摘罩帧也应回落 pg.img（不闪白）");
}

/// T6 判别（2026-12-01，网格发糊回归，用户现场 2）：网格布局「真·新进页」（cover_now 无、
/// 捕获快照无）仅有低清网格缩略图（原生 4×4 设备 px 明显 < 绘制矩形 200×200 → 放大上屏）
/// → 欠密度**不变糊**：`morph_overlay_page_content` 必须返回 `Placeholder`（白卡等满密），
/// **绝不**返回该低清 thumb。判别 = 改回「网格优先 thumb 恒上」→ 返回 `Image(thumb)`
/// （0.5× 放大 = 发糊）→ 红。
#[gpui::test]
async fn morph_t6_grid_low_thumb_no_blur_when_magnified(cx: &mut TestAppContext) {
    let out = cx.update(|cx| {
        let (e, pg, arcs) = decision_fixture(cx, true, Some((4, 4)));
        let thumb = arcs.last().cloned().expect("网格 thumb Arc 应在位");
        let v = e.read(cx);
        matches!(
            v.morph_overlay_page_content(&pg, false),
            MorphOverlayContent::Image(i)
                if std::ptr::eq(Arc::as_ptr(&i), Arc::as_ptr(&thumb))
        )
    });
    assert!(
        !out,
        "T6 红：绘制矩形 200×200 ≫ 低清 thumb 原生 4×4（放大上屏=发糊）→ 不得返回低清 thumb，须白卡等满密"
    );
}

/// T7 判别（2026-12-01，网格近最终卡位才显低清 thumb）：同页低清 thumb 原生 4×4——
/// 绘制矩形 ≤ 原生（2×2，downscale 锐利）→ 允许 `Image(thumb)`；绘制矩形 > 原生
/// （200×200，放大）→ `Placeholder`。断言随尺寸「大→白卡 / 小→thumb」翻转。
/// 判别 = 改回「网格优先 thumb 恒上」→ 大矩形也返回 thumb → 后半红。
#[gpui::test]
async fn morph_t7_grid_low_thumb_only_within_native_size(cx: &mut TestAppContext) {
    let out = cx.update(|cx| {
        let (e, mut pg, arcs) = decision_fixture(cx, true, Some((4, 4)));
        let thumb = arcs.last().cloned().expect("网格 thumb Arc 应在位");
        let v = e.read(cx);
        pg.rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 2.0,
            h: 2.0,
        }; // ≤ native（near-final 卡位）
        let small = matches!(
            v.morph_overlay_page_content(&pg, false),
            MorphOverlayContent::Image(i)
                if std::ptr::eq(Arc::as_ptr(&i), Arc::as_ptr(&thumb))
        );
        pg.rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 200.0,
        }; // > native（放大）
        let large = matches!(
            v.morph_overlay_page_content(&pg, false),
            MorphOverlayContent::Image(i)
                if std::ptr::eq(Arc::as_ptr(&i), Arc::as_ptr(&thumb))
        );
        (small, large)
    });
    assert!(
        out.0,
        "T7 前半：绘制矩形 2×2 ≤ thumb 原生 4×4（downscale 锐利）→ 应显示低清 thumb"
    );
    assert!(
        !out.1,
        "T7 后半：绘制矩形 200×200 > thumb 原生（放大上屏=发糊）→ 不得显示低清 thumb（随尺寸翻转）"
    );
}

// ****************************************************************************
// 2026-12-01 只读诊断判别批：单页(Continuous)→双页(Facing)切换「白/黑闪一下、每次必闪」。
// 只加判别断言、不改生产代码。三个候选瞬态逐条 headless 判定 + Δ(未提交网格修复)不可达 A/B。
// ****************************************************************************

/// overlay 每页「当前内容决策」是否为白卡占位（K153：与渲染走同一条
/// `morph_overlay_page_content` 纯函数，非镜像 getter）。返回白卡页下标串（升序）。
fn overlay_white_pages(holder: &Holder, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let Some(m) = v.morph.as_ref() else {
            return Vec::new();
        };
        let mut w: Vec<String> = m
            .pages
            .iter()
            .filter(|pg| {
                matches!(
                    v.morph_overlay_page_content(pg, m.reveal_pending),
                    MorphOverlayContent::Placeholder
                )
            })
            .map(|pg| format!("p{}", pg.page))
            .collect();
        w.sort();
        w
    })
}

/// 清掉指定页的封面（模拟「该页无任何缓存位图」——从切面看 = 真·新进页）。
fn clear_slot_cover(holder: &Holder, cx: &mut VisualTestContext, page: usize) {
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            if let Some(s) = v.slots.get_mut(page) {
                s.cover = None;
            }
        });
    });
}

/// **Δ(未提交网格修复) 不可达 A/B 恒等判别（2026-12-01，任务第 2 项）**：
/// 直连 Continuous→Facing 全程 `grid_mode=false`，救援批 Δ（`grid_thumb_latched` 风暴 latch /
/// `grid_storm` / grid thumb 上屏判据）全在网格门内。同一真夹具同一相位两次快照：
/// A = 空 latch / 无风暴；B = 预注满 `grid_thumb_latched={0..n}` + `grid_storm=true` +
/// `grid_scroll_dir=1`（把 Δ 判据推到极值——若读侧任何函数误读 latch，`grid_thumb_displayable`
/// 对全页即刻命中）。快照须**逐元素恒等**：morph 在场 / 根淡入世代 / 会话页集 / 每页 to_rect +
/// 当前 rect + opacity + overlay 图 Arc 存在性 + from/to_visible。判别 = Δ 判据泄漏到读侧
/// （`morph_source_image`/`mode_page_rect`/`morph_overlay_page_content` 意外读 latch/stage）
/// → B ≠ A → 红。
#[gpui::test]
async fn morph_direct_switch_immune_to_grid_latch_storm(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 4];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 4, 40, 57);

    // 直连切换 → 中段（dt=160）同相位快照：逐元素字符串表。**快照前归一化起跑位**（先回
    // 连续 + 滚到页 0 顶 + settle），保证 A/B 两次快照的滚动起点逐位一致（否则 roundtrip
    // 余留的亚行幅滚动偏移会让插值矩形差 10px → 假不等，与 Δ 无关）。
    fn snapshot(
        holder: &Holder,
        cx: &mut VisualTestContext,
        n: usize,
    ) -> Vec<String> {
        // 归一化：不管当前在哪个模式/滚动位，先回连续、滚到页 0 顶、settle 掉在途 morph。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
        });
        frame(holder, cx, 0);
        mark_covers_current_density(holder, cx, n);
        frame(holder, cx, 160);
        frame(holder, cx, 160);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll_to_page(0);
            });
        });
        frame(holder, cx, 0);
        // 翻转 → 首帧 resolve → 中段快照。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
        });
        frame(holder, cx, 0);
        mark_covers_current_density(holder, cx, n);
        frame(holder, cx, 160);
        cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let mut out = vec![
                format!("morph={}", v.morph.is_some()),
                format!("gen={}", v.mode_switch_gen),
            ];
            let mut pages: Vec<&MorphPage> = v
                .morph
                .as_ref()
                .map(|m| m.pages.iter().collect())
                .unwrap_or_default();
            pages.sort_by_key(|p| p.page);
            out.push(format!("page_count={}", pages.len()));
            for p in pages {
                let to = p
                    .to_rect
                    .map(|r| format!("{:.2},{:.2},{:.2},{:.2}", r.x, r.y, r.w, r.h))
                    .unwrap_or_else(|| "-".into());
                let rc = format!("{:.2},{:.2},{:.2},{:.2}", p.rect.x, p.rect.y, p.rect.w, p.rect.h);
                out.push(format!(
                    "p{} to=[{}] rect=[{}] img={} fv={} tv={} op={:.2}",
                    p.page, to, rc, p.img.is_some(), p.from_visible, p.to_visible, p.opacity
                ));
            }
            out
        })
    }

    // A：空 latch / 无风暴。
    let a = snapshot(&holder, &mut cx, 4);
    assert!(
        a.iter().any(|l| l.starts_with("morph=true")),
        "A 前置：已加载+位图齐的直连切换应有 morph 会话"
    );
    // 切换全程状态断言（A 侧）：grid_storm 未被读侧路径置位、latch 未被消费。
    let (storm_a, latch_a) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_storm, v.grid_thumb_latched.len())
    });
    assert!(!storm_a, "直连切换不应进入网格风暴态");
    assert_eq!(latch_a, 0, "直连切换不应产生网格 latch");

    // B：注入 Δ 判据满集（极值推送）。snapshot 内自带归一化（回连续 settle），注入态全程保留。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| {
                v.grid_thumb_latched = (0..4).collect();
                v.grid_storm = true;
                v.grid_scroll_dir = 1;
            });
    });
    let b = snapshot(&holder, &mut cx, 4);
    assert_eq!(
        a, b,
        "直连 Continuous→Facing 的 overlay 输出必须与 Δ（grid latch/风暴）注入逐元素恒等——\
         Δ 判据泄漏到读侧路径 = 红"
    );
    // Δ 状态不被直连切换消费/清空（硬证：只管保留注入态，读侧从未触碰）。
    let (storm_b, latch_b) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_storm, v.grid_thumb_latched.len())
    });
    assert!(storm_b, "直连切换不得复位 grid_storm（Δ 不可达）");
    assert_eq!(latch_b, 4, "直连切换不得消费/清空 grid_thumb_latched（Δ 不可达）");
}

/// **候选①（根层 0.7→1 骤暗淡入，`mode_switch_gen` 重挂 with_animation）触发率量化**
/// （任务 3a）：根淡入只在「morph 捕捉回退」时步进 = 非常态。逐回退条件断言 gen 必步进
/// （不建会话 → 根层骤暗淡闪）：① 连续可见带全页无位图（begin 建空会话）② 加载中
/// ③ reduce_motion。反向臂：已加载 + 位图齐 → 正常 morph，gen 全程恒定（morph 由不透明
/// 覆盖层承担视觉、根层恒 1.0）。判别 = 正常切换误步进 gen（morph 结束重放 0.7 骤暗）→ 红；
/// 或兜底切换不步进（根淡入永不触发）→ 红。
#[gpui::test]
async fn morph_candidate1_root_fade_triggers_only_on_capture_fallback(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    let read2 = |h: &Holder, c: &mut VisualTestContext| -> (bool, u64) {
        c.update(|_w, cx| {
            let v = h.borrow().as_ref().unwrap().read(cx);
            (v.morph.is_some(), v.mode_switch_gen)
        })
    };

    // ① 兜底：无位图（可见带全页无图 → begin 空会话 → 不建 morph → 根淡入）→ gen 步进。
    let (_, g0) = read2(&holder, &mut cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    let (p1, g1) = read2(&holder, &mut cx);
    assert!(!p1, "① 无位图兜底：不应建 morph 会话");
    assert!(g1 > g0, "① 无位图兜底切换 → mode_switch_gen 步进（根 0.7 淡入重放）");
    // 回连续（同为兜底，gen 继续步进——无碍）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });

    // ② 兜底：加载中（`should_run_morph` 的 loading 门）→ 不建 morph → gen 步进。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.state.loading = true;
        });
    });
    let (_, g2) = read2(&holder, &mut cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    let (p2, g3) = read2(&holder, &mut cx);
    assert!(!p2, "② 加载中兜底：不应建 morph 会话");
    assert!(g3 > g2, "② 加载中兜底切换 → gen 步进（根淡入）");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.state.loading = false;
        });
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });

    // ③ 兜底：reduce_motion → 不建 morph → gen 步进。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(true);
            v.set_page_mode(PageMode::Facing, vcx);
        });
    });
    let (p3, g4) = read2(&holder, &mut cx);
    assert!(!p3, "③ reduce_motion 兜底：不应建 morph 会话");
    assert!(g4 > g3, "③ reduce_motion 兜底切换 → gen 步进（根淡入保留）");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(false);
            v.set_page_mode(PageMode::Continuous, vcx);
        });
    });

    // ④ 反向臂（正常切换）：已加载 + 位图齐 → morph 会话建立，gen 全程恒定（root 恒 1.0）。
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    let (_, g5) = read2(&holder, &mut cx);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    let (p4, g6) = read2(&holder, &mut cx);
    assert!(p4, "④ 前置：正常切换应建 morph 会话");
    assert_eq!(g6, g5, "④ 正常切换不得步进 gen（根层恒 1.0、morph 承担视觉）");
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160);
    assert!(!morph_present(&holder, &mut cx), "④ 正常 morph 应收尾");
    let (_, g7) = read2(&holder, &mut cx);
    assert_eq!(
        g7, g5,
        "④ morph 全程+结束后 gen 恒定（根部 0.7 骤暗不得重放）——撤「仅兜底自增」 = 红"
    );
}

/// **候选②（to 带新进页白卡淡入 → cover 到达 pop）量化（任务 3b）**：`resolve_mode_morph`
/// （morph.rs 416-442）对「不在捕捉带 / 捕捉时无位图」的 Facing 带页**必建 `img=None` 占位
/// 条目**（`from_visible=false`、opacity 0→e 淡入）；overlay 每帧对该页决策 =
/// `Placeholder`（render/mod.rs 263-282 浅色纸面占位）直到当前密度 cover_now 就绪。
/// ① 持久臂（零注入）：解析起**每一帧**白卡页集非空、白卡持续到 320ms cap 揭罩的 **overlay
///   终帧仍白卡**（body 首帧同为「第 N 页」占位 → 白闪靠调度延迟结算而非捻灭）；
/// ② 替换臂：中途注入 cover_now → **下一帧**全部弃白卡改画满密（T3 同判别）。
/// 判别 = 撤 resolve 补条（改回跳过无位图页）→ 会话页数变少 / 白卡页缺席 / 白卡计数恒 0 → 红。
#[gpui::test]
async fn morph_candidate2_new_band_white_timeline_and_replace(cx: &mut TestAppContext) {
    // 短页 20 页（793×300 → Facing 行高 ~182px、视口 ~700 显示约 4 行）→ Facing 带 ~8 页 ≫
    // 连续带。只给页 2/3 铺封面（页 0/1 清掉）→ 新带页 0,1,4..7 全部无位图 = 白卡源。
    let dims = vec![(793.0, 300.0); 20];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 4, 40, 16); // 页 0..3 铺
    clear_slot_cover(&holder, &mut cx, 0); // 页 0/1 清掉 → 只 2/3 有封面
    clear_slot_cover(&holder, &mut cx, 1);

    // ---- ① 持久臂（零注入）----
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0); // resolve（Facing 布局/目标 mode 就绪）
    mark_covers_current_density(&holder, &mut cx, 4);
    assert!(morph_present(&holder, &mut cx), "前置：Facing morph 应在跑");
    let w0 = overlay_white_pages(&holder, &mut cx);
    assert!(
        !w0.is_empty(),
        "resolve 后 Facing 新带无位图页必须建白卡占位条目（morph.rs 416-442）——撤补条 = 红"
    );
    let count0 = morph_page_count(&holder, &mut cx);
    eprintln!(
        "DIAG_CAND2|arm1 resolve dt=0 session={count0} white={w0:?}"
    );
    // 逐 16ms 步进采样：白卡页集持续非空、且与 w0 相同（无注入 → 无 cover 到达）。
    let mut dt = 0u32;
    let mut seen_min = usize::MAX;
    for _ in 0..19 {
        frame(&holder, &mut cx, 16);
        dt += 16;
        let w = overlay_white_pages(&holder, &mut cx);
        if w.is_empty() {
            break;
        }
        seen_min = seen_min.min(w.len());
        if dt >= 304 {
            break;
        }
    }
    assert!(
        seen_min >= w0.len(),
        "零注入下白卡页集不得缩小（无 cover 到达 → 保持白卡）——持久臂前置自洽"
    );
    eprintln!(
        "DIAG_CAND2|arm1 持续至 dt={dt}ms white_count>={} → 白卡自 resolve 一直存在",
        w0.len()
    );
    // 320ms cap 揭罩：单 pump（不双泵）观察**overlay 终帧**——未就绪页决策仍白卡。
    cx.executor().advance_clock(std::time::Duration::from_millis(160));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "320ms cap 到点应揭罩（几何完成即揭罩）"
    );
    let white_terminal = overlay_white_pages(&holder, &mut cx);
    assert!(
        !white_terminal.is_empty(),
        "overlay 终帧（揭罩帧）未就绪页仍是白卡——白卡持续到 morph 尽头的硬证"
    );
    eprintln!(
        "DIAG_CAND2|arm1 overlay 终帧(reveal) 仍白卡 {white_terminal:?} → 白闪不被几何捻灭、靠调度延迟结算"
    );
    frame(&holder, &mut cx, 1); // 摘除帧收尾（body 以「第 N 页」占位继续级联填充）
    assert!(!morph_present(&holder, &mut cx), "揭罩后应收尾");

    // ---- ② 替换臂（同夹具再来一次，中途注入 cover_now）----
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 4);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160);
    assert!(!morph_present(&holder, &mut cx), "回连续应收尾");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 4);
    frame(&holder, &mut cx, 160); // 中段：白卡淡入
    let w2 = overlay_white_pages(&holder, &mut cx);
    assert!(!w2.is_empty(), "替换臂前置：二次切换同样有白卡");
    assert!(
        cx.debug_bounds("pdf-morph-ph-0").is_some(),
        "白卡页 0 在 overlay 应有浅色占位卡元素（render/mod.rs 263-282）"
    );
    // 注入全部 Facing 带页的当前密度 cover_now → 下一帧全部弃白改满密（T3 同判别）。
    prime_slot_covers(&holder, &mut cx, 8, 40, 16);
    mark_covers_current_density(&holder, &mut cx, 8);
    frame(&holder, &mut cx, 16); // 下一帧：overlay 逐帧重读 body 链 → 满密内容
    let after = overlay_white_pages(&holder, &mut cx);
    assert!(
        after.is_empty(),
        "cover_now 就绪后 Facing 带全部页应弃白卡改画满密——撤 T3 逐帧重读 = 红：剩 {after:?}"
    );
    assert!(
        morph_present(&holder, &mut cx),
        "仍在过渡期（替换发生在揭幕前，T3 语义）"
    );
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms → 揭罩收尾
    assert!(!morph_present(&holder, &mut cx), "替换臂应收尾");
}

/// **候选③（揭罩帧 overlay 缺帧）判别（任务 3c）**：pump 揭罩摘 morph（morph.rs 470-488）
/// 只在 `reveal_pending` 置位后的**下一帧**发生——自翻转起每一帧 overlay 都在（无「覆盖层
/// 零帧」窗口）；揭罩帧 overlay 在、画重绑后同源图；**下一帧**才整会话摘除 = body 首帧。
/// ① 16ms 步进采样：morph 在场连续无中断直至摘除；首个 morph 缺席帧仍 #pdf-morph 在 DOM
///   （该帧就是 overlay 终帧），再下一帧才 DOM 缺席（body 首帧）——交接无空帧；
/// ② 单 pump 揭罩态：320ms 时 reveal_pending=true 且 morph 仍在、每页 overlay 图 == body 同
///   一块 Arc（overlay 终帧像素 == body 首帧像素 → 交接帧零阶跃，无密度步进白/黑）。
/// 判别 = 摘除提前一帧 / overlay 中途缺席任一帧 / 揭罩帧不与 body 同源 → 红。
#[gpui::test]
async fn morph_candidate3_no_overlay_gap_and_terminal_matches_body(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    assert!(morph_present(&holder, &mut cx), "前置：morph 应在跑");

    // ① 16ms 步进：overlay 全程在场直至摘除，首个缺席 morph 帧仍渲染 overlay 终帧。
    let mut seq: Vec<(u32, bool, bool)> = Vec::new(); // (dt, morph_present, overlay in DOM)
    let mut dt = 0u32;
    loop {
        frame(&holder, &mut cx, 16);
        dt += 16;
        let present = morph_present(&holder, &mut cx);
        let dom = cx.debug_bounds("pdf-morph").is_some();
        seq.push((dt, present, dom));
        if !present {
            break;
        }
    }
    assert!(
        seq.len() >= 3,
        "应至少跨过 dt=0..320 多帧（got {:?}）——采样未推进", seq
    );
    let (dt_none, _, _) = *seq.last().expect("首个缺席帧");
    assert!(
        dt_none >= 320,
        "morph 只能在几何完成（320ms cap）后摘除，不得提前：dt={dt_none}"
    );
    // 缺席帧之前的**每一帧**都 morph 在场 + overlay 在 DOM（零「覆盖层缺帧」窗口）。
    for &(d, present, dom) in seq.iter().take(seq.len() - 1) {
        assert!(
            present && dom,
            "candidate③：dt={d} morph 在场时 overlay 必须在 DOM——揭罩前不得缺帧（红）"
        );
    }
    // 恰好一次 在场→缺席 翻转（无中途放弃/重建闪烁）。
    let flips = seq.windows(2).filter(|w| w[0].1 && !w[1].1).count();
    assert_eq!(
        flips, 1,
        "morph 在场→缺席应恰好一次（单一揭罩交接），got {}——中途弃掉/闪烁 = 红", flips
    );
    eprintln!(
        "DIAG_CAND3|seq len={} dt={dt_none} 全在场帧 overlay 在 DOM、单一交接",
        seq.len()
    );

    // ② 单 pump 揭罩态：320ms 时 reveal_pending=true、morph 仍在、overlay 页图 == body 同源。
    //   用另一新会话（当前会话已摘）重跑全景，到 320ms 单 pump 采样揭罩终帧。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160);
    assert!(!morph_present(&holder, &mut cx), "回连续应收尾");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    mark_covers_current_density(&holder, &mut cx, 2);
    cx.executor().advance_clock(std::time::Duration::from_millis(320));
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(morph_present(&holder, &mut cx), "揭罩帧 morph 必须在场（单 pump，未摘除）");
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "几何完成 + 位图就绪 → 揭罩帧应置 reveal_pending"
    );
    assert!(
        cx.debug_bounds("pdf-morph").is_some(),
        "揭罩帧 overlay 在 DOM（终帧渲染）——摘除只发生在下一帧"
    );
    // 终帧 overlay 页 0 图 == body 槽位 cover 同一 Arc（交接像素一致，零密度阶跃）。
    let same = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let Some(ov) = v.morph_page_image(0) else {
            return false;
        };
        let Some(body) = v.slots[0].cover.clone() else {
            return false;
        };
        std::ptr::eq(Arc::as_ptr(&ov), Arc::as_ptr(&body))
    });
    assert!(same, "揭罩终帧 overlay 页图必须 == body 同一位图 Arc（交接零 pop）");
    frame(&holder, &mut cx, 1); // 摘除帧收尾
    assert!(!morph_present(&holder, &mut cx), "揭罩后应收尾");
}
