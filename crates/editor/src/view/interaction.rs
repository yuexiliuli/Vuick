//! 焦点 / 闪烁 / 鼠标事件。`CodeEditor` 的 focus/blur 钩子、光标闪烁
//! （`start_blink` / `caret.kick()`，收敛至 `editor_core::caret`）与鼠标
//! 按下/移动/抬起/松开离场的事件分发（含拖选态生命周期 `cancel_mouse_drag`）。

use std::time::Instant;

use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window,
    point, px,
};

use super::{CodeEditor, EditorEvent, HSCROLL_MARGIN_COLS, WordHlMode};
use crate::editor::movement;

/// mousedown 后位移 ≤ 此值（逻辑像素）视为抖动：忽略 move、不写 `pending_drag`
/// （2026-12-18 用户决策：高采样率鼠标的双击/三击会被按下-抬起间的亚像素 move
/// 改写选区头，整词/整行选区坍缩成「首..点击字位」）。
const DRAG_START_THRESHOLD_PX: f32 = 4.0;

/// 本批 Pattern 1：`CodeEditor` 以 `caret` 字段作为光标闪烁相位状态机宿主，
/// 供 `editor_core::caret::spawn_blink_loop` 的循环体经 `Entity` 更新访问。
impl editor_core::caret::CaretOwner for CodeEditor {
    fn caret(&mut self) -> &mut editor_core::caret::CaretPhase {
        &mut self.caret
    }
}

impl CodeEditor {
    pub(super) fn on_focus(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.caret.focused = true;
        self.caret.caret_visible = true;
        self.caret.caret_pause_until = Some(Instant::now());
        cx.emit(EditorEvent::Focus);
        if !self.caret.blink_running {
            self.start_blink(cx);
        }
    }

    pub(super) fn on_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 失焦前把最后未落地的拖点先落地（等价旧「逐事件同步更新」的选区结果），
        // 再走统一拖选复位（见 [`Self::cancel_mouse_drag`]）。
        self.flush_pending_drag(window, cx);
        self.caret.focused = false;
        // 失焦 = 编辑器离开活动态：进行中的鼠标拖选失去意义，随生命周期一并复位。
        // 拖选只依赖「按下 → 移动」；松开/失焦/切走任一中断拖拽闭环都不能留
        // `dragging` 残留（收敛到统一生命周期钩子，见 [`Self::cancel_mouse_drag`]）。
        self.cancel_mouse_drag();
        self.undo.set_cooperative(false);
        self.marked_range = None;
        // 失焦 = IME 组合非正常结束（无提交事件）：组合锚定/截断深度复位，
        // 防下一组合跳过锚定（组合内容按逐条 Atomic 保留可撤销 = 安全兜底）。
        self.clear_ime_compose();
        cx.emit(EditorEvent::Blur);
    }

    /// 薄调用：本批 Pattern 1 收敛后，`blink_running`/`blink_epoch` 的置位与异步循环
    /// （翻转/keep/停）全部下沉 [`editor_core::caret`]；这里只在 `&mut self` 上下文
    /// **同步**置位 + 起循环（`begin_blink` 返回本拍代号给循环体做 keep 判定）。
    pub(super) fn start_blink(&mut self, cx: &mut Context<Self>) {
        if let Some(epoch) = self.caret.begin_blink() {
            editor_core::caret::spawn_blink_loop::<Self>(epoch, cx);
        }
    }

    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        // 记 mousedown 起点：双击/三击按下后的亚像素抖动 move 由 `on_mouse_move` 的
        // 位移阈值（`DRAG_START_THRESHOLD_PX`）过滤；单击拖选同样受益（起手抖动不抢
        // 在真实拖动前改写选区头）。gutter 折叠分支的 `cancel_mouse_drag` 会清掉。
        self.drag_origin = Some(event.position);
        // WY_TRACE 操作级计时（KILO_PROF::op_start，未开 WY_TRACE 时一次借锁检查即返回）：
        // 单击 → 本帧编辑器 paint 末尾结算（render.rs 的 op_finish_after_paint），产出
        // `OP kind=ed_click total=墙钟`，量「点击 → 落帧」感知延迟。
        crate::prof::op_start("ed_click");
        self.focus_handle.focus(window, cx);
        self.undo.set_cooperative(false);
        let local = event.position - self.element_bounds.origin;
        // gutter 内点击：命中**折叠首行或可折叠候选** → 切换折叠（不移动光标）；
        // 否则回落普通点击（x 在行号列 → 列 0，与既有行为一致）。
        if local.x >= px(0.) && local.x < self.gutter_width_px {
            let lh = self.line_height.as_f32().max(1.);
            // Sticky Scroll：gutter 叠层随内容整组下移 `sticky_px` → 命中换算与
            // `offset_at_point` 同口径先扣钉头高（钉头本身独立顶层消费点击，到不了这里）。
            let content_y = self.scroll_top_px() + (local.y.as_f32() - self.sticky_px());
            let vis = (content_y / lh).floor().max(0.) as usize;
            let vis = vis.min(self.folds.visual_line_count().saturating_sub(1));
            let logical = self.folds.logical_row(vis);
            if self.has_fold_or_candidate(logical) {
                self.toggle_fold_at(logical);
                self.cancel_mouse_drag();
                return;
            }
        }
        let offset = self.offset_at_point(local, window);
        // 多击选中（双击选词 / 三击选整行）：「offset 求出后」按 `click_count` 分派，
        // 复用既有词/行边界（`movement::word_range_at` / `to_line_start`/`to_line_end`），
        // 与 Ctrl+←→、整词 find 共用同一 `is_word_char` 分词定义。`dragging = true`
        // 沿用单击路径 → `on_mouse_move` 走既有 `pending_drag`/`flush_pending_drag`，
        // `set_head(offset)` 即从词尾/行尾按字符扩展——零新增拖选代码。
        // 双击/三击以普通选中为准，不叠加 Shift 扩展语义（本批范围墙，明确注释）。
        if event.click_count >= 2 {
            // 三击+：整逻辑行（锚=行首、头=行尾字节，**不含换行符**）。三击序列
            // 1,2,3 每击重入本函数，第 3 击以行选区覆盖第 2 击的词选区。
            // 首选列记**行尾**（goal=end，与头一致）：否则记行首列 0，三击后按 ↑/↓
            // 光标会跳到列 0（双击分支取词尾列=正确，见下）。头在行尾、目标列也须行尾，
            // 上下移动不跳列。
            let (anchor, head, goal) = if event.click_count >= 3 {
                // 三击选行语义**不**触发同词高亮：清钉（本任务触发语义写死：>=3 → 清）。
                self.word_hl = None;
                let start = movement::to_line_start(&self.buffer, offset);
                let end = movement::to_line_end(&self.buffer, offset);
                (start, end, end)
            } else {
                // 双击：光标处「词」范围（锚=词首、头=词尾）；点空白/标点 → 空范围 =
                // 保持单击光标落位。首选列取词尾（与单击同 `preferred_goal_for_offset`
                // 调用姿势）。
                let word = movement::word_range_at(self.buffer.text(), offset);
                if word.is_empty() {
                    // 双击词外点：清钉（同「点空白/标点 → 清除」触发语义）。
                    self.word_hl = None;
                    (offset, offset, offset)
                } else {
                    // 双击：词被选中 → 钉 Double（2026-12-08 用户决策：同词恒亮且不盖过
                    // 选区底 → 双击词整体在选区内显示普通选区色、其它相同词仍 Double
                    // peer 色；渲染侧见 render.rs `merge_highlights`）。
                    self.set_word_hl(WordHlMode::Double, word.clone());
                    (word.start, word.end, word.end)
                }
            };
            self.selection.anchor = anchor;
            self.selection.set_head(head);
            self.selection
                .remember_column(self.preferred_goal_for_offset(window, goal) as usize);
            // 多击（双击选词/三击选行）是显式选区变化 → 同步查找锚点。
            self.sync_find_anchor_from_selection();
            self.dragging = true;
            self.pending_drag = None;
            self.caret.kick();
            self.reveal_caret_vertical();
            // 多击移动光标/选区（宿主刷新状态栏光标行列等派生数据）。
            cx.emit(EditorEvent::SelectionChanged);
            cx.notify();
            return;
        }
        if event.modifiers.shift {
            self.selection.set_head(offset);
            // A1 ISSUE#2：wrap 下点击/拖选的首选列记忆走**段相对**目标列（与上下移动
            // 消费端同口径，防「行级列当段级列」clamp 段尾跳）。
            self.selection
                .remember_column(self.preferred_goal_for_offset(window, offset) as usize);
        } else {
            self.selection.place(offset);
            self.selection
                .remember_column(self.preferred_goal_for_offset(window, offset) as usize);
        }
        // 单击/Shift+单击是显式光标/选区变化 → 同步查找锚点。
        self.sync_find_anchor_from_selection();
        // 单击（plain/shift 均可，触发语义写死）：点处有词 → 钉 Single（聚焦该词）；
        // 点空白/标点（`word_range_at` 空）→ 清钉。每次 mousedown **重算** pin。
        let word = movement::word_range_at(self.buffer.text(), offset);
        if word.is_empty() {
            self.word_hl = None;
        } else {
            self.set_word_hl(WordHlMode::Single, word);
        }
        self.dragging = true;
        self.pending_drag = None;
        self.caret.kick();
        self.reveal_caret_vertical();
        // 鼠标点击移动光标（宿主刷新状态栏光标行列等派生数据）。
        cx.emit(EditorEvent::SelectionChanged);
        cx.notify();
    }

    /// 窗口级拖选移动（`EditorElement::paint` 注册的窗口级 `MouseMoveEvent` 监听调用；
    /// 不受元素 `hitbox.is_hovered` 门控 → 指针拖出编辑区/窗口外仍持续收到带符号坐标）。
    /// 先按指针到文本视口边缘的距离驱动自动横/纵向滚动（对齐 Zed `mouse_dragged`），
    /// 再把（夹到文本视口范围内的）拖点记入 `pending_drag`，本帧 `render` 开头
    /// `flush_pending_drag` 统一映射到新滚动位置下的字符偏移。
    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging {
            return;
        }
        // 抖动过滤（2026-12-18 用户决策）：mousedown 后位移 ≤ 4 逻辑像素的 move 视为
        // 抖动，直接忽略（不写 `pending_drag`、不 notify）。高采样率鼠标在双击/三击的
        // 按下-抬起间会发出 1px 级 move，若照旧落地会把整词/整行选区改写成
        // 「首..点击字位」。首次越过阈值即释放起点（置 None），此后拖选与既有逐字符
        // 扩展完全一致（含拖回起点附近的 move）。
        if let Some(origin) = self.drag_origin {
            let dx = (event.position.x - origin.x).as_f32().abs();
            let dy = (event.position.y - origin.y).as_f32().abs();
            if dx <= DRAG_START_THRESHOLD_PX && dy <= DRAG_START_THRESHOLD_PX {
                return;
            }
            self.drag_origin = None;
        }
        // WY_TRACE 操作级计时：拖选每步「移动 → 本帧 paint 结束」一次（与单击同机制，
        // 量「拖选 → 落帧」逐帧感知延迟）。
        crate::prof::op_start("ed_drag");
        // 边缘自动滚动：先滚动偏移，再在新滚动位置下记录拖点（`flush_pending_drag`
        // 读 `hscroll_px()`/`scroll_top_px()` 时已是新值 → 落点与滚动后视口一致）。
        self.autoscroll_during_drag(event.position);
        let local = event.position - self.element_bounds.origin;
        // 拖点夹回文本视口范围：视口外负/超界远坐标不产生落点漂移（视口内拖选与既有
        // 测试语义逐位不变）；横向滚动后用新 `hscroll_px()` 自然映射到更早列。
        let local = self.clamp_drag_point(local);
        // 帧级合并（B2）：只记**最新拖点**，本帧 `render` 开头 `flush_pending_drag`
        // 统一换算/落地——鼠标事件可比帧快得多（高分屏/高速鼠标），不再逐事件重复
        // offset 换算 + set_head + emit + notify。语义不变：拖选仍逐帧实时推进，且
        // `on_mouse_up/up_out/blur` 会先把最后未落地的拖点落地再收尾（快速
        // 「按下-移动-抬起」跨帧时也不会丢最后位置）。对齐 scrollbar
        // `pending_target`→prepaint 落地先例。
        self.pending_drag = Some(local);
        cx.notify();
    }

    /// 拖选边缘自动滚动（Zed `mouse_dragged` 同口径）：在文本视口四周留 margin，
    /// 指针越界距离 `dist`（逻辑 px）→ 速度：
    /// - 纵向 `(dist^1.2 / 100).min(3)` 行 / 事件（上负下正）；
    /// - 横向 `dist^1.2 / 300` 列 / 事件（左负右正）。
    /// 只动当前溢出轴（横滚夹在 `h_handle` 量程、竖滚经 `scroll_to_px` 夹 [0, 到达底]）。
    /// margin：纵向 `line_height.min(文本区高/3)`、横向 `HSCROLL_MARGIN_COLS × char_width`
    /// （本仓既有横向 reveal 常量；Zed 默认 5 em 宽度，等价语义）。
    fn autoscroll_during_drag(&mut self, position: Point<Pixels>) {
        let bounds = self.element_bounds;
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        if width <= 0. || height <= 0. {
            return;
        }
        let lh = self.line_height.as_f32().max(1.);
        let cw = self.char_width.as_f32().max(1.);
        let origin_x = bounds.origin.x.as_f32();
        let origin_y = bounds.origin.y.as_f32();
        let x = position.x.as_f32();
        let y = position.y.as_f32();

        // 纵向：Sticky 钉头占视口顶一段高度 → 文本区从 sticky 下方开始。
        let sticky = self.sticky_px();
        let text_h = (height - sticky).max(0.);
        let v_margin = lh.min(text_h / 3.0);
        let top = origin_y + sticky + v_margin;
        let bottom = origin_y + height - v_margin;
        let mut dy_rows = 0.0_f32;
        if y < top {
            dy_rows = -scale_vertical_mouse_autoscroll_delta(top - y);
        } else if y > bottom {
            dy_rows = scale_vertical_mouse_autoscroll_delta(y - bottom);
        }

        // 横向：文本视口左 = 元素左 + gutter，右 = 元素右（与 harea_w/content_w_px 同口径）。
        let text_left = origin_x + self.gutter_width_px.as_f32();
        let text_right = origin_x + width;
        let h_margin = HSCROLL_MARGIN_COLS as f32 * cw;
        let left = text_left + h_margin;
        let right = text_right - h_margin;
        let mut dx_cols = 0.0_f32;
        if x < left {
            dx_cols = -scale_horizontal_mouse_autoscroll_delta(left - x);
        }
        if x > right {
            dx_cols = scale_horizontal_mouse_autoscroll_delta(x - right);
        }

        if dx_cols != 0. {
            self.autoscroll_horizontal_px(dx_cols * cw);
        }
        if dy_rows != 0. {
            self.scroll_to_px(self.scroll_top_px() + dy_rows * lh);
        }
    }

    /// 拖选拖点夹回文本视口（本地坐标）：x ∈ [gutter, 元素宽]、y ∈ [0, 元素高]。
    fn clamp_drag_point(&self, local: Point<Pixels>) -> Point<Pixels> {
        let width = self.element_bounds.size.width.as_f32();
        let height = self.element_bounds.size.height.as_f32();
        if width <= 0. || height <= 0. {
            return local;
        }
        let gutter = self.gutter_width_px.as_f32().min(width);
        point(
            px(local.x.as_f32().clamp(gutter, width)),
            px(local.y.as_f32().clamp(0., height)),
        )
    }

    /// 像素级横向自动滚动：写 `h_handle` 新偏移（夹 [0, max_offset.x]）并立即同步
    /// `hscroll_cols`。不走 `scroll_horizontal_px`（那会丢弃 <半格增量、且按半格量化，
    /// 拖选连续滚动会卡顿/不跟手）；亚像素增量保留在句柄偏移里，`offset_at_point`
    /// 直接读像素偏移。
    fn autoscroll_horizontal_px(&mut self, dx_px: f32) {
        if dx_px == 0. || self.char_width.as_f32() <= 0. {
            return;
        }
        let max_px = self.h_handle.max_offset().x.as_f32().max(0.);
        if max_px <= 0. {
            return;
        }
        let cur_px = self.hscroll_px().clamp(0., max_px);
        let target_px = (cur_px + dx_px).clamp(0., max_px);
        if (target_px - cur_px).abs() <= f32::EPSILON {
            return;
        }
        let y = self.h_handle.offset().y;
        self.h_handle.set_offset(point(px(-target_px), y));
        let cw = self.char_width.as_f32().max(1.);
        self.hscroll_cols = (target_px / cw).round() as usize;
    }

    /// 窗口级 `MouseUpEvent`（Capture 阶段）兜底收口：顶层叠层/菜单 `stop_propagation`
    /// 或窗口外松手导致元素级 `on_mouse_up`/`on_mouse_up_out` 收不到时，这里先落地最后
    /// 未落地的拖点（选区包含最终位置）再统一 `cancel_mouse_drag`。与元素级钩子幂等
    /// （`flush_pending_drag` 消费 `pending_drag` 后再次调用 no-op；`cancel` 幂等）。
    pub(super) fn on_window_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || !self.dragging {
            return;
        }
        self.flush_pending_drag(window, cx);
        self.cancel_mouse_drag();
    }

    /// 拖选帧级合并落地（B2，每帧至多一次）：把 `on_mouse_move` 记下的最新拖点换算
    /// 成选区头、刷新光标暂停/纵向滚动并广播选区变化（宿主状态栏 Ln/Col 逐帧跟随）。
    /// 本帧 `render` 开头调用——落地发生在行构建**之前**，当帧即显示新选区。
    pub(super) fn flush_pending_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(local) = self.pending_drag.take() else {
            return;
        };
        #[cfg(test)]
        self.drag_flush_calls.set(self.drag_flush_calls.get() + 1);
        let offset = self.offset_at_point(local, window);
        self.selection.set_head(offset);
        // A1 ISSUE#2：wrap 下拖选扩选的首选列记忆走段相对目标列（同上）。
        self.selection
            .remember_column(self.preferred_goal_for_offset(window, offset) as usize);
        // 拖选扩选是显式选区变化 → 同步查找锚点。
        self.sync_find_anchor_from_selection();
        self.caret.kick();
        self.reveal_caret_vertical();
        // 拖拽扩选过程实时刷新（状态栏选区头跟随鼠标）。
        cx.emit(EditorEvent::SelectionChanged);
    }

    pub(super) fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 帧级合并收尾：先把最后未渲染的拖点落地再结束拖选（否则快速
        // 「按下-移动-抬起」跨帧时该次移动会被丢弃、选区停在按下点）。
        self.flush_pending_drag(window, cx);
        self.cancel_mouse_drag();
    }

    /// 松开点落在元素 hitbox 外 / 顶层叠层 / 窗口外：元素级 `on_mouse_up`（受
    /// `hitbox.is_hovered` 门控）不会派发，本钩子在 Capture 阶段无条件收口拖选态
    /// （对齐本仓 scrollbar / video / image / wysiwyg 的 `on_mouse_up_out` 拖拽清态惯例）。
    pub(super) fn on_mouse_up_out(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_drag(window, cx);
        self.cancel_mouse_drag();
    }

    /// 生命周期钩子：编辑器即将「失焦 / 隐藏 / 宿主切换」时统一复位鼠标拖选态
    /// （仅清 `dragging`，不动光标 / 选区，不改变交互模型、不改键位）。
    ///
    /// 拖选态生命周期：`on_mouse_down` 置位 → `on_mouse_up` / `on_mouse_up_out` /
    /// `on_blur` / 整篇写回（`reset_document`）/ 宿主切离 任一终点复位，散落清位全部
    /// 收敛到本钩子（宿主在编辑区被切离 / 隐藏的正确时机触发），取代历史 P4 的
    /// 「调用点散落清位」补丁。
    ///
    /// 背景（P4）：点菜单项时 GPUI 把鼠标按下按 `hitbox.is_hovered` 漏进编辑区（不按
    /// z-order 裁掉被菜单遮挡的区间）置 `dragging=true`；对应的 MouseUp 又被菜单项
    /// `activate` 的 `stop_propagation` 截断派发、到不了 `on_mouse_up` → `dragging`
    /// 残留，切回后仅移动鼠标就从 anchor 自动扩选。
    pub fn cancel_mouse_drag(&mut self) {
        self.dragging = false;
        // 未落地的拖点一并丢弃：鼠标端点（up/up_out/blur）会先 `flush_pending_drag`
        // 落地再调用本钩子；其余复位路径（整篇写回/隐藏/切离）丢弃拖点 = 不把旧文档
        // 坐标的拖点应用到新内容（与旧「逐事件同步更新」的最终选区一致）。
        self.pending_drag = None;
        // 抖动门与拖选态同一生命周期：新一次 mousedown 会重设起点。
        self.drag_origin = None;
    }
}

/// Zed `scale_vertical_mouse_autoscroll_delta` 同式：越界距离（px）→ 行 / 事件。
fn scale_vertical_mouse_autoscroll_delta(distance_px: f32) -> f32 {
    (distance_px.powf(1.2) / 100.0).min(3.0)
}

/// Zed `scale_horizontal_mouse_autoscroll_delta` 同式：越界距离（px）→ 列 / 事件。
fn scale_horizontal_mouse_autoscroll_delta(distance_px: f32) -> f32 {
    distance_px.powf(1.2) / 300.0
}
