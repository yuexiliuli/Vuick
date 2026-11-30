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
    prime_grid_thumbs(&holder, &mut cx, 4, 10, 10);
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

/// **网格揭示 cover 回退**（评审 B-D，行为判别式）：读→网格时**未预铺网格缩略图**，揭示位图
/// 必须回退读侧槽位 cover 链（`morph_body_current_density_cover` 网格分支 grid_thumbs 缺失 →
/// cover/mid/prefetch/thumb，与 `build_grid_cards` 批G1 跨模式底图复用同口径）→ `morph_reveal_ready`
/// 立即满足 → **320ms 即揭幕**（无 470ms hold 暗谷）。判别 = 撤 cover 回退（网格分支仅读
/// grid_thumbs）→ ready 恒 false → 320ms 时 morph 仍在 hold → 红。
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
    // 推进到 320ms：缩略图缺失但 cover 在位 → 揭示位图回退 cover → 揭幕即完成（无 470 hold）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // 累计 320ms：几何完成 + 揭幕重绑（cover 同源）→ 摘除
    assert!(
        !morph_present(&holder, &mut cx),
        "网格缩略图未预铺时须以 cover 回退于 320ms 揭幕（无 470ms 暗谷 hold）——撤 cover 回退 = 红"
    );
}

/// 网格 contain 放置的判别：非方正位图在格盒内 letterbox（宽度尽量填满 / 高度按纵横比），
/// `to_rect.h` < 格盒高；与独立 `contain_rect` 演算一致（撤 contain=整格盒 → 红）。
#[gpui::test]
async fn morph_grid_contain_letterboxes_non_square(cx: &mut TestAppContext) {
    let dims = vec![(100.0, 100.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 阅读图 60×20（宽幅）→ 网格内向 to 的 contain：宽填满格盒、高按纵横比 1/3 居中。
    prime_slot_covers(&holder, &mut cx, 2, 60, 20);
    prime_grid_thumbs(&holder, &mut cx, 2, 60, 20);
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
    let to0 = morph_to(&holder, &mut cx, 0).expect("网格 to_rect");
    // 独立演算：cell_rect（grid_layout 纯几何）+ contain_rect((0,0,cell_w,cell_h), 60, 20)。
    let (expected_x, expected_y, expected_w, expected_h) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vw = f32::from(v.grid_scroll.bounds().size.width);
        let layout = grid_layout(
            &[(100.0, 100.0); 2],
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        let (x, y, w, h) = layout.cell_rect(0).expect("格盒 0");
        let (rx, ry, rw, rh) = crate::pdf::layout::contain_rect((0.0, 0.0, w, h), 60.0, 20.0);
        // 网格卡 `border_1()`：内容盒原点 = 格盒原点 + 1px 边框（与 `mode_page_rect` 同口径）。
        const GRID_CARD_BORDER: f32 = 1.0;
        (
            x + GRID_CARD_BORDER + rx + f32::from(v.grid_scroll.offset().x),
            GRID_TOOLBAR_H + y + GRID_CARD_BORDER + ry + f32::from(v.grid_scroll.offset().y),
            rw,
            rh,
        )
    });
    assert!(
        rect_close(to0, expected_x, expected_y, expected_w, expected_h),
        "网格 to 应为 contain 放置（letterbox）：got {to0:?} want 演算 ({expected_x},{expected_y},{expected_w},{expected_h})——撤 contain=整格盒 = 红"
    );
    // 判别：宽幅位图 → 高度等比压缩（< 格盒高 ≈100）。
    assert!(
        to0.h < 100.0 - 1.0 && (to0.h - expected_h).abs() < 1.0,
        "宽幅位图 contain 高应 < 格盒高（letterbox 判别）：got h={} expected_h={expected_h}",
        to0.h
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
    prime_grid_thumbs(&holder, &mut cx, 6, 10, 10);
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
    prime_grid_thumbs(&holder, &mut cx, 60, 10, 14);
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

/// 缺位图页跳过 + 空文档回退（fallback 淡入）。
#[gpui::test]
async fn morph_missing_bitmap_skips_and_empty_doc_falls_back(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 3];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 只给页 0 注入位图 → 页 1/2 缺图 → 会话只含页 0。
    prime_slot_covers(&holder, &mut cx, 1, 40, 57);
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    frame(&holder, &mut cx, 0);
    let count = morph_page_count(&holder, &mut cx);
    assert!(
        count >= 1 && morph_rect(&holder, &mut cx, 0).is_some(),
        "有图页应进入会话（缺图页跳过），页数 {count}"
    );
    assert!(
        morph_rect(&holder, &mut cx, 1).is_none() && morph_rect(&holder, &mut cx, 2).is_none(),
        "缺位图页 1/2 应被跳过（不在会话）——撤跳过 = 红"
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
    prime_grid_thumbs(&holder, &mut cx, 6, 10, 10);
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
    prime_grid_thumbs(&holder, &mut cx, 4, 10, 10);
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
    assert!(morph_present(&holder, &mut cx), "单→双 morph 应在跑（前置）");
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
    let gen0 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen
    });
    // morph 翻转（有会话）→ gen 不得步进（根淡入 id 稳定 → 完成不重放骤暗）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    assert!(morph_present(&holder, &mut cx), "morph 会话应在跑（前置）");
    let gen1 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen
    });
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
    let gen2 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen
    });
    assert_eq!(
        gen2, gen0,
        "morph 全程 + 结束后 gen 恒定（根层 opacity 恒 1.0，无 0.7 骤暗重启帧）"
    );
    // 反向臂：非 morph 兜底切换（reduce_motion → 不建会话）→ gen 应步进（0.7→1 轻淡入保留）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| {
                vcx.set_reduce_motion(true);
                v.set_page_mode(PageMode::Continuous, vcx);
            });
    });
    let gen3 = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().read(cx).mode_switch_gen
    });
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
fn morph_page_image(holder: &Holder, cx: &mut VisualTestContext, page: usize) -> Option<Arc<RenderImage>> {
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .morph_page_image(page)
    })
}

/// **密度感知揭幕门：无 cover_now 必须 HOLD、补上则重绑摘除**（K201/K173 判别，2026-11-30）：
/// 只铺 prefetch/mid 低档（无当前密度 cover）→ 320ms 几何完成仍 HOLD（morph 不摘除——
/// 揭幕绝不绑低档，否则切双页后发糊）；补 cover_now（按目标卡宽校准）→ 下一帧逐页重绑
/// == slot.cover 并置 reveal_pending → 摘除。判别 = 撤密度感知门（回旧 any-tier 揭幕）→
/// 320ms 直接绑 prefetch 摘除 → 本测试在 320ms 断言 morph 仍 HOLD → 红。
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
    // 推到几何完成 320ms（双泵两帧）：无 cover_now → 密度感知门 HOLD（不绑低档、不摘除）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160);
    assert!(
        morph_present(&holder, &mut cx),
        "无当前密度 cover → 320ms 应仍 HOLD（不得绑低档摘除）——撤密度感知门 = 红"
    );
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "无当前密度 cover → 不得置 reveal_pending"
    );
    // 补 cover_now：铺 cover Arc + 按 Facing 目标卡宽校准密度 → 下一帧逐页重绑 == cover。
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    mark_covers_current_density(&holder, &mut cx, 2);
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "补 cover_now 后应逐页重绑并置 reveal_pending"
    );
    // 重绑 Arc == slot.cover（且 ≠ prefetch 低档）。
    let cover = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[0]
            .cover
            .clone()
            .expect("cover 应在")
    });
    let prefetch = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[0]
            .prefetch_cover
            .clone()
            .expect("prefetch 应在")
    });
    let bound = morph_page_image(&holder, &mut cx, 0).expect("overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&bound), Arc::as_ptr(&cover)),
        "重绑应为当前密度 cover（补 cover_now 后）——重绑 Arc ≠ cover = 红"
    );
    assert!(
        !std::ptr::eq(Arc::as_ptr(&bound), Arc::as_ptr(&prefetch)),
        "重绑 Arc ≠ prefetch（绝不绑低档）"
    );
    // 摘除帧 → 会话收尾。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "补 cover_now 后应收尾");
}

/// **逐页滚动揭幕**（2026-11-30 密度感知重构，评审反假绿补强）：page0 捕捉时**只铺低档**
/// （from 图 = prefetch，非 cover——防「捕捉即 == cover」伪重合），flip 后再补 page0
/// cover_now、page1 仍低档晚到——320ms 几何完成时 page0 已被**本帧单独重绑**（overlay 页图
/// == 新 cover Arc）而 morph 仍在（page1 未就绪未重绑）；page1 cover_now 到位后下一帧全部
/// 重绑 → 置 reveal_pending → 摘除。判别 = 撤滚动（回旧整批门：任一页未就绪则不重绑任何
/// 页）→ page0 停留低档 from（≠ cover0）且不重绑 → 红。
#[gpui::test]
async fn morph_reveals_per_page_rolling(cx: &mut TestAppContext) {
    let dims = vec![(793.0, 1123.0); 2];
    let (holder, mut cx) = open_paged_host_pages(cx, dims);
    // 两页捕捉时都只铺低档（from = prefetch，page0 不提前持 cover Arc——判别关键）。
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
    // flip 后 page0 补 cover_now（page1 仍无 cover_now → 晚到）：整批门下此页停留低档 from。
    prime_slot_covers(&holder, &mut cx, 1, 40, 57);
    mark_covers_current_density(&holder, &mut cx, 1);
    // 推到几何完成 320ms（双泵两帧）：page0 提前重绑、page1 未重绑、morph 仍在。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160);
    assert!(
        morph_present(&holder, &mut cx),
        "page1 未就绪 → 320ms 应仍在跑（逐页滚动）——撤密度感知 = 红"
    );
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "page1 未重绑 → 不得置 reveal_pending"
    );
    let cover0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[0]
            .cover
            .clone()
            .expect("page0 cover 应在")
    });
    let p0 = morph_page_image(&holder, &mut cx, 0).expect("overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p0), Arc::as_ptr(&cover0)),
        "page0 应已提前重绑为当前密度 cover（逐页滚动，捕捉低档 from 已被重绑覆盖）——撤滚动（回整批门）= 红"
    );
    let low1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[1]
            .prefetch_cover
            .clone()
            .expect("page1 prefetch 应在")
    });
    let p1 = morph_page_image(&holder, &mut cx, 1).expect("overlay 页 1 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p1), Arc::as_ptr(&low1)),
        "page1 未就绪 → 保持 from 图（未重绑）——撤逐页滚动 = 红"
    );
    // page1 cover_now 于 ~360ms 到位 → 下一帧全部重绑 + 置 reveal_pending。
    prime_slot_covers(&holder, &mut cx, 2, 40, 57);
    mark_covers_current_density(&holder, &mut cx, 2);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(40)); // dt=360
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "page1 就绪后应全部重绑并置 reveal_pending"
    );
    let cover1 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[1]
            .cover
            .clone()
            .expect("page1 cover 应在")
    });
    let p1b = morph_page_image(&holder, &mut cx, 1).expect("overlay 页 1 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p1b), Arc::as_ptr(&cover1)),
        "page1 就绪后应重绑为当前密度 cover"
    );
    // 摘除帧 → 会话收尾。
    frame(&holder, &mut cx, 1);
    assert!(!morph_present(&holder, &mut cx), "360ms 后应摘除");
}

/// **密度感知揭幕：cap 前窗口不绑低档 + cap 追尾有界兜底**（2026-11-30 评审反假绿补强，
/// K173：让低绑路径真正被走到）。
/// 场景 = 只铺 prefetch/mid/thumb 低档、永无 cover_now（满密封面永远未到），逐帧采样
/// overlay 页图：
/// - **cap 前窗口 [320, 470) 不绑低**：几何完成后揭幕门不得以「任一低档在位」判就绪 →
///   320/400ms 两采样点 morph 仍 HOLD、不置 reveal_pending——揭幕绝不把低档当就绪摘下
///   （切双页发糊根因）。判别 = 撤密度感知门（回旧 any-tier：任一档就绪即绑低摘除）→
///   320ms 即被低档摘除 → 红。
/// - **cap（470ms）追尾兜底正测（cap 语义的解）**：仍无 cover → 超上限后 cap 按设计**强制
///   绑低档（body 此刻底图 = prefetch）并有界摘除**（宁瞬时低清也保零 pop + 覆盖层不卡死
///   ——K12 无穷帧违例的退路）；判别 = 撤 cap 强制 → 永不置 reveal_pending、morph 永驻 → 红。
/// 注：测试名「never binds low」的范围 = cap 前窗口（正常揭幕路径绝不绑低）；cap 自身按
/// 设计允许绑低，由本测试第二段显式覆盖并命名为有界兜底（消除名×语义张力）。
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
    // **cap 前窗口 [320, 470) 不绑低**：几何完成后密度感知门 HOLD（不绑低、不摘除）。
    frame(&holder, &mut cx, 160);
    frame(&holder, &mut cx, 160); // dt=320（几何完成）
    assert!(
        morph_present(&holder, &mut cx),
        "cap 前窗口（320ms）无 cover_now → 应仍 HOLD（绝不绑低摘除）——撤密度感知门 = 红"
    );
    assert!(
        !morph_reveal_pending(&holder, &mut cx),
        "cap 前窗口不得置 reveal_pending"
    );
    frame(&holder, &mut cx, 80); // dt=400（仍在 cap 前）
    assert!(
        morph_present(&holder, &mut cx) && !morph_reveal_pending(&holder, &mut cx),
        "cap 前窗口（400ms）仍应 HOLD（不绑低、不提前摘除）——撤密度感知门 = 红"
    );
    // **cap 追尾兜底正测**：仍无 cover → 超 470ms 上限 → cap 强制绑低档 + 置 reveal_pending
    //（有界退路）。单 pump 观察强绑态。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(70)); // dt=470（cap 命中）
    cx.update(|window, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.pump_mode_morph(window, vcx));
    });
    assert!(
        morph_reveal_pending(&holder, &mut cx),
        "cap 追尾上限应强制置 reveal_pending（有界退路）——撤 cap 强制 = 红"
    );
    let prefetch0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .slots[0]
            .prefetch_cover
            .clone()
            .expect("page0 prefetch 应在")
    });
    let p0 = morph_page_image(&holder, &mut cx, 0).expect("cap 强制重绑后 overlay 页 0 图");
    assert!(
        std::ptr::eq(Arc::as_ptr(&p0), Arc::as_ptr(&prefetch0)),
        "cap 兜底按设计绑低档（prefetch，body 此刻底图）保零 pop——有界退路"
    );
    // 摘除帧 → 会话收尾（覆盖层不卡死）。
    frame(&holder, &mut cx, 1);
    assert!(
        !morph_present(&holder, &mut cx),
        "cap 强制绑低后应收尾（覆盖层不卡死）——撤 cap 强制 = 红"
    );
}

