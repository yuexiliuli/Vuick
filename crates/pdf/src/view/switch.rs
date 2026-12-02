//! PDF 阅读器子模块：模式切换**三态统一滑动过渡（slide）覆盖层**（Path-K，2026-12-02）。
//!
//! 背景：morph 整族退役后，Continuous↔Facing 切换若纯直切，to 带**新进页**在目标密度封面
//! 未就绪前会落「纸白占位」15–70ms（真机采帧实证）——用户点名要消灭的白卡原样保留。
//! Path-K 把三态（Continuous / Facing / Grid）的统一切换做成
//! `capture(旧态) → flip(page_mode/grid_mode) → slide(矩形插值 → 摘罩)`：
//! - **捕捉 [`Self::capture_switch_overlay`]**（翻转前）：阅读/阅读·网格翻转按当前（旧）视图
//!   可见带取页；**进网格（Folio 真机制）捕捉全部文档页**——每页 `from-rect = switch_page_rect(
//!   旧阅读模式,p)`（任意页可算，不要求可见）、img = 读侧活底图（宁糊不白：任何档有图即画，
//!   仅当任何档都无图才回落 [`render::placeholder_paper_bg`]，与 body 占位同源同色，**非**白卡）。
//!   阅读/退网格带捕捉保留中断续跑：旧 overlay 共享页 `from-rect = old.cur`。
//! - **泵 [`Self::pump_switch_overlay]****（`ensure_window` 顶部）：每帧按
//!   `t = (now−started)/SLIDE`、`s = smoothstep(t)` 插值：每页 `to = live_switch_page_rect(新态,p)`
//!   （进网格 = 网格格 + entry 前瞻锚口径；新布局未装配回退 from）、`cur = mix(from,to,s)`、
//!   `img = switch_live_base(新态,p).or(img)` **原位升级**。**Folio 透明度**：进网格每页
//!   `from_opacity = from-rect ∩ 阅读视口 ? 1 : 0`，`alpha = from_opacity + (1−from_opacity)·s`
//!   —— 当前浏览页（from 在视口）从阅读位**可见缩小**到格、其它页从 0 **淡入**并滑向各自
//!   格位，全部 t=1 同时归位（Folio transition.rs 逐行）；阅读态 / 退网格 alpha 恒 1（现状）。
//!   滑动到位（`progress ≥ 1`）且（目标带**就绪早退** ∨ [`SWITCH_UNVEIL_MS`] 静候到点）才摘罩。
//! - **A3**：续拍段把「新带可算且在册外」的页以新模式几何 + 新态活底图 merge 进 overlay
//!   （宁糊不白）——**进网格不跑**（全页 capture 已含），仅阅读态翻转 / 退网格保留。
//! - **B5 网格几何**：`switch_visible_band(Grid)` 与 `switch_page_rect(Grid,p)` **同源**：
//!   `grid_band_offset_with`（entry 待消费时二者都用前瞻锚 `grid_entry_scroll_off`，首帧=次帧同几何
//!   防跳；K153 口径一致）；`switch_page_rect(Grid,p)` = `cell_rect(p)` + y 加 [`GRID_TOOLBAR_H`] −
//!   滚动偏移。
//! - **渲染裁剪**：只画 `cur ∩ 视口` 的页（全页进网格时视口外页不绘，K39/性能）；视口外页
//!   `alpha` 淡入到格位，进入视口才上屏。
//! - **B6 网格缓存保留（P1）**：退出网格**不**清 `grid_thumbs`（`compact_grid_cache` 只按
//!   退出可视带 ±行 + 字节预算收窄）——重入直接命中缓存零重派（Folio 网格 LRU 保留）。
//! - **门**：`reduce_motion` / 未加载 / 滚动容器未布局 → 不建会话（直切）。
//! - **K224**：本线无 root 淡入（`mode_switch_gen` 与 `with_animation` 整族退役），
//!   覆盖层 id 全程稳定、不随模式切换步进 → 无「重挂同 id 的 AnimationElement 重启骤暗」。
//! - **取消/释放**：`apply_loaded`（重载）与 `release`（关闭）清空覆盖层（其图来自将被
//!   drain 的槽位 Arc）；**A4/B7**：切换期交互（滚轮/鼠标按下/缩放/跳页/网格滚动条拖拽）
//!   即撤覆盖层（`cancel_switch_overlay`，Folio「交互即取消」对齐）——过渡是纯视觉遮盖，
//!   交互说明用户在做新动作、旧画面快照无意义，且 body 恒渲染（交互落到下层照常）。
//!   快速重切由入口替换式 `capture_switch_overlay` 直接换会话（共享页从旧 `cur` 续跑）。

use super::*;
use crate::pdf::layout::Rect;

/// 过渡**滑动动画时长**（ms，原 `SWITCH_HOLD_MS`(400) 复用）——覆盖层每页矩形在
/// [`SWITCH_UNVEIL_MS`] 静候前的**平滑插值时长**（smoothstep 缓动）。真机白卡窗 15–70ms +
/// 一轮新密度封面往返 50–150ms×2 余量 ≈ 25 帧×16ms → 400ms：目标带**每页当前密度 cover**
/// 就绪即**早退**（无 cap 影响）；滑动未到位不摘罩（防「旧封面即摘 → 切换糊」）。
pub(crate) const SWITCH_HOLD_MS: f32 = 400.0;

/// 过渡**像素等价静候**（ms，Path-K 新增）：滑动到位（`progress ≥ 1`）后、目标带仍未就绪
/// 时的**纯时间硬摘兜底**——`SLIDE + UNVEIL` 内无论有无封面/缩略图都整层摘除，body 以纸白
/// 占位 + 常态调度继续级联填充。取 400ms = 覆盖一轮网格缩略图/新密度封面往返。
pub(crate) const SWITCH_UNVEIL_MS: f32 = 400.0;

/// 过渡覆盖层**单页**：切换捕捉的 `from-rect` + 每帧泵插值的 `to/cur` + 活底图 + Folio
/// 透明度（`from_opacity`/`alpha`）。
pub(crate) struct SwitchPage {
    /// 页下标（原页序；Continuous/Facing/Grid 共享同一文档页编号，无重映射）。
    pub(crate) page: usize,
    /// 旧视图矩形（root 覆盖层坐标；翻转前捕捉，含旧滚动位移 + 设备网格 snap，静态）。
    pub(crate) from_rect: Rect,
    /// 新视图 **live** 矩形（每帧 pump 重算：`switch_page_rect(新态,p)`，未装配回退 from）。
    pub(crate) to_rect: Rect,
    /// 当前插值矩形（`mix(from,to,smoothstep(t))`，每帧 pump 预存；渲染只读不重算）。
    pub(crate) cur: Rect,
    /// 当前活底图（捕捉时 = 旧态链快照；pump 原位升级为新态链——宁糊不白；`None` = 该页
    /// 任何档都无图 → 纸白兜底，与 body 占位同源同色，**非**新增白卡）。
    pub(crate) img: Option<Arc<RenderImage>>,
    /// 旧态时该页在**阅读视口**内？1 : 0（Folio `from_opacity`；pump 按 `from_rect` ∩ 阅读
    /// 滚动视口算、静态稳定）。
    pub(crate) from_opacity: f32,
    /// 当前透明度（pump 每帧写、渲染只读）：进网格 =
    /// `from_opacity + (1−from_opacity)·smoothstep(t)`（浏览页恒 1、视口外页 0 淡入到格）；
    /// 阅读态 / 退网格 = 恒 1（现状不变）。
    pub(crate) alpha: f32,
}

/// 过渡覆盖层会话：一次真实视图翻转（阅读/网格）触发。
pub(crate) struct SwitchOverlay {
    pub(crate) pages: Vec<SwitchPage>,
    /// 会话起点时刻（fake 时钟可控，`cx.background_executor().now()`）。
    pub(crate) started: std::time::Instant,
    /// 渲染裁剪视口（root 覆盖层坐标 = 窗口；pump 每帧写，渲染只读——进网格全页 capture 后
    /// 只画 `cur ∩ viewport` 的页）。
    pub(crate) viewport: Rect,
}

/// 过渡「源/目标」视图（三态统一，Path-K）：阅读模式（Continuous/Facing）或网格（Grid）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwitchView {
    Reading(PageMode),
    Grid,
}

impl PdfViewer {
    /// 当前过渡视图：网格态 → Grid；否则 → 当前阅读模式。
    fn switch_view(&self) -> SwitchView {
        if self.grid_mode {
            SwitchView::Grid
        } else {
            SwitchView::Reading(self.page_mode)
        }
    }

    /// **捕捉**（三处入口：`set_page_mode` 真实翻转 / `set_grid_mode(true)` 前 / 网格态真实
    /// 翻转退网格前）。`all_pages`：
    /// - **false**（阅读翻转 / 退网格，现状）：按当前（旧）视图可见带取页、算静态
    ///   `from-rect` + 旧态活底图建会话；**中断续跑**：旧 overlay 共享页 `from-rect = old.cur`。
    /// - **true**（Folio 进网格）：捕捉**全部**文档页——每页 `from-rect = switch_page_rect(
    ///   旧阅读模式,p)`（任意页可算，不要求可见）、img = 读侧活底图（宁糊不白）、
    ///   `from_opacity` 首 pump 按 `from-rect ∩ 阅读视口` 定（浏览页 1 / 其余 0）、`to` 由 pump
    ///   每帧活求（网格格 + entry 前瞻锚）。
    /// 共同门：`reduce_motion` / 未加载 / 槽位未对齐 → 不建会话（直切）。
    pub(super) fn capture_switch_overlay(&mut self, cx: &mut Context<Self>, all_pages: bool) {
        if cx.reduce_motion() {
            return;
        }
        if self.dims.is_empty() || self.slots.len() != self.dims.len() {
            return;
        }
        if self.state.loading {
            return;
        }
        let from_view = self.switch_view(); // 调用方保证翻转前（旧态）
        // 进网格 `from_opacity` 在捕捉期定（`from_rect ∩ 阅读视口`，全帧不变，K153）——
        // pump 不再逐帧重算该不变量、只算 target 变项，几何逐字节不变。
        let reading_vp = self.reading_viewport();
        let mut pages = Vec::new();
        if all_pages {
            // Folio 进网格：全部文档页（页序原样，无重映射），from = 旧阅读版式矩形。
            for page in 0..self.dims.len() {
                let Some(from_rect) = self.switch_page_rect_v(from_view, None, page) else {
                    continue;
                };
                let img = self.switch_body_base(page);
                // Folio from_opacity：浏览页（from 落阅读视口）恒 1、其余 0，捕捉期即定。
                let from_opacity = if rect_intersects(from_rect, reading_vp) {
                    1.0
                } else {
                    0.0
                };
                pages.push(SwitchPage {
                    page,
                    from_rect,
                    to_rect: from_rect,
                    cur: from_rect,
                    img,
                    from_opacity,
                    alpha: 0.0,
                });
            }
        } else {
            // 阅读翻转 / 退网格：可见带取页（现状）+ 中断续跑。
            let Some((s, e)) = self.switch_visible_band_v(from_view, None) else {
                return; // 滚动容器未布局 → 不建会话（直切）。
            };
            if e < s {
                return;
            }
            let old_overlay = self.switch_overlay.take();
            for page in s..=e {
                if page >= self.dims.len() {
                    break;
                }
                let from_rect = if let Some(old) = old_overlay
                    .as_ref()
                    .and_then(|ov| ov.pages.iter().find(|sp| sp.page == page))
                {
                    old.cur
                } else {
                    match self.switch_page_rect_v(from_view, None, page) {
                        Some(r) => r,
                        None => continue,
                    }
                };
                // 宁糊不白：旧态活底图（阅读 = 读侧 page_base_image 链 / 网格 = 网格图或读侧桥）。
                let img = self.switch_live_base_v(from_view, page);
                pages.push(SwitchPage {
                    page,
                    from_rect,
                    to_rect: from_rect,
                    cur: from_rect,
                    img,
                    from_opacity: 0.0, // 阅读态由 pump 置 1
                    alpha: 1.0,
                });
            }
        }
        if pages.is_empty() {
            return;
        }
        self.switch_overlay = Some(SwitchOverlay {
            pages,
            started: cx.background_executor().now(),
            viewport: Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, // 首帧 pump 用 window 写实
        });
    }

    /// **每帧泵**（`ensure_window` 顶部）：«Folio transition.rs» 逐页
    /// `to = live_switch_page_rect(新态,p).unwrap_or(from)`、`cur = mix(from,to,smoothstep(t))`、
    /// `img = switch_live_base(新态,p).or(img)`（原位升级，Arc 换新、rect 不动）：
    /// - **进网格**（新态 = Grid）：`from_opacity = from_rect ∩ 阅读视口 ? 1 : 0`，
    ///   `alpha = from_opacity + (1−from_opacity)·s`（浏览页恒 1 可见缩小、视口外页 0 淡入，
    ///   全部 t=1 同时归位到格）；`viewport`（窗口，渲染裁剪）每帧写。
    /// - **阅读 / 退网格**：`alpha = 1`（现状不变），无淡入。
    /// A3 只保留给阅读态（进网格全页 capture 不需要静态 merge）。滑动到位且（目标带就绪早退
    /// ∨ 像素等价静候到点）→ 摘罩；未摘 → 保留会话 + `on_next_frame` 登记续拍（K222）。覆盖层
    /// 所有图均来自读侧槽位链 / 网格缩略图（body 同源 Arc），无需进 pending_drops。
    pub(super) fn pump_switch_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ov) = self.switch_overlay.take() else {
            return;
        };
        let now = cx.background_executor().now();
        let dt_ms = now.duration_since(ov.started).as_secs_f32() * 1000.0;
        // 滑动进度 + smoothstep 缓动：SLIDE 内 from→to 连续性插值（单调不减）。
        let t = (dt_ms / SWITCH_HOLD_MS).clamp(0.0, 1.0);
        let s = t * t * (3.0 - 2.0 * t);
        let view = self.switch_view();
        let mut ov = ov;
        // 渲染裁剪视口（root 覆盖层坐标 = 窗口；pump 每帧写、渲染只读）。
        let wb = window.bounds();
        ov.viewport = Rect {
            x: 0.0,
            y: 0.0,
            w: wb.size.width.as_f32(),
            h: wb.size.height.as_f32(),
        };
        let grid_entry = matches!(view, SwitchView::Grid);
        // 重影/对不齐修复（2026-12-02）：`restore_pending` 置位期（翻转首帧 pump 先于
        // `apply_restore_pending` 落地，滚动仍是旧态）用「restore 投影滚动」
        // （`restore_target_scroll_y`，与 `apply_restore_pending` 逐式一致，K153）算每页
        // `to`/可见带 → 翻转首帧 overlay 几何 == 落地后 body 几何（终态 `to`==body，零跳）；
        // `cur = mix(from,to,投影)` 全程单调、无非单调回跳（旧行为：`to` 首帧按旧 Facing
        // 滚动算 ≈+17061px，restore 落地后 next 帧 `to` 校正 → `cur` 回跳 ≈−329px = 重影）。
        // 次帧（真实 app）restore 已落地 → `restore_pending` 置 None → 回落当前滚动（==投影）。
        let projected_scroll = self
            .restore_pending
            .map(|(page, frac)| self.restore_target_scroll_y(page, frac));
        // 性能（2026-12-02）：进网格全页 capture 的逐帧几何 O(N²) 修复——每帧**只算一次**网格
        // 布局，复用给本帧全部网格几何（页矩形 / band / ready / 入口锚），消掉逐页重建
        // `grid_layout`（O(N)×N）+ 逐页 `grid_entry_scroll_off` 的双重 O(N²)；入参与渲染
        // `grid_layout_cache` 逐式一致（K153 同输入 → 同值），几何逐字节不变。`from_opacity`
        // 已在捕捉期按 `from_rect ∩ 阅读视口` 定（全帧不变），pump 只算 target 变项。
        let grid_layout_ctx = if grid_entry {
            Some(self.grid_layout_for(Some(window)))
        } else {
            None
        };
        // 网格滚动偏移每帧只算一次（同输入同值，K153）逐页复用——免逐页再走
        // `grid_band_offset_with`（其内含 `grid_entry_scroll_off_with` 的 O(N)），几何逐字节不变。
        let grid_off = grid_layout_ctx
            .as_ref()
            .map(|layout| self.grid_band_offset_with(layout, Some(window)));
        for sp in &mut ov.pages {
            let to = match (&grid_layout_ctx, grid_off) {
                (Some(layout), Some(off)) => self
                    .switch_page_rect_grid_off(layout, off, sp.page)
                    .unwrap_or(sp.from_rect),
                _ => self
                    .switch_page_rect_v_with_scroll(view, Some(window), projected_scroll, sp.page)
                    .unwrap_or(sp.from_rect),
            };
            sp.to_rect = to;
            sp.cur = mix_rect(sp.from_rect, to, s);
            // 原位升级：新态活底图就位即换（更锐封面/网格位图；宁糊不白语义保持）。
            if let Some(img) = self.switch_live_base_v(view, sp.page) {
                sp.img = Some(img);
            }
            // Folio 透明度（transition.rs:127-131 逐式）：
            // alpha = from_opacity + (target − from_opacity)·p，target = to∩视口 ? 1 : 0（每帧判）。
            // 进网格 = 浏览页恒 1、视口外页 0 淡入到格、格位在网格视口外的页随滑出淡出；
            // 阅读 / 退网格 = 恒 1（现状不变）。`from_opacity` 捕捉期已定 → pump 只算 target。
            if grid_entry {
                let target = if rect_intersects(sp.to_rect, ov.viewport) { 1.0 } else { 0.0 };
                sp.alpha = sp.from_opacity + (target - sp.from_opacity) * s;
            } else {
                sp.from_opacity = 1.0;
                sp.alpha = 1.0;
            }
        }
        // A3（保留；**仅阅读态**）续拍段 merge 新带页进 overlay：目标带每帧重算（帧 2+ 布局
        // 已就位）→ 把「不在 ov.pages」的页以新模式几何 + 新态活底图追加（宁糊不白）——阅读
        // 翻转/退网格 to 带新进页提前可见；进网格全页 capture 已含、不跑。
        // **A3 白帧守卫（2026-12-02 诊断机制①）**：翻转首帧 `restore_pending` 尚未被
        // `apply_restore_pending`（ensure.rs，本帧 pump 之后）落地 → 滚动仍是旧 Facing 态，
        // `switch_visible_band(Continuous)` 按旧滚动算出「非目标带、从未渲染」的页 → 其
        // img=None → overlay 纸白块盖窗顶 1 帧。判定 = **restore 投影后带 ≠ 当前带**（restore
        // 真会移动可见带）才跳帧；==（restore 不移动带，如已贴目标 / worker=None 合成夹具
        // restore 永不落地但滚动本就正确）照常 merge——按带比对而非滚动像素比对，防 PAGE_PAD
        // 级微差误判。跳帧后次帧 restore 已落地 → A3 按正确带 merge（滑动 400ms 内 1 帧
        // 不可感知）。
        if let Some(mode) = match view {
            SwitchView::Reading(m) => Some(m),
            SwitchView::Grid => None, // 进网格全页 capture 已含 → 不跑 A3
        } {
            let a3_stale = self.restore_pending.map_or(false, |(page, frac)| {
                match (
                    self.switch_visible_band(mode),
                    self.switch_visible_band_with_scroll(
                        mode,
                        Some(self.restore_target_scroll_y(page, frac)),
                    ),
                ) {
                    // 当前带可算且投影带不同 → 旧滚动将带算错，本帧跳过 A3。
                    (Some(cur), Some(proj)) => cur != proj,
                    // 当前带不可算（布局未装配）→ A3 本就 no-op，无需跳过。
                    (None, _) => false,
                    // 防呆：投影不可算（防御）→ 跳过（宁缺勿白）。
                    (Some(_), None) => true,
                }
            });
            if !a3_stale {
                // 用投影/当前滚动算新带（restore 置位期 = 投影带，落地后 = 当前带；二者在
                // pump 语义下同源，K153），新页 `to` 同用投影滚动——与主循环 `to` 同一几何源。
                if let Some((bs, be)) = self.switch_visible_band_with_scroll(mode, projected_scroll) {
                    for p in bs..=be {
                        if p >= self.dims.len() {
                            break;
                        }
                        if ov.pages.iter().any(|sp| sp.page == p) {
                            continue;
                        }
                        let Some(to) = self
                            .switch_page_rect_v_with_scroll(view, Some(window), projected_scroll, p)
                        else {
                            continue;
                        };
                        let img = self.switch_live_base_v(view, p);
                        ov.pages.push(SwitchPage {
                            page: p,
                            from_rect: to,
                            to_rect: to,
                            cur: to,
                            img,
                            from_opacity: 1.0,
                            alpha: 1.0,
                        });
                    }
                }
            }
        }
        // 摘罩：滑动到位（progress ≥ 1）且（目标带就绪早退 ∨ 像素等价静候到点）——无
        // 「死等 cap 硬切」。
        let progress_full = t >= 1.0;
        let grace_due = dt_ms >= SWITCH_HOLD_MS + SWITCH_UNVEIL_MS;
        let ready = self.switch_overlay_ready_with(grid_layout_ctx.as_ref(), Some(window));
        if progress_full && (ready || grace_due) {
            // 释放帧 overlay 不再渲染：本帧已 take、不放回 → 会话消失；body 以当前同链
            // base 直接呈现（覆盖层已消失，无 pop 面）。
            return;
        }
        // 续拍：draw 相位裸 notify 对静止窗不保证下一帧（K222/P4-2 实测）——
        // `Context::on_next_frame` 内部 `schedule_frame()` + `wake_platform()` 强制帧。
        self.switch_overlay = Some(ov);
        cx.on_next_frame(window, |_this, _window, cx| {
            cx.notify();
        });
    }

    /// A4/B7（2026-12-01/02）切换期**交互取消**：滚轮/鼠标按下/缩放/跳页/网格滚动条拖拽等
    /// 用户主动交互即撤掉轻过渡覆盖层——过渡是纯视觉遮盖，交互说明用户在做新动作、旧画面
    /// 快照已无意义（Folio「交互即取消」对齐）。调用点：`on_scroll_wheel` / `on_mouse_down`
    /// 顶（含网格卡按下次新 B7 调用点）、`adjust_zoom_mouse` 与 `scroll_to_page`；
    /// **不**进 ensure.rs 偏移快照分支的网格入口消费帧（`grid_pending_entry_page.is_some()`）。
    pub(super) fn cancel_switch_overlay(&mut self) {
        self.switch_overlay = None;
    }

    /// 目标（新）视图可见带是否全部就绪 → 早退摘罩。带未知（布局未装配/滚动未布局）→
    /// 不算就绪（依赖像素等价静候）。**A1（2026-12-01）就绪谓词收紧**：不再以「任一档 body
    /// base is_some()」当就绪（那会让缓存页对首个 pump 即摘罩 → body 以旧密度封面 CSS 拉伸 +
    /// 「同帧不混叠」门按住新瓦片停在糊底 = 每次切换糊），改为「目标带每页有**服务目标
    /// 当前密度**的 cover」（`switch_serves_density`，与 body `slot_cover` 判定同一源 K153）。
    /// 时序陷阱：Facing 翻转首帧 `paged_layout_cell` 在 `pump_switch_overlay` **之后**才重建
    /// （ensure.rs），`switch_visible_band` 返回 None → 本谓词天然不算就绪（靠 grace）；次帧
    /// 布局已按新密度 → 不会把旧密度封面误判当前密度。**不加额外帧**。`grid_layout` 参数 =
    /// 网格态 pump 本帧一次化布局（零重建）；`None` = 自算布局（同前语义，K153 同函数同输入
    /// → 同值）。
    fn switch_overlay_ready_with(
        &self,
        grid_layout: Option<&GridLayout>,
        window: Option<&Window>,
    ) -> bool {
        let view = self.switch_view();
        let band = match (view, grid_layout) {
            (SwitchView::Grid, Some(layout)) => self.switch_visible_band_grid_with(layout, window),
            (SwitchView::Grid, None) => self.switch_visible_band_grid(window),
            (SwitchView::Reading(_), _) => self.switch_visible_band_v(view, window),
        };
        let Some((bs, be)) = band else {
            return false;
        };
        (bs..=be).all(|p| self.switch_serves_density(p))
    }

    /// A1 就绪谓词核心：页的读侧封面是否**服务目标当前密度**。与 `switch_body_base` /
    /// continuous.rs `slot_cover` 同一源的密度判定（K153）：`cover` 在位且其密度被
    /// [`render::cover_serves_current_density`] 认作服务当前
    /// `render_scale(page_card_display_w, sf, pt_w)`（含 cap 刀刃语义，见 `cover_serves_scale`）。
    /// 低清/缩略/旧密度封面拉伸**不得**触发早退（防「旧封面即摘 → 切换糊」）；页越界/无
    /// cover → false。
    fn switch_serves_density(&self, page: usize) -> bool {
        let Some(slot) = self.slots.get(page) else {
            return false;
        };
        let Some(&dim) = self.dims.get(page) else {
            return false;
        };
        let density = render_scale(self.page_card_display_w(page), self.scale_factor, dim.0);
        slot.cover.is_some() && super::render::cover_serves_current_density(slot.cover_scale, density)
    }

    /// 阅读模式可见带（闭区间页下标）：Continuous = `keep_window`（页列虚拟化 ±MARGIN 窗）；
    /// Facing = `paged_visible_pages`（负偏移换算回布局坐标 ÷zoom）。滚动容器未布局
    /// （`scroll.bounds()` 为 0）→ `None`（不建会话 / 不算就绪）。用当前 `scroll` 偏移。
    fn switch_visible_band(&self, mode: PageMode) -> Option<(usize, usize)> {
        self.switch_visible_band_with_scroll(mode, None)
    }

    /// 同 [`Self::switch_visible_band`]，但滚动偏移可覆写——`scroll_y_override` = 用给定
    /// 滚动（A3 白帧守卫算「restore 投影后带」用）；`None` = 当前 `scroll` 偏移。两分支
    /// 其余口径与当前滚动版逐式一致（K153 同函数同输入 → 同值）。
    fn switch_visible_band_with_scroll(
        &self,
        mode: PageMode,
        scroll_y_override: Option<f32>,
    ) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        match mode {
            PageMode::Continuous => {
                if f32::from(self.scroll.bounds().size.height) <= 0.0 {
                    return None;
                }
                let scroll_y =
                    scroll_y_override.unwrap_or_else(|| f32::from(-self.scroll.offset().y));
                let vh = f32::from(self.scroll.bounds().size.height);
                let pw = self.page_width();
                let (s, e) = keep_window(&self.dims, &self.page_tops, pw, scroll_y, vh);
                Some((s, e.min(self.dims.len().saturating_sub(1))))
            }
            PageMode::Facing => {
                if f32::from(self.scroll.bounds().size.height) <= 0.0 {
                    return None;
                }
                let guard = self.paged_layout_cell.borrow();
                let layout = guard.as_ref()?;
                if layout.rows == 0 {
                    return None;
                }
                let zoom = self.zoom.max(0.01);
                let scroll_y =
                    scroll_y_override.unwrap_or_else(|| f32::from(-self.scroll.offset().y));
                let vh = f32::from(self.scroll.bounds().size.height);
                let scroll_y_fit = -(scroll_y.max(0.0) / zoom);
                let vh_fit = vh / zoom;
                crate::pdf::layout::paged_visible_pages(layout, scroll_y_fit, vh_fit, self.dims.len())
            }
        }
    }

    /// `(page, frac)` 阅读进度恢复的**目标滚动 sy**（A3 白帧守卫算「restore 投影后可见带」
    /// 用）。连续/分页两分支与 `ensure.rs::apply_restore_pending` **逐式一致**——本函数因
    /// 改动文件范围限制留在 switch.rs（镜像 ensure 侧换算；若后续改动 ensure 侧公式须同步
    /// 两处，K153）。paged 分支 `r = page_row_of(k)`、`sy = frac_to_offset(row_top, cell_h[k],
    /// frac, zoom)`（行顶 + frac·该页自身高，×zoom，与 reading_progress 保存侧互逆，
    /// `paged_max_scroll` 夹）；连续分支 `sy = top[k] + frac·disp_h[k]`（`total_height` 夹）。
    fn restore_target_scroll_y(&self, page: usize, frac: f32) -> f32 {
        let k = page.min(self.dims.len().saturating_sub(1));
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.cols > 0
        {
            let zoom = self.zoom.max(0.01);
            let r = crate::pdf::layout::page_row_of(layout, k);
            let row_top = layout.row_top[r];
            let cell_h = layout
                .cell_h
                .get(k)
                .copied()
                .unwrap_or_else(|| layout.row_height(r));
            crate::pdf::layout::frac_to_offset(row_top, cell_h, frac.clamp(0.0, 1.0), zoom)
                .clamp(0.0, self.paged_max_scroll())
        } else {
            let disp_h = display_height(self.dims[k], self.page_width()).max(1.0);
            let top = self.page_tops.get(k).copied().unwrap_or(0.0);
            (top + frac.clamp(0.0, 1.0) * disp_h).min(self.total_height.max(0.0))
        }
    }

    /// 网格态可见带的**共享布局**（K153 单源，2026-12-02 性能修复）：输入与渲染
    /// `grid_layout_cache` 逐式一致（`grid_layout_dims` / `grid_card_width` / `GRID_GAP` /
    /// `GRID_PADDING` / `grid_viewport(w).0` 或网格滚动容器自身 bounds 宽回退）。pump 进网格
    /// 每帧只算一次，页矩形 / band / ready / 入口锚全帧共享——消除逐页重建 `grid_layout`
    /// 造成的 O(N²)。
    fn grid_layout_for(&self, window: Option<&Window>) -> GridLayout {
        // 并入网格布局单源访问器（方案包 A/D）：与渲染/调度共享 `grid_layout_cache`，
        // vw 口径（Some → grid_viewport(w).0 / None → grid_scroll bounds 宽）与访问器
        // 逐式一致（K153 同输入 → 同值，pump 每帧不再单独建布局）。
        self.grid_layout_cached(window)
    }

    /// 网格可见带（闭区间页下标，B5）：`grid_layout_for`（当前视口/卡宽/`grid_layout_dims`）+
    /// [`grid_visible_range`] 与渲染/调度**同一几何**。无 window（退出网格捕捉无窗口句柄）→
    /// 用 `grid_scroll` 自身 bounds 口径；未布局（bounds=0）→ 按窗口兜底同 `grid_viewport`，
    /// 视口落在内容外 / 空布局 → `None`。
    fn switch_visible_band_grid(&self, window: Option<&Window>) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        let layout = self.grid_layout_for(window);
        self.switch_visible_band_grid_with(&layout, window)
    }

    /// 共享布局变体：pump 把本帧一次化 layout 传入（零重建，K153 同函数同输入 → 同值）。
    fn switch_visible_band_grid_with(
        &self,
        layout: &GridLayout,
        window: Option<&Window>,
    ) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        let vh = match window {
            Some(w) => self.grid_viewport(w).1,
            None => f32::from(self.grid_scroll.bounds().size.height).max(1.0),
        };
        if layout.rows == 0 {
            return None;
        }
        let offset = self.grid_band_offset_with(layout, window);
        grid_visible_range(layout, offset, vh)
    }

    /// 网格带 / 页矩形**共用的滚动偏移**（Folio 进网格路径，K153 两处口径必须同源）：
    /// `grid_pending_entry_page` 待消费（进入首帧网格滚动未落位）→ 用**前瞻锚**
    /// [`Self::grid_entry_scroll_off_with`]（= 次帧消费将落的位置——band 与 `switch_page_rect_grid`
    /// 同几何，防首帧错位）；无 window 且仍待定位 → 回退当前偏移（未消费入口帧网格未滚动
    /// = 0）；已消费 / 常规网格 → `-grid_scroll.offset().y`。`layout` 传本帧一次化共享布局
    /// （pump O(N²) 修复；`ensure_window_grid` 走自算入口语义不变）。
    fn grid_band_offset_with(&self, layout: &GridLayout, window: Option<&Window>) -> f32 {
        if self.grid_pending_entry_page.is_some() {
            match window {
                Some(w) => {
                    let vh = self.grid_viewport(w).1;
                    self.grid_entry_scroll_off_with(layout, vh).unwrap_or(0.0)
                }
                None => -f32::from(self.grid_scroll.offset().y),
            }
        } else {
            -f32::from(self.grid_scroll.offset().y)
        }
    }

    /// 阅读滚动视口矩形（捕捉期定 `from_opacity` 用）：滚动容器已布局 → 真实 bounds；
    /// 未布局（bounds=0，进网格捕捉无窗口句柄、无窗口兜底可用）→ 回落 1×1（无页可交，
    /// from_opacity 恒 0）。bounds > 0 时与 pump 旧公式逐式一致（K153 同输入 → 同值）。
    fn reading_viewport(&self) -> Rect {
        let bw = f32::from(self.scroll.bounds().size.width);
        let bh = f32::from(self.scroll.bounds().size.height);
        Rect {
            x: 0.0,
            y: 0.0,
            w: bw.max(1.0),
            h: bh.max(1.0),
        }
    }

    /// 视图分派：可见带。
    fn switch_visible_band_v(
        &self,
        view: SwitchView,
        window: Option<&Window>,
    ) -> Option<(usize, usize)> {
        match view {
            SwitchView::Reading(mode) => self.switch_visible_band(mode),
            SwitchView::Grid => self.switch_visible_band_grid(window),
        }
    }

    /// 页在指定视图的 root 覆盖层坐标显示矩形（视图分派；阅读滚动偏移 = 当前 `scroll`）。
    fn switch_page_rect_v(
        &self,
        view: SwitchView,
        window: Option<&Window>,
        page: usize,
    ) -> Option<Rect> {
        self.switch_page_rect_v_with_scroll(view, window, None, page)
    }

    /// 同 [`Self::switch_page_rect_v`]，但**阅读模式**的滚动偏移可覆写——`scroll_y_override` =
    /// 用给定滚动（pump 在 `restore_pending` 置位期算「restore 投影几何」用，镜像
    /// `apply_restore_pending` 落地后 body 几何；`None` = 当前 `scroll` 偏移）。网格态忽略覆写、
    /// 恒用网格滚动（`restore_pending` 只由阅读翻转 `set_page_mode` 置位，进网格不置位）。
    /// 其余口径与当前滚动版逐式一致（K153 同函数同输入 → 同值）。
    fn switch_page_rect_v_with_scroll(
        &self,
        view: SwitchView,
        window: Option<&Window>,
        scroll_y_override: Option<f32>,
        page: usize,
    ) -> Option<Rect> {
        match view {
            SwitchView::Reading(mode) => {
                self.switch_page_rect_with_scroll(mode, scroll_y_override, page)
            }
            SwitchView::Grid => self.switch_page_rect_grid(window, page),
        }
    }

    /// 页在指定阅读模式的 root 覆盖层坐标显示矩形（K153 单一几何源，与 body 渲染同口径）：
    /// 连续 = `column_left + x_zoom_offset + offset.x`、`y = [snap(content_y + scroll_y)
    /// − scroll_y] + offset.y`（snap 与渲染同式，防摘罩 ±0.5px pop）、`w = page_width`、
    /// `h = display_height`；Facing = `paged_display_rect`（水平按视口重算居中、含
    /// x_zoom_offset）+ 同式 scroll 平移。`scroll_y_override` = 给定滚动偏移（正向下；
    /// `None` = 当前 `scroll` 偏移——`scroll_y = −offset().y`、`offy = −scroll_y`，两分支其余
    /// 逐式一致）。pump 在 `restore_pending` 置位期传投影滚动，使翻转首帧 `to`/可见带的
    /// 几何 == `apply_restore_pending` 落地后 body 几何（重影/对不齐修复，2026-12-02）。
    fn switch_page_rect_with_scroll(
        &self,
        mode: PageMode,
        scroll_y_override: Option<f32>,
        page: usize,
    ) -> Option<Rect> {
        // 覆写滚动或当前滚动换算；`offy` 与滚动位移成对替换（`None` 时与当前滚动版逐字节
        // 相等：`offy = −(−offset().y) = offset().y`）。
        let scroll_y = scroll_y_override.unwrap_or_else(|| f32::from(-self.scroll.offset().y));
        let offx = f32::from(self.scroll.offset().x);
        let offy = -scroll_y;
        match mode {
            PageMode::Continuous => {
                let dim = *self.dims.get(page)?;
                let pw = self.page_width();
                let wrap_w = f32::from(self.scroll.bounds().size.width).max(pw + 2.0 * PAGE_PAD_X);
                let content_x = column_left(wrap_w, pw) + self.x_zoom_offset;
                let content_y = *self.page_tops.get(page)?;
                let w = pw;
                let h = display_height(dim, pw);
                let dom_top =
                    crate::pdf::layout::snap_to_device(content_y + scroll_y, self.scale_factor)
                        - scroll_y;
                Some(Rect {
                    x: content_x + offx,
                    y: dom_top + offy,
                    w,
                    h,
                })
            }
            PageMode::Facing => {
                let rect = self.paged_display_rect(page)?;
                let dom_top =
                    crate::pdf::layout::snap_to_device(rect.y + scroll_y, self.scale_factor)
                        - scroll_y;
                Some(Rect {
                    x: rect.x + offx,
                    y: dom_top + offy,
                    w: rect.w,
                    h: rect.h,
                })
            }
        }
    }

    /// 网格态页 root 覆盖层坐标显示矩形（B5，K177 手算）：`cell_rect(p)` 内容坐标 + y 加
    /// [`GRID_TOOLBAR_H`]（网格滚动容器在工具栏之下）+ 网格滚动偏移（`-grid_scroll.offset().y`，
    /// root 坐标 = 内容坐标 − 已滚内容偏移）。**进入首帧用前瞻锚**：`grid_pending_entry_page`
    /// 未消费（`ensure_window_grid` 尚未落 offset）时用 `grid_entry_scroll_off(window)`（= 次帧
    /// 消费将落的位置，**首帧=次帧同几何防跳**）；无 window 且仍待定位（退出网格捕捉无窗口
    /// 句柄）→ 回退当前偏移（未消费入口帧网格未滚动 = 0）。`grid_viewport` bounds=0 回退
    /// window 高。溢出矩形 = cell 本身（渲染层按 img 纵横比 `contain` 居中摆图，与 body 卡
    /// `contain_rect` 同几何 K138）。页身份 = 文档页下标，无重映射。
    fn switch_page_rect_grid(&self, window: Option<&Window>, page: usize) -> Option<Rect> {
        if page >= self.dims.len() {
            return None;
        }
        let layout = self.grid_layout_for(window);
        self.switch_page_rect_grid_with(&layout, window, page)
    }

    /// 共享布局变体：pump 把本帧一次化 layout 传入（零重建，K153 同函数同输入 → 同值）。
    fn switch_page_rect_grid_with(
        &self,
        layout: &GridLayout,
        window: Option<&Window>,
        page: usize,
    ) -> Option<Rect> {
        let grid_off = self.grid_band_offset_with(layout, window);
        self.switch_page_rect_grid_off(layout, grid_off, page)
    }

    /// **共享布局 + 共享网格滚动偏移变体**（pump 用，K153）：`grid_off` 由 pump 每帧
    /// `grid_band_offset_with` 只算一次、逐页复用（下述 cell_rect 后的 y 偏移同一公式
    /// 同输入 → 同值，几何逐字节不变），免逐页再调 `grid_band_offset_with`。
    fn switch_page_rect_grid_off(
        &self,
        layout: &GridLayout,
        grid_off: f32,
        page: usize,
    ) -> Option<Rect> {
        let (x, y, w, h) = layout.cell_rect(page)?;
        Some(Rect {
            x,
            y: y + GRID_TOOLBAR_H - grid_off,
            w,
            h,
        })
    }

    /// 页在**当前视图**的活底图（视图分派）：阅读态 = 读侧 `page_base_image` 链原样
    /// （[`Self::switch_body_base`]）；网格态 = `grid_thumbs[p].image`（网格专属位图，优先）或
    /// `grid_slot_base(p)`（读侧底图桥，宁糊不白）。供 pump「原位升级」——新态就位即换更锐。
    fn switch_live_base_v(&self, view: SwitchView, page: usize) -> Option<Arc<RenderImage>> {
        match view {
            SwitchView::Reading(_) => self.switch_body_base(page),
            SwitchView::Grid => self
                .grid_thumbs
                .get(&page)
                .map(|t| t.image.clone())
                .or_else(|| self.grid_slot_base(page)),
        }
    }

    /// 页在**指定阅读模式**的 body 此刻显示底图（与 body 页卡渲染**同一 Arc**，D3 簇 2
    /// **单源 `page_base_chain`**——含 `slot_cover` 密度判定（D1 渲染门同源）与 F4 走廊预取
    /// 过滤，与 continuous.rs `build_visible_page_cards` 共用一个纯函数，防 K153 两路分叉）。
    /// ①当前密度封面 → ②旧密度封面拉伸兜底（prev_cover 或 stale cover）→ ③空闲预取走廊封面
    /// → ④中清 → ⑤缩略。**宁糊不白**：任何档有图即返回；仅全空才 `None`（纸白兜底）。
    /// **zoom_base 马赛克接管（2026-12-02 修复，D3 簇 2）**：`page_base_chain` 对**连续 body**
    /// 的 armed 过渡期返回 `base = None ∧ zoom_base_active`（把上一档真密度瓦片挪进
    /// `slot.zoom_base` 铺**无缝马赛克**当屏显底，比 cap 4.0 糊封面拉伸更锐）——那是连续侧
    /// `has_base`/`zoom_base` 的马赛克语义（continuous.rs 独立处理，不受本函数影响）。**overlay
    /// 覆盖层 = 不透明遮罩**（盖住 body，不存在 D3 担心的「body 马赛克双影」），且只能画单张整页
    /// 图 → 此处**不随 chain 降级 None**，落到低于 cover 的首个在档图（中清 → 缩略 → 纸白），
    /// 恢复「宁糊不白」——用户缩放过残留 zoom_base 再 Facing↔Continuous，overlay 页不再被降成
    /// 纸白闪（HEAD 旧链不看 zoom_base、返回 `Some(mid)`）。对拍红测
    /// `switch_mosaic_takeover_explicit_degrade_matches_chain`。
    fn switch_body_base(&self, page: usize) -> Option<Arc<RenderImage>> {
        let slot = self.slots.get(page)?;
        let dim = *self.dims.get(page)?;
        let card_w = self.page_card_display_w(page);
        let sf = self.scale_factor;
        let scale = render_scale(card_w, sf, dim.0);
        let pbs = super::render::page_base_chain(slot, scale, card_w, dim, sf);
        if let Some(base) = pbs.base {
            // 非接管 / cover 在位：与 continuous body 同一 Arc（单源核心断言）。
            return Some(base);
        }
        if pbs.zoom_base_active {
            // zoom_base 马赛克接管（chain.base = None）→ overlay 落到低于 cover 的首个在档图
            // （中清 → 缩略；宁糊不白。覆盖层不透明盖住 body 无双影、连续侧马赛克不受影响）。
            return super::render::page_base_image(
                None,
                None,
                None,
                slot.mid.as_ref(),
                slot.thumb.as_ref(),
            );
        }
        None
    }

    /// **测试访问器**（只读）：阅读模式可见带闭区间——让 `view::tests` 断言「新带页被
    /// merge 进 overlay」时能独立复核几何（`switch_visible_band` 为私有、测试不可直调）。
    #[cfg(test)]
    pub(super) fn switch_visible_band_for_test(&self, mode: PageMode) -> Option<(usize, usize)> {
        self.switch_visible_band(mode)
    }

    /// **测试访问器**（只读）：指定阅读模式页的 root 覆盖层坐标矩形——Path-K 测试对
    /// 「进网格 `from == 阅读 rect`」独立复核几何（`switch_page_rect` 为私有、测试不可
    /// 直调，本访问器与 `switch_visible_band_for_test` 同姿势定义在 switch 模块内）。
    #[cfg(test)]
    pub(super) fn switch_page_rect_for_test(
        &self,
        mode: PageMode,
        page: usize,
    ) -> Option<Rect> {
        self.switch_page_rect_with_scroll(mode, None, page)
    }

    /// **测试访问器**（只读）：页在阅读视图的 body 活底图（`switch_body_base` 私有、测试不可
    /// 直调）——D3 簇 2 对拍红测 assert「zoom_base 接管 → switch 显式降级档 / 非接管 → 与
    /// `page_base_chain` 同 Arc」用（与上面两个访问器同姿势）。
    #[cfg(test)]
    pub(super) fn switch_body_base_for_test(&self, page: usize) -> Option<Arc<RenderImage>> {
        self.switch_body_base(page)
    }
}

/// 矩形线性插值（Path-K 滑动）：`a + (b − a)·s` 逐分量。
fn mix_rect(a: Rect, b: Rect, s: f32) -> Rect {
    Rect {
        x: a.x + (b.x - a.x) * s,
        y: a.y + (b.y - a.y) * s,
        w: a.w + (b.w - a.w) * s,
        h: a.h + (b.h - a.h) * s,
    }
}

/// 轴对齐矩形**相交**判定（root 覆盖层坐标；Folio `from_opacity`（from ∩ 阅读视口）与渲染
/// 裁剪（cur ∩ 窗口视口）共用——K153 一处实现，防口径分叉）。
pub(super) fn rect_intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}
