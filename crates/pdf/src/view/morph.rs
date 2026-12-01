//! PDF 阅读器子模块：三模式（单列连续 / 双页 Facing / 网格）切换的**逐页形态变换动画**。
//!
//! 机制（2026-11-30 定稿，已通过探索 + 设计 + 对抗评审；2026-12-01 白卡流水线改版）：
//! - **捕捉 `begin_mode_morph`**：`set_page_mode` / `set_grid_mode` **开头、模式翻转前**调用，
//!   按「当前模式可见带」取页并算 `from_rect`（旧模式 + 旧滚动折算的 root 覆盖层坐标），
//!   reading 位图复用 `page_base_image` 底图链、网格位图 = `grid_thumbs[i].image`；
//!   缺位图页捕捉侧跳过；空文档 / 未加载 / 滚动容器未布局 / reduce_motion → 不建会话（回落淡入）。
//! - **解析 `resolve_mode_morph`**：不在捕捉时算 to_rects——首新帧 `ensure_window` 在
//!   `restore_pending` 之后（与 `container_w > 0` 同守卫）读**最终滚动**现算（Facing 布局
//!   重建与 refit 之后；网格分支经 `ensure_window_grid` / `render_pdf_grid` 挂点）。
//!   **白卡流水线（2026-12-01）**：to 可见带**全部页**（含当前无位图的页）都补进会话——
//!   无图页建**占位条目**（img=None、opacity 0→e 淡入），overlay 先画浅色占位白卡；
//!   该页满密内容（阅读 cover_now / 网格 thumb-or-base）就绪后下一帧起改画满密内容（T1/T2）。
//! - **泵 `pump_mode_morph`**：挂在 `ensure_window` 顶部（阅读 + 网格两分支都经过）。
//!   **Folio 忠实重构**时间线（2026-11-30 深研定稿；总时长 320ms 单一几何阶段，**无交叉淡化**
//!   ——柔混是发虚根因）：
//!   - `[0, 320ms)`：`e = smoothstep(u)`（`u = dt/320ms`）逐分量 mix from_rect → to_rect；
//!     **body 从不抑制**（下层最终布局被不透明遮罩盖住 = 单影），base/瓦片由常态调度持续
//!     预取（Folio sync 前移）——揭示时 body 已就绪；overlay 逐帧重读 body 链（白卡 → 满密
//!     边飞边填）；
//!   - 几何完成（320ms，cap [`MORPH_AUTO_REVEAL_MS`] == 几何时长，本线 C 用户拍板「几何
//!     完成即揭罩」）→ **揭罩重绑**：每帧把「当前密度 cover_now 就绪」的页重绑为 body 同一位图
//!     Arc（不绑 prefetch/mid/thumb 低档，揭幕糊根因；带内全部就绪即提前揭），到点未就绪页
//!     也以 `morph_body_base_bitmap`（任意档）有界重绑 → 置 `reveal_pending`，下一帧整会话
//!     一次无痕摘除——摘下瞬间 overlay 末帧 == body 首帧同一缓存同一对象、逐像素一致、零质量
//!     pop（硬揭示，Folio 无交叉淡化；不再 freeze+pop 两段）；
//!   - 未就绪卡揭罩后：可见 body 以「第 N 页」占位 + 常态调度继续级联填充（用户已接受），
//!     overlay 不 hold 露空白。
//!   每帧 `cx.on_next_frame` 登记「下一帧 notify 本 view」续拍（gpui 动画同款帧需求，draw
//!   相位内裸 notify 对静止窗不保证调度下一帧——P4-2 实测）。
//! - **快速连点实时续接**：`begin_mode_morph` 替换式 begin 沿用旧会话每页**实时插值几何**
//!   （from_rect/opacity/图），非模式终值——消除「终值起跳→回跳」卡顿。
//! - **交互取消**：鼠标 / 滚轮 / 键盘（input.rs）、滚动条漂移（ensure.rs）、
//!   `scroll_to_page` / `set_zoom` / search 跳页——仅在「morph resolved 且 running」时取消
//!   （pending 不取消，防 `grid_click_commit` 同栈 `scroll_to_page` 丢过渡目标）。
//! - **坐标归一**：三模式各有独立「内容坐标 → root 覆盖层坐标」折算（`mode_page_rect`），
//!   禁一个「内容 + scroll.offset()」通吃；滚动容器的子元素 paint = 内容坐标 + 滚动 offset
//!   （gpui ScrollHandle 在 prepaint/paint 时 `with_element_offset(scroll_offset)` 平移），
//!   网格视口整体下移 `GRID_TOOLBAR_H`。

use super::*;
use crate::pdf::layout::Rect;

/// smoothstep 缓入缓出（`3u² − 2u³`，无回弹/无交错；用户拍板视觉契约）。
fn ease_smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// 逐分量线性插值 `a + (b − a)·e`（几何 / 透明度共用）。
fn mix_f(a: f32, b: f32, e: f32) -> f32 {
    a + (b - a) * e
}

/// 逐分量 mix 两个矩形。
fn mix_rect(a: Rect, b: Rect, e: f32) -> Rect {
    Rect {
        x: mix_f(a.x, b.x, e),
        y: mix_f(a.y, b.y, e),
        w: mix_f(a.w, b.w, e),
        h: mix_f(a.h, b.h, e),
    }
}

impl PdfViewer {
    /// 动画会话启动的一次性门（纯函数）：reduce_motion、空文档、加载中 → 不建会话
    /// （回落既有 root 淡入，见 render/mod.rs）。滚动容器是否布局由捕捉侧 per-mode 判。
    fn should_run_morph(&self, cx: &Context<Self>) -> bool {
        if cx.reduce_motion() {
            return false;
        }
        !self.dims.is_empty() && !self.state.loading
    }

    /// 当前（新旧翻转后）应执行的动画模式：网格优先、其次 Facing（`page_mode != Continuous`）、
    /// 否则连续。捕捉时（翻转前）与解析时（翻转后）各调一次，分别得到 from/to 几何口径。
    fn current_morph_mode(&self) -> MorphMode {
        if self.grid_mode {
            MorphMode::Grid
        } else if self.page_mode != PageMode::Continuous {
            MorphMode::Facing
        } else {
            MorphMode::Continuous
        }
    }

    /// 网格视口宽（root/Layout 共用）：只接受**真实 `grid_scroll.bounds()`**（已布局）。
    /// 返回 `(宽, 高)`；两轴夹 ≥1 防退化布局。`None` = 尚未布局（首帧，禁建会话/下帧重试）。
    ///
    /// ⚠️ **网格 morph 不能回退窗口宽**（2026-11-30 评审实证）：进入网格（阅读 → 网格）的
    /// 首帧 `grid_scroll` 尚未布局，若回退 `window.bounds()` 会在**窗口宽 ≠ pdf 内容区宽**
    /// （shell 带侧栏/面板）时用错视口算 `to_rects`，且 `resolved` 一旦置位不再重算 → 过渡
    /// 目标永远指向错误列位、u→1 移除覆盖层时 pop。故 morph 侧 **只认真实 `grid_scroll`
    /// bounds**，未布局 → 返回 `None`（下帧重试，最终的 to_rect 与真实网格逐位一致）。
    fn grid_viewport_opt(&self, window: Option<&Window>) -> Option<(f32, f32)> {
        let bw = f32::from(self.grid_scroll.bounds().size.width);
        let bh = f32::from(self.grid_scroll.bounds().size.height);
        if bw > 0.0 && bh > 0.0 {
            return Some((bw, bh));
        }
        // 仅接受真实 grid_scroll bounds；窗口宽/`last_grid_viewport_w` 回退在此**禁用**
        // （见上）——首帧未布局 → None → resolve 下帧重试（真实网格布局就绪后 resolve）。
        let _ = window;
        None
    }

    /// 模式可见带（闭区间页下标）：捕捉（from 带）与解析（to 带）共用同一几何。
    /// - 连续：`keep_window`（页列虚拟化 ±MARGIN 窗）；
    /// - Facing：`paged_visible_pages`（负偏移换算回布局坐标 ÷zoom）；
    /// - 网格：`grid_visible_range`（可视行 ±`GRID_ROW_BUFFER` 行）。
    /// 滚动容器未布局（`scroll.bounds()`/网格 height 为 0）→ `None`（不建会话 / 下帧重试）。
    fn mode_visible_band(
        &self,
        mode: MorphMode,
        window: Option<&Window>,
    ) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        match mode {
            MorphMode::Continuous => {
                if f32::from(self.scroll.bounds().size.height) <= 0.0 {
                    return None;
                }
                let scroll_y = f32::from(-self.scroll.offset().y);
                let vh = f32::from(self.scroll.bounds().size.height);
                let pw = self.page_width();
                let (s, e) = keep_window(&self.dims, &self.page_tops, pw, scroll_y, vh);
                Some((s, e.min(self.dims.len().saturating_sub(1))))
            }
            MorphMode::Facing => {
                if f32::from(self.scroll.bounds().size.height) <= 0.0 {
                    return None;
                }
                let guard = self.paged_layout_cell.borrow();
                let layout = guard.as_ref()?;
                if layout.rows == 0 {
                    return None;
                }
                let zoom = self.zoom.max(0.01);
                let scroll_y = f32::from(-self.scroll.offset().y);
                let vh = f32::from(self.scroll.bounds().size.height);
                let scroll_y_fit = -(scroll_y.max(0.0) / zoom);
                let vh_fit = vh / zoom;
                crate::pdf::layout::paged_visible_pages(
                    layout,
                    scroll_y_fit,
                    vh_fit,
                    self.dims.len(),
                )
            }
            MorphMode::Grid => {
                let (vw, vh) = self.grid_viewport_opt(window)?;
                let layout = grid_layout(
                    self.grid_layout_dims(),
                    self.grid_card_width(),
                    GRID_GAP,
                    GRID_PADDING,
                    vw,
                );
                if layout.rows == 0 {
                    return None;
                }
                let offset = f32::from(-self.grid_scroll.offset().y);
                grid_visible_range(&layout, offset, vh)
            }
        }
    }

    /// 页在**指定模式**的 root 覆盖层坐标显示矩形（唯一真源，K153 姿势）。
    ///
    /// 滚动容器的子元素 paint = 内容坐标 + 滚动 offset（gpui ScrollHandle prepaint/paint
    /// 经 `with_element_offset(scroll_offset)` 平移；todo 连续/Facing 各自的 DOM 在
    /// `build_visible_page_cards` 里 `snap_to_device(content_y + scroll_y) − scroll_y`
    /// 再叠 gpui 的 offset 平移）。故：
    /// - 连续：`x = column_left(wrap_w, pw) + x_zoom_offset + offset.x`，
    ///   `y = [snap(content_y + scroll_y) − scroll_y] + offset.y`（snap 与渲染同式，防
    ///   u→1 移除覆盖层 ±0.5px pop）；`w = page_width`、`h = display_height`。
    /// - Facing：`paged_display_rect`（水平按视口重算居中、含 x_zoom_offset）+ 同式 scroll 平移。
    /// - 网格：格盒原点 + **contain 放置矩形**（letterbox，评审必改——不用整个格盒），
    ///   视口整体下移 `GRID_TOOLBAR_H`，滚动平移用 `grid_scroll.offset()`。
    ///
    /// ⚠️ **几何不依赖该页有无位图**（2026-12-01，T4）：网格 contain 按
    /// **页原始纵横比**（`grid_layout_dims()`——旋转锚同源、格盒即按此纵横比保持卡高）而非
    /// 位图纵横比——占位页（无位图）与满密页共享同一 to_rect，占位→内容切换时页矩形不跳。
    fn mode_page_rect(
        &self,
        mode: MorphMode,
        page: usize,
        window: Option<&Window>,
    ) -> Option<Rect> {
        match mode {
            MorphMode::Continuous => {
                let dim = *self.dims.get(page)?;
                let pw = self.page_width();
                let wrap_w = f32::from(self.scroll.bounds().size.width).max(pw + 2.0 * PAGE_PAD_X);
                let content_x = column_left(wrap_w, pw) + self.x_zoom_offset;
                let content_y = *self.page_tops.get(page)?;
                let w = pw;
                let h = display_height(dim, pw);
                let offx = f32::from(self.scroll.offset().x);
                let offy = f32::from(self.scroll.offset().y);
                let scroll_y = -offy;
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
            MorphMode::Facing => {
                let rect = self.paged_display_rect(page)?;
                let offx = f32::from(self.scroll.offset().x);
                let offy = f32::from(self.scroll.offset().y);
                let scroll_y = -offy;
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
            MorphMode::Grid => {
                let (vw, _) = self.grid_viewport_opt(window)?;
                let layout = grid_layout(
                    self.grid_layout_dims(),
                    self.grid_card_width(),
                    GRID_GAP,
                    GRID_PADDING,
                    vw,
                );
                let (x, y, w, h) = layout.cell_rect(page)?;
                let offx = f32::from(self.grid_scroll.offset().x);
                let offy = f32::from(self.grid_scroll.offset().y);
                // 网格卡 contain 放置（2026-12-01 → dims 纵横比，2026-12-01 评审 K224 修正注释）：
                // 格盒本身按页纵横比定卡高（grid_layout cell_h = cell_w × h/w），故以
                // `grid_layout_dims` 纵横比 contain === 整格盒（数学恒等）——本函数只决定
                // 「页 div 矩形」几何，不依赖该页有无位图/位图纵横比（T4：占位↔内容不跳）。
                // 与 body `build_grid_cards`（grid.rs:307-311，按 thumb 纵横比 contain）的一致
                // 性分两态：① 非旋转页 thumb 纵横比 == dims == 整格盒 → body contain == 本
                // to_rect 整格盒，逐位一致；② 旋转页 thumb = 旋转后纵横比 ≠ 网格锚（旋转前）
                // 纵横比 → body 对已旋转 thumb 按其自身纵横比 letterbox，本 to_rect 仍是锚
                // 整格盒——最终同位由渲染端 overlay img `object-fit: contain` 在格盒内同样
                // letterbox 兑现（摘罩帧 == body `pdf-grid-thumb`，零 snap，见 render/mod.rs）。
                let (rx, ry, rw, rh) = if let Some(d) = self.grid_layout_dims().get(page).copied() {
                    contain_rect((0.0, 0.0, w, h), d.0, d.1)
                } else {
                    (0.0, 0.0, w, h)
                };
                // 网格卡自身带 `border_1()`（render/grid.rs build_grid_cards）：内容盒原点 =
                // 格盒原点 + 边框（1px）。形态变换的可见位图目标 = 「格盒 + 边框 + contain
                // 放置矩形 + 视口工具栏偏移」——端点对齐真实 `pdf-grid-thumb-{i}` 的像素位，
                // 防 u→1 移除覆盖层时 ±1px pop（K143：几何断言先注释演算再落值）。
                const GRID_CARD_BORDER: f32 = 1.0;
                Some(Rect {
                    x: x + GRID_CARD_BORDER + rx + offx,
                    y: GRID_TOOLBAR_H + y + GRID_CARD_BORDER + ry + offy,
                    w: rw,
                    h: rh,
                })
            }
        }
    }

    /// 页在指定模式的源位图（形态变换用缓存位图）：网格 = `grid_thumbs[i].image`；
    /// 阅读 = `page_base_image` 底图链（当前密度封面 → 旧密度封面桥 → 走廊 → 中清 → 缩略）。
    fn morph_source_image(&self, page: usize, mode: MorphMode) -> Option<Arc<RenderImage>> {
        match mode {
            MorphMode::Grid => {
                // 上屏判据（2026-12-01 与 body grid 卡同一 `grid_thumb_displayable`）：足密恒上屏、
                // 风暴期 latch 过的欠密 QUICK 也上屏；纯低清未显示过 → `None`（该页以占位条目进
                // 会话，不把低清放大画进覆盖层——与 body 白占位一致）。
                if self.grid_thumb_displayable(page) {
                    self.grid_thumbs.get(&page).map(|t| t.image.clone())
                } else {
                    None
                }
            }
            _ => {
                let slot = self.slots.get(page)?;
                super::render::page_base_image(
                    slot.cover.as_ref(),
                    slot.prev_cover.as_ref(),
                    slot.prefetch_cover.as_ref(),
                    slot.mid.as_ref(),
                    slot.thumb.as_ref(),
                )
            }
        }
    }

    /// **捕捉**（`set_page_mode` / `set_grid_mode` 开头、翻转前）：按当前模式可见带取页、
    /// 算 `from_rect` + 源位图建会话。缺位图 / 带空 / 布局未就绪 / gate 不过 → 不建会话
    /// （回落既有 root 淡入，行为逐字节不变）。
    ///
    /// **Folio 实时续接**（2026-11-30 忠实重构）：已有进行中会话（快速连点重切）时先 `take`
    /// 旧会话——新会话的 from_rect / opacity / 页图**沿用旧会话每页当前实时插值几何**
    /// （Folio transition.rs 语义，新 from = 上一过渡的实时插值位置，非模式终值），消除
    /// 「终值起跳→回跳」卡顿；旧会话未续接页的图入回收。
    pub(super) fn begin_mode_morph(&mut self, cx: &mut Context<Self>) {
        if !self.should_run_morph(cx) {
            return;
        }
        if self.dims.is_empty() || self.slots.len() != self.dims.len() {
            return;
        }
        let from_mode = self.current_morph_mode();
        let Some(band) = self.mode_visible_band(from_mode, None) else {
            return; // 滚动容器未布局 → 不建会话（fallback 淡入）。
        };
        let (s, e) = band;
        if e < s {
            return;
        }
        let old_morph = self.morph.take();
        let mut pages = Vec::new();
        for page in s..=e {
            if page >= self.dims.len() {
                break;
            }
            // 旧会话含该页 → 续接其实时插值几何（rect/opacity/from_visible/页图）；
            // 否则按当前模式现捕（from = 当前模式静态矩形）。
            let live = old_morph
                .as_ref()
                .and_then(|om| om.pages.iter().find(|p| p.page == page));
            let (from_rect, opacity, from_visible, img) = if let Some(op) = live {
                (op.rect, op.opacity, op.from_visible, op.img.clone())
            } else {
                let Some(img) = self.morph_source_image(page, from_mode) else {
                    continue; // 缺位图页跳过该页（捕捉侧；resolve 侧会补占位条目，见 resolve）
                };
                let Some(from_rect) = self.mode_page_rect(from_mode, page, None) else {
                    continue;
                };
                (from_rect, 1.0, true, Some(img))
            };
            pages.push(MorphPage {
                page,
                from_rect,
                to_rect: None,
                rect: from_rect,
                from_visible,
                to_visible: true,
                opacity,
                img,
            });
        }
        if pages.is_empty() {
            // 无可动画页 → 不建会话（fallback 淡入）；被 take 的旧会话图入回收（剔除与 body
            // 槽位共享 Arc 者，防 drop_image 误毁 body 纹理，评审 nits#1）。
            if let Some(om) = old_morph {
                let shared = self.morph_body_shared_pages(&om.pages);
                self.pending_drops.extend(
                    om.pages
                        .into_iter()
                        .filter(|p| !shared.contains(&p.page))
                        .filter_map(|p| p.img),
                );
            }
            return;
        }
        // 旧会话未续接页（不在新带 / 未复用）的图入回收（同样剔除 body 共享 Arc）；续接页由
        // 新会话继续持有其 Arc。
        let taken: std::collections::HashSet<usize> = pages.iter().map(|p| p.page).collect();
        if let Some(om) = old_morph {
            let shared = self.morph_body_shared_pages(&om.pages);
            self.pending_drops.extend(
                om.pages
                    .into_iter()
                    .filter(|p| !taken.contains(&p.page) && !shared.contains(&p.page))
                    .filter_map(|p| p.img),
            );
        }
        self.morph = Some(ModeMorph {
            pages,
            started: cx.background_executor().now(),
            resolved: false,
            reveal_pending: false,
        });
    }

    /// **解析 to_rects**（首新帧，`restore_pending` 之后 / 网格布局之后就绪时）：按翻转后的
    /// 新模式 + 最终滚动现算每个既有页的 `to_rect` + `to_visible`，并补「新带内全部页」
    /// （有图做位图条目、无图做**占位条目**，opacity 0→e 淡入）。resolved 置位前 pump 保持
    /// rect = from_rect。
    /// 幂等：已 resolved 早退；布局未就绪（首帧）→ 下帧重试。可被多个挂点重复调用。
    /// 实现：把会话 `take` 出再算（对 `self` 的不可变读不与持有 `self.morph` 的借用互斥）。
    pub(super) fn resolve_mode_morph(&mut self, window: &Window) {
        let Some(mut morph) = self.morph.take() else {
            return;
        };
        if morph.resolved {
            self.morph = Some(morph);
            return;
        }
        let mode = self.current_morph_mode();
        let Some((bs, be)) = self.mode_visible_band(mode, Some(window)) else {
            self.morph = Some(morph);
            return; // 布局未就绪（阅读滚动容器未布局 / 网格首帧）→ 下帧重试。
        };
        let be = be.min(self.dims.len().saturating_sub(1));
        for pg in morph.pages.iter_mut() {
            if pg.page <= be
                && let Some(to) = self.mode_page_rect(mode, pg.page, Some(window))
            {
                pg.to_rect = Some(to);
            }
            pg.to_visible = pg.page >= bs && pg.page <= be;
        }
        // 补进场页（**新带内全部页**，2026-12-01）：`from_rect == to_rect` →
        // 几何**合成恒等**（无位移/缩放，mix 恒为终点），其动画仅是 opacity 0→e 淡入。页从未
        // 在屏、无处可飞，「淡入」等效于在覆盖层内于目标位置呈现（对用户近不可感知的透明度
        // 渐变）。**不再 `continue` 跳过无位图页**：无图页建**占位条目**（`img = None`、
        // from_visible=false）——overlay 先画浅色占位白卡（随 opacity 淡入），该页满密内容
        // 就绪后下一帧起改画满密内容（同插值矩形，几何不跳）——T1/T2 判别：撤本修改
        // （`is_some()` 过滤/跳过）→ 无位图页不在会话、占位元素缺席 → 红。
        let have: std::collections::HashSet<usize> = morph.pages.iter().map(|p| p.page).collect();
        for page in bs..=be {
            if have.contains(&page) {
                continue;
            }
            let img = self.morph_source_image(page, mode); // Option：无图 → 占位条目
            let Some(to) = self.mode_page_rect(mode, page, Some(window)) else {
                continue;
            };
            morph.pages.push(MorphPage {
                page,
                from_rect: to,
                to_rect: Some(to),
                rect: to,
                from_visible: false,
                to_visible: true,
                opacity: 0.0,
                img,
            });
        }
        morph.resolved = true;
        self.morph = Some(morph);
    }

    /// **每帧泵**（`ensure_window` 顶部，阅读 + 网格两分支都经过）。Folio 忠实重构时间线：
    /// - `[0, 320)` 几何窗：`e = smoothstep(u)`（`u = dt/320ms`）逐分量 mix from_rect → to_rect；
    ///   **body 从不抑制**（下层的最终布局被不透明遮罩盖住 = 单影），其 base/瓦片由常态调度
    ///   持续预取（Folio sync 前移）——揭示时 body 已就绪。
    /// - 几何完成（`resolved` 后，320ms）→ **揭罩重绑**：每帧把「当前密度 cover_now 就绪」的页
    ///   **本帧单独重绑**为 body 当前页同一位图 Arc（`morph_body_current_density_cover`，绝不
    ///   绑 prefetch/mid/thumb 低档——揭幕糊根因）；带内全部就绪 → 置 `reveal_pending`（满密
    ///   重绑）；**cap（[`MORPH_AUTO_REVEAL_MS`] == 几何时长，本线 C「几何完成即揭罩」）到点**
    ///   未就绪页也以 `morph_body_base_bitmap`（任意档、与 body 此刻底图同 Arc）有界重绑
    ///   （零 pop）→ 置
    ///   `reveal_pending` → 下一帧整会话摘除：摘下瞬间 overlay 末帧 == body 首帧**同一缓存
    ///   同一对象**、逐像素一致、零质量 pop（硬揭示，Folio 无交叉淡化；不再 freeze+pop 两段）。
    /// - 未就绪卡：揭罩后可见 body 以「第 N 页」占位 + 常态调度继续级联填充（用户已接受），
    ///   overlay 到点即摘、不 hold 露空白。
    pub(super) fn pump_mode_morph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut morph) = self.morph.take() else {
            return;
        };
        let now = cx.background_executor().now();
        let dt_ms = now.duration_since(morph.started).as_secs_f32() * 1000.0;
        let geom_done = dt_ms >= MODE_MORPH_MS;
        let ug = (dt_ms / MODE_MORPH_MS).clamp(0.0, 1.0);
        let eg = ease_smoothstep(ug);
        if morph.reveal_pending {
            // 摘除帧：再重绑一次（覆盖 hold 期间才到达的位图），overlay 末帧与 body 首帧
            // 逐像素一致后整会话摘除。
            for pg in morph.pages.iter_mut() {
                if let Some(base) = self.morph_body_base_bitmap(pg.page) {
                    pg.img = Some(base);
                }
            }
            // 只 drop **overlay 独自持有**（未与 body 共享 Arc）的图——重绑为 body 同源者由
            // body 持续显示，drop_image 会连 body 显示纹理一起毁（不可 drop）。
            let body_shared = self.morph_body_shared_pages(&morph.pages);
            self.pending_drops.extend(
                morph
                    .pages
                    .into_iter()
                    .filter(|p| !body_shared.contains(&p.page))
                    .filter_map(|p| p.img),
            );
            return;
        }
        // **揭罩重绑**（2026-11-30 密度感知重构 + 本线 C cap==几何时长）：几何完成 + resolve
        // 后，每帧把「已就绪当前密度封面」的页本帧单独重绑为 body 同一位图 Arc（只绑
        // cover_now / 网格 thumb，绝不绑 prefetch/mid/thumb 低档——揭幕糊根因）；带内全部
        // 就绪即提前置 reveal_pending；cap（[`MORPH_AUTO_REVEAL_MS`] == 几何完成时刻）到点
        // 未就绪页也以 `morph_body_base_bitmap`（任意档、与 body 此刻底图同 Arc）有界重绑→
        // 置 reveal_pending → 下一帧整会话一次无痕摘除（overlay 末帧 == body 首帧同 Arc，
        // 不再 freeze+pop 两段）。重绑的幂等去重 = Arc 恒等（已绑定 body 同源 Arc 即跳过，
        // 免每帧无谓克隆）。
        let cap = dt_ms >= MORPH_AUTO_REVEAL_MS;
        if geom_done && morph.resolved {
            for pg in morph.pages.iter_mut() {
                let bind = if cap {
                    // cap 到点（几何完成即揭罩）：任意档兜底（与 body 此刻底图同 Arc，零 pop）。
                    self.morph_body_base_bitmap(pg.page)
                } else {
                    self.morph_body_current_density_cover(pg.page)
                };
                if let Some(base) = bind {
                    if pg
                        .img
                        .as_ref()
                        .is_some_and(|cur| std::ptr::eq(Arc::as_ptr(cur), Arc::as_ptr(&base)))
                    {
                        continue;
                    }
                    pg.img = Some(base);
                }
            }
            // 揭幕完成 = 带内全部页「当前密度 cover_now」就绪（滚动循环本帧已把它们全部
            // 重绑为 cover_now → 就绪 ⇔ 全部重绑）；cap 到点强制揭罩（未就绪页以上方
            // 任意档重绑，body 以「第 N 页」占位 + 常态调度继续级联填充，用户已接受）。
            if self.morph_reveal_ready() || cap {
                morph.reveal_pending = true;
            }
        }
        // **cap 强制揭罩（与 resolved 解耦，2026-11-30 评审健壮性）**：病理性 resolve 永不
        // 成功（如目标网格 `grid_scroll` 恒未布局/零尺寸）时，cap 若被收进 `resolved` 门内 →
        // 会话永不摘除 + `on_next_frame` 每帧续拍 = 无限帧生成（K12 违例）+ 覆盖层卡死。
        // 此处 cap 在 resolved 门外：无论 resolve 与否，到点（== 几何完成 320ms，本线 C）即
        // 把各页按 `morph_body_base_bitmap`（任意档）重绑后置 `reveal_pending`，下一帧整会话
        // 摘除——几何完成即揭罩的强制语义 + resolve 失败时的 K12 退路。

        if cap && !morph.reveal_pending {
            for pg in morph.pages.iter_mut() {
                if let Some(base) = self.morph_body_base_bitmap(pg.page) {
                    if pg
                        .img
                        .as_ref()
                        .is_some_and(|cur| std::ptr::eq(Arc::as_ptr(cur), Arc::as_ptr(&base)))
                    {
                        continue;
                    }
                    pg.img = Some(base);
                }
            }
            morph.reveal_pending = true;
        }
        for pg in morph.pages.iter_mut() {
            let rect = if geom_done {
                pg.to_rect.unwrap_or(pg.from_rect) // 几何到位后冻结 to_rect（hold/重绑期不再动）
            } else if let Some(t) = pg.to_rect {
                mix_rect(pg.from_rect, t, eg)
            } else {
                pg.from_rect // 未 resolve → 保持 from（几何不动）
            };
            pg.rect = rect;
            pg.opacity = if pg.from_visible && pg.to_visible {
                1.0
            } else if pg.from_visible {
                1.0 - eg
            } else {
                eg
            };
        }
        self.morph = Some(morph);
        // ⚠️ 2026-11-30 真机修复：不能只在 draw 相位 `cx.notify()` 保帧——gpui 的
        // notify/refresh 在 draw（/prepaint）相位内对**静止窗口**不保证调度下一帧（本仓
        // P4-2 同款实测：md_wy 滚动同步曾「内容冻结、鼠标一动突然跳」，markdown_
        // wysiwyg/element/mod.rs；根因 = refresh 只在其 `draw_phase == None` 即 draw 之外
        // 才 set_dirty）；本路径恰是唯一「无其它帧源」的退出出口（网格→阅读同位置：
        // 页面模式不变 → 无布局重建、无滚动、已 settle、零瓦片在途 → 除 pump 外无任何
        // 对象续帧），notify 失效即覆盖层永久钉住旧网格图，只有输入事件才强制一帧。
        // 改走 gpui 动画同款「on_next_frame 续拍」：`Context::on_next_frame` 登记「下一帧
        // 通知本 view」，其内部 `window.on_next_frame`（window.rs）会 `schedule_frame()` +
        // `wake_platform()` 显式制造帧需求——即使窗口静止也强制下一平台帧，投递时（已出
        // draw）notify 有效 → 强制续拍直到会话摘除；摘除后不再登记 → 收敛即静止，不
        // 持续逐帧重绘（K12）。与 `Window::request_animation_frame` 等效但**不要求 paint
        // 上下文**（后者 `current_view()` 只在 paint/prepaint 可用，direct-pump 测试会
        // panic）。
        cx.on_next_frame(window, |_this, _window, cx| {
            cx.notify();
        });
    }

    /// 揭幕门（纯函数）：**to 可见带全部页**的「当前密度 cover」是否就绪——body 恒渲染被
    /// 不透明遮罩盖住、揭示 = 摘遮罩；必须等每页到**当前目标密度**（不是任一档低清）才摘，
    /// 否则 body 露「旧密度拉伸 / 加载中」帧（揭幕糊 + 完成闪跳根因判据）。判据 =
    /// 阅读分支 = [`Self::morph_reading_reveal_ready`]（cover_now **或**当前密度瓦片组齐，
    /// D1 高倍兜底）、网格 = thumb/任一 cover；未就绪 → hold（逐页滚动重绑中，几何已冻结
    /// to_rect、overlay 原图顶满兜底）。
    fn morph_reveal_ready(&self) -> bool {
        if self.dims.is_empty() {
            return false;
        }
        let Some((bs, be)) = self.mode_visible_band(self.current_morph_mode(), None) else {
            return false; // 可见带未知（网格首帧/滚动容器未布局）→ 暂不就绪（hold 兜底）
        };
        (bs..=be).all(|p| self.morph_reading_reveal_ready(p))
    }

    /// 阅读分支揭幕就绪（D1 配套，K201/K173 判别）：cover_now **或** 当前密度瓦片组齐。
    /// D1 后高倍（`render_scale > COVER_DENSITY_EPS_ZOOM`）cap 截断封面不再当 cover_now →
    /// [`Self::morph_body_current_density_cover`] 恒 None → 若只按 cover_now 判就绪则阅读侧
    /// morph 早于几何完成（320ms）的**提前揭**会失效（只能靠 cap [`MORPH_AUTO_REVEAL_MS`] ==
    /// 几何时长到点兜底，提前揭 = 白等 320ms 观感）。兜底：当前密度瓦片（`tile_scale ≈ scale`）
    /// 对可见带**整组就绪**（与
    /// render/continuous.rs `group_complete` 同源同式，同一 `page_visible_rect` +
    /// `visible_tile_range_axis` + `tile_range_all_in_slot` 数学）→ body 已是 1:1 锐瓦片，
    /// 揭幕零糊（宁糊不混 → 整组原子换，与 D1 渲染门同口径）。网格分支不受影响：
    /// `morph_body_current_density_cover` 网格侧 = thumb/任一 cover → 首分支恒真。
    fn morph_reading_reveal_ready(&self, page: usize) -> bool {
        if self.morph_body_current_density_cover(page).is_some() {
            return true; // 既有 cover_now 路径（低/中倍同密度；网格分支恒真）
        }
        let Some(slot) = self.slots.get(page) else {
            return false;
        };
        let Some(dim) = self.dims.get(page).copied() else {
            return false;
        };
        let card_w = self.page_card_display_w(page);
        let scale = render_scale(card_w, self.scale_factor, dim.0);
        if (slot.tile_scale - scale).abs() > 1e-4 || slot.tiles.is_empty() {
            return false;
        }
        // 可见组齐判定：与 render/continuous.rs `group_complete` 同源同式（同一数学，
        // 卡宽 = `page_card_display_w`、wrap 宽 = `mode_page_rect` 同口径）。
        let scroll_y = f32::from(-self.scroll.offset().y);
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let page_width = self.page_width();
        let wrap_w = f32::from(self.scroll.bounds().size.width).max(page_width + 2.0 * PAGE_PAD_X);
        let bmp = page_bitmap_size(dim, scale);
        let disp_h = display_height(dim, card_w);
        self.page_visible_rect(page, scroll_y, viewport_h, card_w, wrap_w)
            .and_then(|rect| {
                crate::pdf::layout::visible_tile_range_axis(
                    bmp,
                    card_w,
                    disp_h,
                    rect,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_MARGIN,
                    config::pdf::TILE_MARGIN_COL,
                )
            })
            .is_some_and(|(r0, c0, r1, c1)| {
                crate::pdf::layout::tile_range_all_in_slot(&slot.tiles, r0, c0, r1, c1)
            })
    }

    /// 页的 **body 此刻显示底图**（`page_base_image` 优先级链的**逐字节复刻**——与 body 页卡
    /// 渲染**同一 Arc**，含 render/continuous.rs `slot_cover_stale` 分支与 F4 走廊预取过滤）：
    /// 网格 = `grid_thumbs[p].image` 优先、缺失回退读侧槽位 cover 链（cover → mid →
    /// prefetch_cover → thumb，与 `build_grid_cards` 批G1 跨模式底图复用同口径）；
    /// 阅读 = ①当前密度封面（cover_now）→ ②旧密度封面拉伸兜底（prev_cover 或 stale cover，
    /// 与 continuous.rs `cover_stale` 同式）→ ③空闲预取走廊封面（当前密度 cover 在位时隐藏，
    /// 与 `slot_prefetch` 过滤同式）→ ④中清 → ⑤缩略。
    /// ⚠️ **D2 高倍过渡活基（`zoom_base`）不进本单张位图链**（2026-11-30）：zoom_base 是
    /// **多片无缝马赛克**（`Vec<TileSlot>`），本函数与 overlay 页图都是**单张 `Arc<RenderImage>`**
    /// 类型无法承载；body 页卡（`build_visible_page_cards`）在 zoom_base 活跃时已按马赛克渲染
    /// ——morph 覆盖层盖住 body 期间仅 ~320ms，其飞行页图回落到本单张链（cover_now →
    /// prev_cover 4.0）与 D2 前行为逐字节一致、无回归；揭示门
    /// （`morph_reading_reveal_ready` 的瓦片组齐兜底）不依赖 zoom_base，settle 新全密瓦片组齐
    /// 即正常揭幕、不 hold 死。故此处保持单张链不变（改动会破坏 MorphPage.img 类型契约）。
    /// 逐页滚动揭幕重绑（overlay 页图置为同源）/ cap 到点兜底（几何完成即揭罩）/ 就绪门 /
    /// body-shared 守卫共用。
    fn morph_body_base_bitmap(&self, page: usize) -> Option<Arc<RenderImage>> {
        if self.grid_mode {
            self.morph_grid_body_base(page)
        } else {
            let slot = self.slots.get(page)?;
            let dim = *self.dims.get(page)?;
            let card_w = self.page_card_display_w(page);
            let sf = self.scale_factor;
            // 与 build_visible_page_cards 逐行同式（continuous.rs:112-156）；cover_now 判定
            // 与 continuous.rs `slot_cover` 同用 `cover_serves_scale`（D1 渲染门同源，防 K153
            // 两路分叉）——高倍 cap 截断糊封面不当作当前密度（见 `cover_serves_current_density`）。
            let scale = render_scale(card_w, sf, dim.0);
            let slot_cover = if super::render::cover_serves_current_density(slot.cover_scale, scale)
            {
                slot.cover.clone()
            } else {
                None
            };
            let slot_cover_stale = if slot_cover.is_some() || slot.cover_scale.abs() <= 1e-4 {
                None
            } else {
                slot.cover.clone()
            };
            let slot_prefetch = slot.prefetch_cover.clone().filter(|_| {
                slot.cover.is_none()
                    || (slot.cover_scale - cover_scale(dim, card_w, sf)).abs() > 1e-4
            });
            let cover_stale = slot.prev_cover.as_ref().or(slot_cover_stale.as_ref());
            super::render::page_base_image(
                slot_cover.as_ref(),
                cover_stale,
                slot_prefetch.as_ref(),
                slot.mid.as_ref(),
                slot.thumb.as_ref(),
            )
        }
    }

    /// **当前目标密度 cover_now**（逐页揭幕门判据，纯函数）：阅读分支复用
    /// render/continuous.rs `slot_cover` 同式密度相等（`|cover_scale − cover_scale(dim,
    /// card_w, sf)| ≤ 1e-4` 才有值），`card_w` 按目标模式 = `page_card_display_w`
    /// （Continuous = `page_width` / Facing = `paged_display_rect.w` = cell 宽 × zoom）；
    /// 网格分支 = **足密 grid thumb**（欠密 thumb → 槽位链或 None，2026-12-01 欠密门）或任一
    /// cover（≥thumb 密度可接受，网格揭幕恒不糊）。
    /// 逐页滚动揭幕**只持本函数返回值**（current-density cover / grid thumb），杜绝把
    /// prefetch/mid/thumb 低档钉上 overlay（揭幕糊 + 块状振动根因）。
    fn morph_body_current_density_cover(&self, page: usize) -> Option<Arc<RenderImage>> {
        if self.grid_mode {
            self.morph_grid_body_base(page)
        } else {
            let slot = self.slots.get(page)?;
            let dim = *self.dims.get(page)?;
            let card_w = self.page_card_display_w(page);
            // D1 渲染门同源（与 continuous.rs `slot_cover` / `morph_body_base_bitmap` 一致）：
            // 高倍 cap 截断糊封面**不**当作 cover_now（`cover_serves_scale` 刃语义），低倍
            // 等值判定逐值不变。
            let scale = render_scale(card_w, self.scale_factor, dim.0);
            if super::render::cover_serves_current_density(slot.cover_scale, scale) {
                slot.cover.clone()
            } else {
                None
            }
        }
    }

    /// 网格 body 此刻显示底图（**同一上屏判据**，2026-12-01）：grid thumb 满足
    /// [`Self::grid_thumb_displayable`]（足密 ∨ 风暴 latch）才作 body 显示底图返回；欠密未显示
    /// 过（QUICK 0.5× 待满密）→ 继续槽位链（cover → mid → prefetch_cover → thumb）——与 body
    /// `build_grid_cards`（grid.rs 欠密门）同一判据，防摘罩 overlay==body 不一致/pop。
    /// `pub(super)`：`morph base == body build` 同源封口测试（`grid_display_morph_base_same_source`）
    /// 经此读取 morph 侧判据结果与 body 显示层对拍。
    pub(super) fn morph_grid_body_base(&self, page: usize) -> Option<Arc<RenderImage>> {
        if self.grid_thumb_displayable(page)
            && let Some(t) = self.grid_thumbs.get(&page)
        {
            return Some(t.image.clone());
        }
        let slot = self.slots.get(page)?;
        slot.cover
            .as_ref()
            .or(slot.mid.as_ref())
            .or(slot.prefetch_cover.as_ref())
            .or(slot.thumb.as_ref())
            .cloned()
    }

    /// 该页网格目标显示矩（**设备 px**）下界：`cell_rect`（当前网格布局）× 缩略图纵横比
    /// contain 显式 rect × scale_factor——与 body `build_grid_cards` 的 `rc × scale_factor`
    /// 同几何同口径（同一「卡显示设备像素」）。无网格布局 / 无缩略图 → `None`。
    fn grid_thumb_display_need(&self, page: usize) -> Option<(f32, f32)> {
        let thumb = self.grid_thumbs.get(&page)?;
        let vw = self.grid_zoom_viewport_w();
        if vw <= 0.0 {
            return None;
        }
        let layout = grid_layout(
            self.grid_layout_dims(),
            self.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        let (_x, _y, w, h) = layout.cell_rect(page)?;
        let s = thumb.image.size(0);
        let (iw, ih) = (s.width.0 as f32, s.height.0 as f32);
        let (_rx, _ry, rw, rh) = contain_rect((0.0, 0.0, w, h), iw, ih);
        let sf = self.scale_factor.max(1.0);
        Some((rw * sf, rh * sf))
    }

    /// 网格缩略图是否足密（2026-12-01 与 body grid 卡同一欠密门）：`thumb` 原生设备像素 ≥
    /// 网格目标格盒显示设备像素才为 `true`（FULL 恒满足、QUICK 0.5× 恒拒）。
    fn grid_thumb_sharp_for_page(&self, page: usize) -> bool {
        let Some(thumb) = self.grid_thumbs.get(&page) else {
            return false;
        };
        let Some((need_w, need_h)) = self.grid_thumb_display_need(page) else {
            return false;
        };
        let s = thumb.image.size(0);
        crate::pdf::layout::image_sharp_for_display(
            s.width.0 as f32,
            s.height.0 as f32,
            need_w,
            need_h,
        )
    }

    /// 网格卡「此缩略图可否上屏」**统一判据**（2026-12-01 修复；body build 与 morph 基线同源，
    /// 防两路再分叉，K153 封口）：足密恒上屏；已被 latch 的欠密 QUICK（风暴期显示过，见
    /// [`PdfViewer::grid_thumb_latched`]）也上屏；纯低清未显示过 → 白占位。`pub(super)`：
    /// `render/grid.rs` 卡构建与 `view::tests` 封口测试共用。
    pub(super) fn grid_thumb_displayable(&self, page: usize) -> bool {
        self.grid_thumb_sharp_for_page(page) || self.grid_thumb_latched.contains(&page)
    }

    /// 网格低清缩略图「不放大」门（T6/T7 判别）：绘制矩形（`pg.rect`，root 覆盖层逻辑 px ×
    /// scale_factor → 设备 px）≤ 缩略图原生像素尺寸（`image.size(0)` 设备 px）时才返回该低清
    /// 网格缩略图——近最终卡位 downscale 锐利；飞行期大插值矩形把 0.5× 缩略图放大上屏 = 发糊
    /// （用户「不要低清直接等满密」决策），返回 None → 白卡等满密 cover_now。
    ///
    /// 单位口径（K177：先注释演算再落值）：`RenderImage::size(0)` 返回设备 px；`pg.rect` 为
    /// 逻辑 px → × scale_factor 归一到设备 px 再比（`scale_factor` 恒 ≥1，测试 1.0）。
    fn morph_grid_thumb_sharp_within(&self, pg: &MorphPage) -> Option<Arc<RenderImage>> {
        let thumb = self.grid_thumbs.get(&pg.page)?;
        let s = thumb.image.size(0);
        let (native_w, native_h) = (s.width.0 as f32, s.height.0 as f32);
        let sf = self.scale_factor.max(1.0);
        let (draw_w, draw_h) = (pg.rect.w * sf, pg.rect.h * sf);
        (draw_w <= native_w && draw_h <= native_h).then(|| thumb.image.clone())
    }

    /// **每帧 overlay 页内容决策**（2026-12-01 白卡流水线两回归修复，K201 T5/T6/T7 判别）：
    /// **逐帧重读 body 同源内容**（不依赖 resolve 一次性快照/`pg.img`）到当前插值矩形。
    ///
    /// 目标 = 每帧每页从候选里选「既不清糊也不闪白」的（用户两反馈，策略见下）：
    /// - **摘罩帧**（`reveal_pending`）→ 逻辑保持（K224/④）：cover_now（pump 已本帧重绑为
    ///   body 同源 Arc）→ 回落 `pg.img`（同源 / cap 任意档底图）：唯一允许低档的帧，保证
    ///   overlay 末帧 == body 首帧逐像素一致、零 pop。
    /// - **非摘罩帧**：
    ///   ① 满密优先：阅读 = 当前密度 cover_now；网格 = **读侧高清底图链优先**
    ///      （slot.cover → prev_cover → prefetch_cover → mid → thumb，与 body 网格 批G1 /
    ///      `morph_body_base_bitmap` 同源但**无 grid thumb 抢占**）——把真正的高清盖页优先，
    ///      飞行期不把 0.5× 网格缩略图放大画进大插值矩形（单/双→网格发糊根因回归）。
    ///   ② cover_now 无、但有捕获快照（原可见页）→ 显示 `pg.img`（本批前恒画行为 = 消除闪屏
    ///      回归：单/双切换改目标密度 → 缓存封面密度不匹配 cover_now=None，原本有内容的页
    ///      不得闪成白卡，回落捕获快照——适度过密差，用户已言明本批前不闪）。
    ///   ③ 两者都无（真·新进页）：阅读布局白卡等 cover_now（既有行为）；网格布局欠密度不变糊
    ///      ——低清 thumb 仅在绘制矩形 ≤ 原生（不放大、近最终卡位 downscale 锐利）时显示，
    ///      放大则白卡等满密（[`Self::morph_grid_thumb_sharp_within`]）。
    pub(crate) fn morph_overlay_page_content(
        &self,
        pg: &MorphPage,
        reveal_pending: bool,
    ) -> MorphOverlayContent {
        if reveal_pending {
            if let Some(img) = self.morph_body_current_density_cover(pg.page) {
                return MorphOverlayContent::Image(img);
            }
            if let Some(img) = pg.img.clone() {
                return MorphOverlayContent::Image(img);
            }
            return MorphOverlayContent::Placeholder;
        }
        let high = if self.grid_mode {
            // 网格飞行期读侧高清链优先（替代低清 grid thumb，防放大发糊）；末档
            // slot.thumb 未做放大门——接受 ~2.3× 级短暂欠密（边缘 L0 页），换「不闪白卡」。
            self.slots.get(pg.page).and_then(|slot| {
                slot.cover
                    .as_ref()
                    .or(slot.prev_cover.as_ref())
                    .or(slot.prefetch_cover.as_ref())
                    .or(slot.mid.as_ref())
                    .or(slot.thumb.as_ref())
                    .cloned()
            })
        } else {
            self.morph_body_current_density_cover(pg.page)
        };
        if let Some(img) = high {
            return MorphOverlayContent::Image(img);
        }
        if let Some(img) = pg.img.clone() {
            return MorphOverlayContent::Image(img);
        }
        if self.grid_mode {
            if let Some(img) = self.morph_grid_thumb_sharp_within(pg) {
                return MorphOverlayContent::Image(img);
            }
        }
        MorphOverlayContent::Placeholder
    }

    /// 与 body 槽位**共享同位图 Arc** 的页集合：`drop_image` 会删 atlas 条目、连带毁掉 body
    /// 显示纹理（下帧自动重传自愈，但有一帧开销）——凡回收 overlay 图（揭幕摘除 / 取消 /
    /// 重切未续接 / 空带回退）都要剔除 body 共享 Arc，只 drop overlay **独自持有**的图（
    /// 口径 = [`Self::morph_body_base_bitmap`]，body 恒渲染当前底图；2026-11-30 评审 nits 统一）。
    fn morph_body_shared_pages(&self, pages: &[MorphPage]) -> std::collections::HashSet<usize> {
        pages
            .iter()
            .filter(|p| {
                p.img.as_ref().is_some_and(|i| {
                    self.morph_body_base_bitmap(p.page)
                        .is_some_and(|b| std::ptr::eq(Arc::as_ptr(i), Arc::as_ptr(&b)))
                })
            })
            .map(|p| p.page)
            .collect()
    }

    /// morph 会话是否「已 resolve 且 running」（交互取消的准入判定：pending 不取消，
    /// 防 `grid_click_commit` 同栈 `scroll_to_page` 时把刚建的过渡会话目标丢掉）。
    pub(super) fn morph_running_resolved(&self) -> bool {
        self.morph.as_ref().is_some_and(|m| m.resolved)
    }

    /// 取消过渡（交互直接操作）：会话摘除 + 图入回收路径 + 强制重绘（用新布局）。
    pub(super) fn cancel_mode_morph(&mut self, cx: &mut Context<Self>) {
        if self.cancel_mode_morph_quiet() {
            cx.notify();
        }
    }

    /// 取消过渡（无 cx 变体）：返回是否确有会话被摘除（供调用方决定是否 notify）。
    /// 用于 `scroll_to_page` / `set_zoom` 等只有 `&mut self` 的入口。
    /// 图入回收剔除与 body 槽位共享 Arc 者（评审 nits#1：防 `drop_image` 误毁 body 显示纹理）。
    pub(super) fn cancel_mode_morph_quiet(&mut self) -> bool {
        if let Some(m) = self.morph.take() {
            let shared = self.morph_body_shared_pages(&m.pages);
            self.pending_drops.extend(
                m.pages
                    .into_iter()
                    .filter(|p| !shared.contains(&p.page))
                    .filter_map(|p| p.img),
            );
            true
        } else {
            false
        }
    }

    /// 退出网格路径（`clear_grid_resources` 把 `grid_thumbs` drain 进 `pending_drops`）后调用：
    /// 把 morph 正在使用的图 Arc 从 `pending_drops` 剔出——防覆盖层画到一半纹理被 gpui
    /// `drop_image` 后再自动重传（有一帧开销/可能闪烁）。morph 收尾/取消时再统一入回收路径。
    pub(super) fn prune_morph_images_from_pending_drops(&mut self) {
        let Some(morph) = self.morph.as_ref() else {
            return;
        };
        self.pending_drops.retain(|arc| {
            !morph.pages.iter().any(|p| {
                p.img
                    .as_ref()
                    .is_some_and(|i| std::ptr::eq(Arc::as_ptr(i), Arc::as_ptr(arc)))
            })
        });
    }
}
