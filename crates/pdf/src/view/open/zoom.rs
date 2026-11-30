//! PDF 阅读器子模块：阅读缩放（绝对/鼠标焦点/滑条）——锚点重锚与缩放世代。
//! 纯搬移自 `view/open.rs`（K205），逻辑逐字不变；可见性 `pub(crate)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。

use super::super::*;

/// 非溢出档缩放「视口中心锚」（P1，Folio-Flow 语义）：缩放前后**视口中心对应的文档 y
/// 保持不变**（页未超过窗口时不随鼠标 y 平移）。
///
/// 连续页列：页宽随缩放线性、但 `PAGE_PAD_Y`/`PAGE_GAP` 常量不缩放 → 不能「整段 ×ratio」，
/// 须锚「视口中心所在页 K」的页内相对位置：`top_new[K] + frac × (h_old × ratio) − vh/2`
/// （与 [`zoom_rescroll_anchor`] 同构，仅把锚点从「视口顶」换成「视口中心」；`frac` 由
/// 缩放前视口中心的页内位置定，缩放回原档无漂移，合约见 zoom_rescroll_anchor 注释）。
/// 分页页拍是均匀缩放（display = 布局×zoom，含 paddings）→ 中心映射线性 `cy×ratio`，
/// 在 `zoom_target_impl` 内直接给出，不走本函数。
fn zoom_viewport_center_anchor(
    dims: &[(f32, f32)],
    tops_old: &[f32],
    tops_new: &[f32],
    page_width_old: f32,
    ratio: f32,
    scroll_y: f32,
    viewport_h: f32,
) -> f32 {
    let cy = scroll_y + viewport_h / 2.0;
    if tops_old.is_empty() && tops_new.is_empty() {
        return scroll_y * ratio;
    }
    let k = first_visible_page(dims, tops_old, page_width_old, cy);
    let top_old = tops_old.get(k).copied().unwrap_or(0.0);
    let top_new = tops_new.get(k).copied().unwrap_or(top_old * ratio);
    let h_old = display_height(dims[k], page_width_old).max(f32::EPSILON);
    let frac = ((cy - top_old) / h_old).clamp(0.0, 1.0);
    top_new + frac * (h_old * ratio) - viewport_h / 2.0
}

impl PdfViewer {
    /// 程序化设置**阅读缩放**倍数（clamp 到 [ZOOM_MIN, ZOOM_MAX]），并按
    /// [`layout::zoom_rescroll_anchor`] 把当前滚动重锚到**页内显示比例不变**（页顶线性缩放 +
    /// 页内偏移同比）。`#[doc(hidden)]`：供 headless 集成测试「跨 zoom 校验阅读比例语义」用；
    /// 真实交互缩放走 `adjust_zoom`（含 worker 世代 / 调度状态机 / notify）。**只改阅读缩放，
    /// 不联动网格卡宽**（网格卡宽独立由 `grid_zoom` 派生，见 [`Self::grid_card_width`]）。
    #[doc(hidden)]
    pub fn set_zoom(&mut self, zoom: f32) {
        if self.dims.is_empty() {
            return;
        }
        // 程序化缩放 = 直接操作 → 取消进行中的形态变换过渡（仅 resolved 且 running）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph_quiet();
        }
        let zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        if (self.zoom - zoom).abs() < 1e-4 {
            return;
        }
        // 程序化绝对缩放（非鼠标焦点）→ 复位非溢出水平偏移（回中）。
        self.reset_x_zoom();
        let old_w = self.page_width();
        self.zoom = zoom;
        let new_w = self.page_width();
        let ratio = new_w / old_w;
        let sy = f32::from(-self.scroll.offset().y);
        let old_tops = std::mem::take(&mut self.page_tops);
        let (new_tops, total) = compute_layout(&self.dims, new_w);
        self.page_tops = new_tops;
        self.total_height = total;
        // 与新布局量程一致的 clamp（防停底锚点越界假速度，同 adjust_zoom #2 语义）。
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let max_sy = (self.total_height - viewport_h).max(0.0);
        let new_y = zoom_rescroll_anchor(&self.dims, &old_tops, &self.page_tops, old_w, ratio, sy)
            .clamp(0.0, max_sy.max(self.total_height.max(0.0)));
        self.scroll.set_offset(gpui::point(
            px(-f32::from(self.scroll.offset().x)),
            px(-new_y),
        ));
        self.last_scroll_y = new_y;
        // 网格卡宽独立于阅读缩放（`grid_card_width() = GRID_CARD_WIDTH × grid_zoom`），
        // 故 `set_zoom` **不再联动网格**——网格卡宽只由 `set_grid_zoom`/网格 Ctrl+滚轮改。
    }
    /// 应用**绝对**阅读缩放目标（`target` 直接入参，clamp 到 [ZOOM_MIN, ZOOM_MAX]）：
    /// **无鼠标焦点**（状态栏「显示比例」滑条 / 程序化）→ 视口顶锚（Z1 / Z1-S6 语义）；
    /// 真实 Ctrl+滚轮带鼠标焦点走 [`Self::zoom_target_mouse`]。两者落地共用
    /// [`Self::zoom_target_impl`]（同一实现，避免逻辑分叉，K32）。
    /// `pub`：外壳状态栏「显示比例」滑条经 entity update 调用（滑条先 clamp，这里再兜底）。
    pub fn zoom_target(&mut self, target: f32, cx: &mut Context<Self>) {
        self.zoom_target_impl(target, None, None, cx);
    }
    /// 鼠标焦点缩放落地（真实 Ctrl+滚轮专属，见
    /// [`super::view::input::PdfViewer::adjust_zoom_mouse`]）：`focus = None`（鼠标在沟槽/
    /// 留白/状态栏 → [`super::view::input::PdfViewer::window_to_pt`] 未命中）→ 与无焦点
    /// [`Self::zoom_target`] 完全一致（视口顶锚）。鼠标锚演算见 [`Self::zoom_target_impl`]。
    pub(crate) fn zoom_target_mouse(
        &mut self,
        target: f32,
        focus: Option<ZoomMouseFocus>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_target_impl(target, focus, Some(window), cx);
    }
    /// 缩放落地共享实现（`zoom_target` / `zoom_target_mouse` 二合一）——维护缩放后一致性：
    /// Z2 worker 缩放世代步进、Z1 锚点重锚、S1 缩放源头治理（防抖武装 + 强制 Slow）、
    /// notify 全在这里。行为与 adjust_zoom **逐行一致**，仅把「target 来自 factor×当前
    /// zoom」改为「target 直接入参」；clamp 后与当前 zoom 差 < 1e-4 早退（同
    /// [`pan_zoom::apply_zoom`] 语义）。`mouse_focus` = `Some((焦点, window))` 时缩放宽
    /// 锚改为「鼠标所指页面点」（缩放前后同内容点同屏），`None` 时维持视口顶锚。
    fn zoom_target_impl(
        &mut self,
        target: f32,
        mouse_focus: Option<ZoomMouseFocus>,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        if self.dims.is_empty() {
            return;
        }
        // 缩放 = 直接操作 → 取消进行中的形态变换过渡（仅 resolved 且 running；Ctrl+滚轮
        // 缩放、滑条缩放、程序化都经本共享实现，一处取消全链覆盖）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        let old_w = self.page_width();
        let target = target.clamp(ZOOM_MIN, ZOOM_MAX);
        if (target - self.zoom).abs() < 1e-4 {
            return;
        }
        // **D1（评审）程序化/滑条绝对缩放**：`window == None` ⇔ 无鼠标焦点（`set_zoom_abs`
        // 状态栏滑条 / `adjust_zoom` 测试驱动）。滑条 = 非「鼠标缩放」水平位移 → 复位非溢出
        // 水平偏移与沟槽兜底锚（回中，与 [`Self::set_zoom`] 一致）。此前只判
        // `last_mouse_focus.is_none()` 会因上一档页内 Ctrl+滚轮留下的 `Some` 而不清 → 页列
        // 保持水平偏移不回中（fit 下可达 ±居中边距）。`focus Some ⇒ window Some`（生产调用面），
        // 此守卫不会误伤真实滚轮。
        if window.is_none() {
            self.reset_x_zoom();
        }
        // **R5 分页精确锚（S6）**：缩放前捕获「首可见行 r0 + 显示口径滚动 sy_old + zoom=1
        // 布局快照 pl_fit」。分页几何 = PagedLayout × zoom（均匀缩放、无常量区）→ 缩放后行号
        // 不变（rows 由页数/cols 决定），行内页相对位置按 ratio 线性。缩放后用
        // `zoom_rescroll_anchor_paged(pl_old, pl_new, r0, ratio, sy_old)` 精确重锚（pl_old/pl_new
        // = pl_fit 分别乘旧/新 zoom 的显示口径布局）。
        let old_zoom = self.zoom;
        let paged_anchor = if self.paged_mode_active() {
            self.paged_layout_cell.borrow().as_ref().and_then(|l| {
                if l.rows == 0 || old_zoom <= 0.01 {
                    return None;
                }
                let content_top = f32::from(-self.scroll.offset().y).max(0.0);
                let scroll_y_fit = -(content_top / old_zoom);
                let vh_fit = f32::from(self.scroll.bounds().size.height) / old_zoom;
                l.first_visible_row(scroll_y_fit, vh_fit)
                    .map(|(r0, _)| (r0, content_top, l.clone()))
            })
        } else {
            None
        };
        self.zoom = target;
        let new_w = self.page_width();
        let ratio = new_w / old_w;
        // Z2 缩放世代步进（view 唯一真源）→ 推送 worker 采纳镜像。渲染请求随后 stamp 新世代；
        // 停在 worker 队列的缩放**中间档** cover/瓦片/preview 出队时 `stamp < mirror` → 直接
        // drop 不渲（旧档不再排队空耗 pdfium 时隙；最终档必达、无中间档堆叠）。
        self.zoom_epoch += 1;
        if let Some(w) = self.worker.clone() {
            w.set_zoom_epoch(self.doc_id, self.zoom_epoch);
        }
        // Z1 锚点重锚：页列布局随 page_width 线性缩放但 `PAGE_PAD_Y`/`PAGE_GAP` 常量不缩放
        // → 旧实现「整个 offset × ratio」把常量区也当线性量乘，每档漂移
        // `-(ratio-1)×(PAD+K×GAP)`（K=锚点页号，深页可跳 2-3 行高，放大上跳/缩小下跳离散跳）。
        // 改为「锚定 scroll 落在的页 K：页顶线性缩放 + 页内相对偏移同比缩放」（纯函数
        // [`layout::zoom_rescroll_anchor`] 锁死公式）。横向量列居中同款同比缩放。
        let sx = f32::from(-self.scroll.offset().x);
        let sy = f32::from(-self.scroll.offset().y);
        let old_tops = std::mem::take(&mut self.page_tops);
        let (new_tops, total) = compute_layout(&self.dims, new_w);
        self.page_tops = new_tops;
        self.total_height = total;
        // 分页锚存在性提前探（paged_anchor 随后被 move 进 if-let）。
        let has_paged_anchor = paged_anchor.is_some();
        // 视口宽高 + **横向内容宽 / 溢出判据**（提前求，供纵向锚「溢出=鼠标锚 vs 非溢出=视口
        // 中心锚」分派）。内容宽 = 可视宽与内容更宽者的较大者。**分页页拍的容器内容宽 =
        // `spread_max × zoom`**（渲染容器 `.w(spread_max*zoom)`，见 render_pdf_pages_paged）——
        // 若按连续的 `page_width + 2·PAD` 算会把横向量程算小（分页双页 + gap 常远超单页宽）→
        // 分页横向缩放锚被错误早钳（鼠标 x 失守，且 `new_x` clamp 与 DOM 实测范围不符）。
        // `overflow = 内容宽 > 视口`（可横向平移）→ 鼠标锚；否则非溢出 → 视口中心锚（P1）。
        let viewport_w = f32::from(self.scroll.bounds().size.width);
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let content_w = if self.paged_mode_active() {
            let spread = self
                .paged_layout_cell
                .borrow()
                .as_ref()
                .map(|l| l.spread_max * self.zoom.max(0.01))
                .unwrap_or_else(|| new_w + 2.0 * PAGE_PAD_X);
            viewport_w.max(spread)
        } else {
            viewport_w.max(new_w + 2.0 * PAGE_PAD_X)
        };
        let max_sx = (content_w - viewport_w).max(0.0);
        let overflow = max_sx > 1e-3;
        // **鼠标焦点锚**（缩放目标 = 鼠标所指页面点，连续 / Facing 两模式同式）：缩放前
        // `window_to_pt` 已把鼠标定位到页内 PDF 点 `focus`。缩放后先求该点在「新布局 +
        // 旧滚动」下的窗口位 `after`（[`super::view::input::PdfViewer::pt_to_window`]，与
        // 命中/渲染共用同一条几何链），再令 `新滚动 = 旧滚动 + (after − 鼠标窗位)`——
        // 窗口位与 scroll 是 `窗口 = 容器原点 + content − scroll` 的线性关系，由此线性和
        // 可逆：`after = b + c′ − s_old`，要 `b + c′ − s_new = m` ⇒ `s_new = s_old + (after − m)`，
        // 两轴同式（K177 演算）。`page_local_to_window` 此刻读的是**尚未 set_offset 的旧
        // 滚动** → 恰与 `after` 定义吻合。
        //
        // **三态锚**（2026-11-20 非溢出 x 锚 + 沟槽兜底）：返回值 = `(new_y 锚, x 增量)`：
        // ① 本档 `window_to_pt` 命中页内 → 更新 `last_mouse_focus`，y 锚 + `Some(delta)`（x
        //    delta = `after.x − m.x`，**纯几何增量**——新旧通道值在 `after − m` 中自动相消）；
        // ② 本档命中空白（鼠标落沟槽/留白）但上一档在页内 → 用上一档页内内容点锚 **y**，
        //    **x 增量 None**（维持既有通道值，防「x 重居中把鼠标推出页缘 → 瞬时回落视口顶锚」）；
        // ③ 无任何页内焦点 → `(None, None)`（视口顶锚，既有 Z1/Z1-S6 语义）。
        // x 的**通道结算**在下方 `max_sx` 分派统一做（容器 = `column_left + xoff − sx`，两模型
        // 通道值各自归位；跨档须扣除被移除通道的旧值，见 D2）。
        let (mouse_y, x_delta): (Option<f32>, Option<f32>) = match mouse_focus {
            Some(focus) => {
                self.last_mouse_focus = Some(focus);
                match window.map(|w| {
                    let after = self.pt_to_window(w, focus.page, focus.px, focus.py);
                    (
                        sy + (after.y.as_f32() - focus.pos.y.as_f32()),
                        after.x.as_f32() - focus.pos.x.as_f32(),
                    )
                }) {
                    Some((ny, dx)) => (Some(ny), Some(dx)),
                    None => (None, None),
                }
            }
            None => match (self.last_mouse_focus, window) {
                (Some(prev), Some(w)) => {
                    let after = self.pt_to_window(w, prev.page, prev.px, prev.py);
                    // 兜底：y 锚到上一档页内内容点；x 增量 None（维持既有通道值，下方结算）。
                    (Some(sy + (after.y.as_f32() - prev.pos.y.as_f32())), None)
                }
                _ => (None, None),
            },
        };
        // 纵向锚三态分派（P1）：
        // - 顶锚（无任何页内焦点，`mouse_y == None`）→ 既有 Z1/分页重锚（不变，含沟槽顶锚测）；
        // - **溢出档**（页内容宽 > 视口）→ 鼠标 y 锚（原样，K192 语义：页超窗以鼠标为焦点）；
        // - **非溢出档**（P1，Folio）→ 以**视口中心**为锚：缩放前后视口中心对应的文档 y 保持
        //   不变（页未超窗时不随鼠标 y 平移；横向另行居中、见下方非溢出分派）。
        // 分页非溢出 = 均匀缩放（display = 布局×zoom，含 paddings）→ 中心映射线性 `cy×ratio`；
        // 连续非溢出 = 锚「视口中心所在页 K」的页内相对位置（页顶线性缩放 + 页内偏移同比，
        // PAD/GAP 常量不缩放，与 zoom_rescroll_anchor 同构，仅锚点从视口顶换到视口中心）。
        let new_y = match mouse_y {
            Some(ny) if overflow => ny,
            Some(_) => {
                if self.paged_mode_active() {
                    (sy + viewport_h / 2.0) * ratio - viewport_h / 2.0
                } else {
                    zoom_viewport_center_anchor(
                        &self.dims,
                        &old_tops,
                        &self.page_tops,
                        old_w,
                        ratio,
                        sy,
                        viewport_h,
                    )
                }
            }
            None => {
                if let Some((r0, sy_old, pl_fit)) = paged_anchor {
                    // 分页精确锚：pl_old/pl_new = pl_fit × 旧/新 zoom（显示口径），
                    // `zoom_rescroll_anchor_paged` 锁死 `行顶_new + (sy_old − 行顶_old) × ratio`。
                    let pl_old = paged_layout_scaled(&pl_fit, old_zoom);
                    let pl_new = paged_layout_scaled(&pl_fit, self.zoom.max(0.01));
                    zoom_rescroll_anchor_paged(&pl_old, &pl_new, r0, ratio, sy_old)
                } else {
                    zoom_rescroll_anchor(&self.dims, &old_tops, &self.page_tops, old_w, ratio, sy)
                }
            }
        };
        // #2 停底锚点回拉修正：Z1 公式对页尾/文档底附近给出的 `new_y` 可能超出新布局的
        // `[0, max_offset]` ——gpui 只在**布局**时才 clamp（div.rs `clamp_scroll_position`），
        // 本帧读到的是未夹值：视觉已停底、`last_scroll_y` 却记了越界假值 → 下一帧
        // `ensure_window` 算 jump≈「max−越界」假速度（S1 复核期失真）+ 再放大反向补一跳。
        // 这里按新布局量程先 clamp，并把 `last_scroll_y` 回写为 clamp 后值（防 S1 假速度），
        // 横向量程同款（内容宽 = 可视宽与页宽+边距的较大者，`zoom==1` 适配宽时恒 0）。
        // 分页页拍的纵向量程按 PagedLayout 总高 × zoom（分页滚动范围 ≠ 连续 total_height）。
        let max_sy = if has_paged_anchor {
            self.paged_layout_cell
                .borrow()
                .as_ref()
                .map(|l| (l.total_height * self.zoom.max(0.01) - viewport_h).max(0.0))
                .unwrap_or_else(|| (self.total_height - viewport_h).max(0.0))
        } else {
            (self.total_height - viewport_h).max(0.0)
        };
        let new_y = new_y.clamp(0.0, max_sy);
        // **横向量程通道统一结算**（渲染 / 命中 / 横向量程三处同口径，K153；D2：跨档不跳）：
        // 屏幕 x 恒等式 `m = 容器原点 + column_left + xoff − sx`；要 `column_left(w1)+lx1 +
        // new_xoff − new_sx = m` ⇒ `new_xoff − new_sx = (old_xoff − old_sx) − delta`（delta =
        // 几何增量，`after − m` 已把 old 通道值相消，见上）。据此：
        // - **进溢出**（old 通道是 offset：old_xoff ≠ 0、old_sx = sx）→ scroll 的
        //   `new_sx = sx + delta − old_xoff`（**扣除被移除的偏移通道旧值**，否则当档鼠标 x
        //   带 xoff_old 赤 失守几十 px）；
        // - **回非溢出**（old 通道是 scroll：old_xoff = 0、old_sx = sx ≠ 0）→ offset 的
        //   `new_xoff = old_xoff − sx − delta`（**扣除被移除的滚动通道旧值**，否则带 sx_old 漂移）。
        // 稳态（同通道连续缩放）上式退化为「纯 delta / offset −= delta」，与既有行为逐值一致。
        // 沟槽兜底（x 增量 None 且 y 有锚）维持既有通道值；顶锚（y 无锚）溢出走 `sx × ratio`、
        // 非溢出归 0 回中。`last_mouse_focus` 在溢出期清空（横向完全由 scroll 承担）、非溢出期
        // 保留给连续 Ctrl+滚轮序列。
        let old_xoff = self.x_zoom_offset;
        let x_top = mouse_y.is_none(); // 顶锚（无任何页内焦点）
        let x_keep = !x_top && x_delta.is_none(); // 沟槽兜底：维持既有通道值
        if overflow {
            // 横向溢出：横向锚走既有滚动量程 `[0, max_sx]`，偏移恒 0。
            self.x_zoom_offset = 0.0;
            self.last_mouse_focus = None;
            let new_x = if let Some(delta) = x_delta {
                (sx + delta - old_xoff).clamp(0.0, max_sx)
            } else if x_keep {
                sx.clamp(0.0, max_sx)
            } else {
                (sx * ratio).clamp(0.0, max_sx)
            };
            self.scroll.set_offset(gpui::point(px(-new_x), px(-new_y)));
        } else {
            // 非溢出（P1：页内容宽 ≤ 视口）：横向以**视口中心**为锚——`x_zoom_offset` 恒 0
            // （页列居中，不再随鼠标 x 平移；普通滚动 `reset_x_zoom` 亦归 0，语义一致）；
            // 纵向已在上面按「视口中心锚」（有鼠标焦点）或「顶锚」（无焦点）给出。横向滚动
            // 恒 0（非溢出无横向量程）。
            self.x_zoom_offset = 0.0;
            self.scroll.set_offset(gpui::point(px(0.), px(-new_y)));
        }
        // S1 缩放源头治理：重锚把 scroll offset 同比缩放后，滚动速度「账面」与滚动锚点立即
        // 同步——下一帧 `ensure_window` 的 `jump = scroll_y - last_scroll_y ≈ 0`，不再把缩放
        // 重锚误判为滚动（旧实现：同帧 offset 突变 → velocity 飙 → VeryFast → 手势期零派发
        // + 2-4 帧「加载中」空白 + 屏显恒为手势前旧封面 1.12^k 复利拉伸）。
        // 强制 Slow 保证该缩放事件帧不被高速带缠住；`zoom_armed` 置位令缩放防抖窗内调度
        // 只派当前档 preview（绝不满密 cover/tile 逐档抢渲被弃空转），防抖到期才满密收口。
        // `last_scroll_y` = clamp 后的 `new_y`（#2：与写入 scroll 的 offset 一致，防 S1 假速度）。
        self.last_scroll_y = new_y;
        self.scroll_velocity = 0.0;
        self.speed_state = SpeedState::Slow;
        self.prev_fast = false;
        self.zoom_armed = true;
        self.zoom_idle_frames = 0;
        cx.notify();
    }
    /// 复位**非溢出档水平内容偏移**与沟槽兜底锚（归 0 回中）：普通滚动 / 跳页 /
    /// 模式切换 / 进出网格 / 滑条绝对缩放等任何非「鼠标缩放」的水平位移统一走本函数
    /// （复位规则见 [`Self::x_zoom_offset`] / [`Self::last_mouse_focus`]）。
    pub(crate) fn reset_x_zoom(&mut self) {
        self.x_zoom_offset = 0.0;
        self.last_mouse_focus = None;
    }
    /// **非溢出档水平内容偏移的上界**（[`Self::x_zoom_offset`] 的夹幅）：= 页列居中边距
    /// `(视口 − 内容宽)/2`（连续内容宽 = 页宽，分页内容宽 = spread）。非溢出下偏移幅值不许
    /// 超过它——超过即「页列负 padding / 页出视口」（渲染 padding/margin 与命中 `column_left
    /// ± offset` 同界，K153/K177）。仅在 `zoom_target_impl` 非溢出分派里调用（此时必 ≥ 0）。
    pub(crate) fn nonoverflow_max_xoff(&self, new_w: f32) -> f32 {
        let viewport_w = f32::from(self.scroll.bounds().size.width);
        if self.paged_mode_active()
            && let Some(l) = self.paged_layout_cell.borrow().as_ref()
        {
            let spread = l.spread_max * self.zoom.max(0.01);
            return ((viewport_w - spread) / 2.0).max(0.0);
        }
        ((viewport_w - new_w) / 2.0).max(0.0)
    }
    /// 外壳状态栏「显示比例」滑条驱动：以**绝对缩放值**设置阅读缩放。
    /// 滑条值域（0.5..4.0）已由滑条映射好，这里仍走 [`Self::zoom_target`] 内 clamp 兜底。
    pub fn set_zoom_abs(&mut self, value: f32, cx: &mut Context<Self>) {
        self.zoom_target(value, cx);
    }
}
