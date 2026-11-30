//! PDF 阅读器子模块：三模式（单列连续 / 双页 Facing / 网格）切换的**逐页形态变换动画**。
//!
//! 机制（2026-11-30 定稿，已通过探索 + 设计 + 对抗评审）：
//! - **捕捉 `begin_mode_morph`**：`set_page_mode` / `set_grid_mode` **开头、模式翻转前**调用，
//!   按「当前模式可见带」取页并算 `from_rect`（旧模式 + 旧滚动折算的 root 覆盖层坐标），
//!   reading 位图复用 `page_base_image` 底图链、网格位图 = `grid_thumbs[i].image`；
//!   缺位图页跳过；空文档 / 未加载 / 滚动容器未布局 / reduce_motion → 不建会话（回落淡入）。
//! - **解析 `resolve_mode_morph`**：不在捕捉时算 to_rects——首新帧 `ensure_window` 在
//!   `restore_pending` 之后（与 `container_w > 0` 同守卫）读**最终滚动**现算（Facing 布局
//!   重建与 refit 之后；网格分支经 `ensure_window_grid` / `render_pdf_grid` 挂点）。
//! - **泵 `pump_mode_morph`**：挂在 `ensure_window` 顶部（阅读 + 网格两分支都经过）。
//!   **Folio 忠实重构**时间线（2026-11-30 深研定稿；总时长 320ms 单一几何阶段，**无交叉淡化**
//!   ——柔混是发虚根因）：
//!   - `[0, 320ms)`：`e = smoothstep(u)`（`u = dt/320ms`）逐分量 mix from_rect → to_rect；
//!     **body 从不抑制**（下层最终布局被不透明遮罩盖住 = 单影），base/瓦片由常态调度持续
//!     预取（Folio sync 前移）——揭示时 body 已就绪；
//!   - 几何完成 → **逐页滚动揭幕**（`resolved` + 各页「当前密度 cover_now」就绪即本帧单独
//!     重绑为 body 同一位图 Arc——绝不绑 prefetch/mid/thumb 低档，揭幕糊根因）：带内全部页
//!     重绑（或追尾上限 [`MORPH_AUTO_REVEAL_MS`] 任意档兜底）→ 置 `reveal_pending`，下一帧
//!     整会话一次无痕摘除——摘下瞬间 overlay 末帧 == body 首帧同一缓存同一对象、逐像素
//!     一致、零质量 pop（硬揭示，Folio 无交叉淡化；不再 freeze+pop 两段）；
//!   - 未就绪 hold：几何冻结 to_rect、overlay 原图顶满、body 恒渲染被遮——永不露空白。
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
    /// `img` 供网格 contain 放置取位图纵横比（`None` = 退整个格盒）。
    fn mode_page_rect(
        &self,
        mode: MorphMode,
        page: usize,
        window: Option<&Window>,
        img: Option<&Arc<RenderImage>>,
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
                let (rx, ry, rw, rh) = if let Some(img) = img {
                    let sz = img.size(0);
                    let (iw, ih) = (sz.width.0 as f32, sz.height.0 as f32);
                    contain_rect((0.0, 0.0, w, h), iw, ih)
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
            MorphMode::Grid => self.grid_thumbs.get(&page).map(|t| t.image.clone()),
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
                    continue; // 缺位图页跳过该页
                };
                let Some(from_rect) = self.mode_page_rect(from_mode, page, None, Some(&img))
                else {
                    continue;
                };
                (from_rect, 1.0, true, img)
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
                        .map(|p| p.img),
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
                    .map(|p| p.img),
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
    /// 新模式 + 最终滚动现算每个既有页的 `to_rect` + `to_visible`，并补「新带内位图可用的
    /// 进场页」（opacity 0→e 淡入）。resolved 置位前 pump 保持 rect = from_rect。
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
                && let Some(to) = self.mode_page_rect(mode, pg.page, Some(window), Some(&pg.img))
            {
                pg.to_rect = Some(to);
            }
            pg.to_visible = pg.page >= bs && pg.page <= be;
        }
        // 补进场页（新带内有位图可用的页）：`from_rect == to_rect` → 几何**合成恒等**（无
        // 位移/缩放，mix 恒为终点），其动画仅是 opacity 0→e 淡入。页从未在屏、无处可飞，
        // 「淡入」实际等效于直接弹入（对用户近不可感知的透明度渐变，仅把入场点统一放进
        // 覆盖层呈现）；无位图页跳过（下帧由恢复的 body 直接呈现）。
        let have: std::collections::HashSet<usize> = morph.pages.iter().map(|p| p.page).collect();
        for page in bs..=be {
            if have.contains(&page) {
                continue;
            }
            let Some(img) = self.morph_source_image(page, mode) else {
                continue;
            };
            let Some(to) = self.mode_page_rect(mode, page, Some(window), Some(&img)) else {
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
    /// - 几何完成（`resolved` 后）→ **逐页滚动揭幕**：每帧把「当前密度 cover_now 就绪」的页
    ///   **本帧单独重绑**为 body 当前页同一位图 Arc（`morph_body_current_density_cover`，绝不
    ///   绑 prefetch/mid/thumb 低档——揭幕糊根因），未就绪页继续 hold 泵（`on_next_frame`
    ///   续帧）；带内全部页重绑（或追尾上限 [`MORPH_AUTO_REVEAL_MS`] 任意档兜底）→ 置
    ///   `reveal_pending` → 下一帧整会话摘除：摘下瞬间 overlay 末帧 == body 首帧**同一缓存
    ///   同一对象**、逐像素一致、零质量 pop（硬揭示，Folio 无交叉淡化；不再 freeze+pop 两段）。
    /// - 未就绪 hold：几何冻结 to_rect、overlay（原图）顶满、body 恒渲染被遮 —— 永不露空白。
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
                    pg.img = base;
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
                    .map(|p| p.img),
            );
            return;
        }
        // **逐页滚动揭幕**（2026-11-30 密度感知重构）：几何完成 + resolve 后，每帧把「已
        // 就绪当前密度封面」的页本帧单独重绑为 body 同一位图 Arc（只绑 cover_now / 网格
        // thumb，绝不绑 prefetch/mid/thumb 低档），未就绪页继续 hold；带内全部页就绪（或
        // 追尾上限强制兜底，任意档保零 pop 有界退路）→ 置 reveal_pending → 下一帧整会话
        // 一次无痕摘除（overlay 末帧 == body 首帧同 Arc，不再 freeze+pop 两段）。
        // 重绑的幂等去重 = Arc 恒等（已绑定 body 同源 Arc 即跳过，免每帧无谓克隆）。
        let cap = dt_ms >= MORPH_AUTO_REVEAL_MS;
        if geom_done && morph.resolved {
            for pg in morph.pages.iter_mut() {
                let bind = if cap {
                    // 追尾上限：任意档兜底（有界退路，宁瞬时低清也保零 pop）。
                    self.morph_body_base_bitmap(pg.page)
                } else {
                    self.morph_body_current_density_cover(pg.page)
                };
                if let Some(base) = bind {
                    if std::ptr::eq(Arc::as_ptr(&pg.img), Arc::as_ptr(&base)) {
                        continue;
                    }
                    pg.img = base;
                }
            }
            // 揭幕完成 = 带内全部页「当前密度 cover_now」就绪（滚动循环本帧已把它们全部
            // 重绑为 cover_now → 就绪 ⇔ 全部重绑）；追尾上限强制兜底。
            if self.morph_reveal_ready() || cap {
                morph.reveal_pending = true;
            }
        }
        // **追尾上限强制摘除（与 resolved 解耦，2026-11-30 评审健壮性）**：病理性 resolve
        // 永不成功（如目标网格 `grid_scroll` 恒未布局/零尺寸）时，旧实现的 cap 被收进
        // `resolved` 门内 → 会话永不摘除 + `on_next_frame` 每帧续拍 = 无限帧生成（K12 违例）
        // + 覆盖层卡死。此处 cap 在 resolved 门外：无论 resolve 与否，超上限即把各页按
        // `morph_body_base_bitmap`（任意档）重绑后置 `reveal_pending`，下一帧整会话摘除。
        // cap(470ms) 恒在 geom_done(320ms) 之后，正常路径（cover 到齐于 320~470 间完成揭幕）
        // 不会提前触发本块。
        if cap && !morph.reveal_pending {
            for pg in morph.pages.iter_mut() {
                if let Some(base) = self.morph_body_base_bitmap(pg.page) {
                    if std::ptr::eq(Arc::as_ptr(&pg.img), Arc::as_ptr(&base)) {
                        continue;
                    }
                    pg.img = base;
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
    /// morph 过渡在 [320, 470) 永不提前揭幕（只能靠追尾上限 [`MORPH_AUTO_REVEAL_MS`] 兜底，
    /// hold 死观感）。兜底：当前密度瓦片（`tile_scale ≈ scale`）对可见带**整组就绪**（与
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
        let wrap_w =
            f32::from(self.scroll.bounds().size.width).max(page_width + 2.0 * PAGE_PAD_X);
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
    /// 逐页滚动揭幕重绑（overlay 页图置为同源）/ 追尾上限兜底 / 就绪门 / body-shared 守卫共用。
    fn morph_body_base_bitmap(&self, page: usize) -> Option<Arc<RenderImage>> {
        if self.grid_mode {
            if let Some(t) = self.grid_thumbs.get(&page) {
                return Some(t.image.clone());
            }
            let slot = self.slots.get(page)?;
            slot.cover
                .as_ref()
                .or(slot.mid.as_ref())
                .or(slot.prefetch_cover.as_ref())
                .or(slot.thumb.as_ref())
                .cloned()
        } else {
            let slot = self.slots.get(page)?;
            let dim = *self.dims.get(page)?;
            let card_w = self.page_card_display_w(page);
            let sf = self.scale_factor;
            // 与 build_visible_page_cards 逐行同式（continuous.rs:112-156）；cover_now 判定
            // 与 continuous.rs `slot_cover` 同用 `cover_serves_scale`（D1 渲染门同源，防 K153
            // 两路分叉）——高倍 cap 截断糊封面不当作当前密度（见 `cover_serves_current_density`）。
            let scale = render_scale(card_w, sf, dim.0);
            let slot_cover = if super::render::cover_serves_current_density(slot.cover_scale, scale) {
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
    /// 网格分支 = thumb 或任一 cover（≥thumb 密度可接受，网格揭幕恒不糊）。
    /// 逐页滚动揭幕**只持本函数返回值**（current-density cover / grid thumb），杜绝把
    /// prefetch/mid/thumb 低档钉上 overlay（揭幕糊 + 块状振动根因）。
    fn morph_body_current_density_cover(&self, page: usize) -> Option<Arc<RenderImage>> {
        if self.grid_mode {
            if let Some(t) = self.grid_thumbs.get(&page) {
                return Some(t.image.clone());
            }
            let slot = self.slots.get(page)?;
            slot.cover
                .as_ref()
                .or(slot.mid.as_ref())
                .or(slot.prefetch_cover.as_ref())
                .or(slot.thumb.as_ref())
                .cloned()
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

    /// 与 body 槽位**共享同位图 Arc** 的页集合：`drop_image` 会删 atlas 条目、连带毁掉 body
    /// 显示纹理（下帧自动重传自愈，但有一帧开销）——凡回收 overlay 图（揭幕摘除 / 取消 /
    /// 重切未续接 / 空带回退）都要剔除 body 共享 Arc，只 drop overlay **独自持有**的图（
    /// 口径 = [`Self::morph_body_base_bitmap`]，body 恒渲染当前底图；2026-11-30 评审 nits 统一）。
    fn morph_body_shared_pages(&self, pages: &[MorphPage]) -> std::collections::HashSet<usize> {
        pages
            .iter()
            .filter(|p| {
                self.morph_body_base_bitmap(p.page)
                    .is_some_and(|b| std::ptr::eq(Arc::as_ptr(&p.img), Arc::as_ptr(&b)))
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
                    .map(|p| p.img),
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
            !morph
                .pages
                .iter()
                .any(|p| std::ptr::eq(Arc::as_ptr(&p.img), Arc::as_ptr(arc)))
        });
    }
}
