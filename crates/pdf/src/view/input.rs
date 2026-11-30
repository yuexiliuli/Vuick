//! PDF 阅读器子模块：交互 / 命中 / 选区（原 `view.rs` 拆出）。
//!
//! - **滚轮缩放**：Ctrl+滚轮经 [`viewer::pan_zoom`] 按 [`config::pdf`] 区间钳位缩放，
//!   锚定视口顶部内容点、重算页列布局（[`super::PdfViewer::adjust_zoom`]）；
//! - **命中测试**（[`super::PdfViewer::hit_test`]）：窗口 → 滚动 → wrap → 列坐标链
//!   定位 (页, 字符索引)，与瓦片的 `page_visible_rect` 用同一套坐标链；
//! - **选区 / 复制**：左键拖拽选区，`Ctrl/Cmd+C` 经 [`super::PdfViewer::selected_text`]
//!   写系统剪贴板（缺页文本跳过，尽力而为）。
//!
//! 交互挂载点在 `render` 子模块（`on_mouse_down/up/move`、`on_key_down`、
//! `on_scroll_wheel` 均经 `cx.listener` 注册到页列滚动容器）；私有成员经
//! `` `pub(super)` ``（视图子树内可见）互调。

use super::*;
use crate::pdf::PdfTextChar;
use crate::pdf::parser::grid_bucket_width;

/// Windows 实时硬件态 Ctrl 探测：gpui 事件/window 修饰键在真机恒 false（GetKeyState
/// 线程消息队列态带不出），以 `GetAsyncKeyState(VK_CONTROL)` 读实时硬件态兜底——
/// 高位置位（bit 15 = 0x8000）即按下。非 Windows / **测试构建** 恒为 false。
///
/// 测试解耦：`GetAsyncKeyState` 读的是**整机实时键态**，测试进程无法空置它——
/// 若用户当下正按住 Ctrl（如刚在真机测完缩放），pdf_ctrl 类用例会把「普通滚轮」
/// 误判为 Ctrl+缩放而失败，并毒化全局 pdfium 锁引发整批级联失败。故 test 构建
/// 强制 false（纯逻辑断言不受真实键盘影响）；生产 exe 仍读真实硬件键。
#[cfg(all(target_os = "windows", not(test)))]
fn os_ctrl_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
    unsafe { GetAsyncKeyState(VK_CONTROL as i32) as i32 & 0x8000 != 0 }
}

#[cfg(all(target_os = "windows", test))]
fn os_ctrl_down() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
fn os_ctrl_down() -> bool {
    false
}

/// 灰框/删除注释命中的点击容差（PDF 点，~4pt ≈ 2-3px@100%）：紧贴高亮边缘点击也应命中。
const ANNOT_HIT_TOL_PT: f32 = 4.0;
/// 图片命中点击容差（PDF 点，~1pt ≈ 0.7px@100%）：点图片描框线边缘也算命中；
/// 比注释容差更紧——图片是大块命中体，容差过大会把图旁紧邻的文字误判成图。
const IMAGE_HIT_TOL_PT: f32 = 1.0;

/// C9：旋转感知「行」的分桶轴值（PDF 点）。与绘图侧 `selection_spans_pt` 按行合并高亮
/// 矩形**同口径**（crates/pdf_core/src/layout/text.rs 的 `row_key_pt` + `ROW_BUCKET_PT`）：
/// rot 偶（0/180）用 `origin_y`（横向行内基线一致）；rot 奇（90/270）用 `origin_x`
/// （旋转后原行在显示空间共享 `origin_x`）。命中字符分桶 = `round(key / 2pt) × 2pt`，
/// 双击选词 / 三击选行按同桶判「同行」。
fn row_bucket_pt(rotation_quarters: u8, c: &PdfTextChar) -> f32 {
    const ROW_BUCKET_PT: f32 = 2.0;
    let key = if rotation_quarters % 2 == 1 {
        c.origin_x
    } else {
        c.origin_y
    };
    (key / ROW_BUCKET_PT).round() * ROW_BUCKET_PT
}

/// C9：词界分隔字符——空白 / U+0000（pdfium 页尾填充）都视为词界，即「词 = 同行内左右
/// 连续非空白字符」。synthetic（盒退化零宽）字符不参与词体（`hit_char` 同样跳过它）。
fn is_word_sep(c: &PdfTextChar) -> bool {
    c.synthetic || c.ch.is_whitespace() || c.ch == '\0'
}

/// C9：命中字符所在**词**的闭区间 `[lo, hi]`：同行（同 [`row_bucket_pt`] 分桶）内左右
/// 扩展到第一个连续非空白字符边界。`hit_char` 保证命中字符非 synthetic；词界归一于
/// [`is_word_sep`]。文本空 / 异常不 panic，退化回落 `[ci, ci]`。
fn word_char_bounds(text: &PageText, ci: usize) -> (usize, usize) {
    let n = text.chars.len();
    if n == 0 {
        return (ci, ci);
    }
    let ci = ci.min(n - 1);
    let bucket = row_bucket_pt(text.rotation_quarters, &text.chars[ci]);
    let mut lo = ci;
    while lo > 0 {
        let p = &text.chars[lo - 1];
        if !is_word_sep(p) && (row_bucket_pt(text.rotation_quarters, p) - bucket).abs() < 1e-3 {
            lo -= 1;
        } else {
            break;
        }
    }
    let mut hi = ci;
    while hi + 1 < n {
        let q = &text.chars[hi + 1];
        if !is_word_sep(q) && (row_bucket_pt(text.rotation_quarters, q) - bucket).abs() < 1e-3 {
            hi += 1;
        } else {
            break;
        }
    }
    (lo, hi)
}

/// C9：命中字符所在**行**（同一 [`row_bucket_pt`] 分桶的整条可视行）的闭区间 `[lo, hi]`。
/// 与词界不同：行覆盖桶内**全部**字符（含空白/填充），即整行可见字符。
fn line_char_bounds(text: &PageText, ci: usize) -> (usize, usize) {
    let n = text.chars.len();
    if n == 0 {
        return (ci, ci);
    }
    let ci = ci.min(n - 1);
    let bucket = row_bucket_pt(text.rotation_quarters, &text.chars[ci]);
    let mut lo = ci;
    while lo > 0
        && (row_bucket_pt(text.rotation_quarters, &text.chars[lo - 1]) - bucket).abs() < 1e-3
    {
        lo -= 1;
    }
    let mut hi = ci;
    while hi + 1 < n
        && (row_bucket_pt(text.rotation_quarters, &text.chars[hi + 1]) - bucket).abs() < 1e-3
    {
        hi += 1;
    }
    (lo, hi)
}

impl PdfViewer {
    // ---- 滚轮缩放 ----

    /// Ctrl+滚轮缩放：页列宽按倍率变化，锚定视口顶部内容点，重算布局。
    /// 瓦片不在此清空——回到可见页时 [`Slot::tile_scale`] 与新密度比对会惰性作废，
    /// 在途旧密度瓦片由 [`super::PdfViewer::collect_tile_results`] 的 scale 守卫丢弃。
    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 滚轮（普通滚动 / Ctrl 缩放）任一都 = 用户直接操作 → 取消进行中的形态变换过渡
        // （用新布局；`cancel_mode_morph` 在 start/zoom 前先立即可用新布局响应滚轮）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        // 仅 Ctrl+滚轮缩放；普通滚轮不拦截（交给滚动容器）。
        //
        // Ctrl 判定 = 事件自带修饰键 ∪ 窗口侧当前修饰键 ∪ Windows 实时硬件键（三重并集）：
        // gpui_windows 给每个滚轮事件附的 modifiers 来自 `current_modifiers()`
        // （= GetKeyState(VK_CONTROL)，gpui_windows/events.rs:1751），它反映的是
        // 线程消息队列态而非实时硬件态，真机曾实测恒 false；窗口侧公开 API
        // `Window::modifiers()`（gpui/src/window.rs:3405，pub fn）在真机同样恒 false；
        // 故再并入 [`os_ctrl_down`]（Windows 走 GetAsyncKeyState 读实时硬件态）兜底，
        // 任一来源为 true 即按 Ctrl 处理。普通滚轮保持不拦截（不调 stop_propagation）。
        let event_ctrl = event.modifiers.control;
        let win_ctrl = window.modifiers().control;
        let os_ctrl = os_ctrl_down();
        let ctrl = event_ctrl || win_ctrl || os_ctrl;
        let delta_y = pan_zoom::wheel_delta_y(event);
        if !ctrl {
            if timing_view() {
                eprintln!(
                    "[{:.1}ms] [VIEW-WHEEL] 普通滚轮 ev_ctrl={} win_ctrl={} os_ctrl={} 不缩放",
                    crate::pdf::timing_ms(),
                    event_ctrl,
                    win_ctrl,
                    os_ctrl,
                );
            }
            // 分页页拍（Facing）= **连续自由滚动 + 2-up**：非 Ctrl 滚轮不拦截
            // （不调 `stop_propagation`）→ 交给滚动容器自由滚动，可停在行中间看到上下两行
            // （与连续模式同一语义）。布局由 cell_rect 定位，滚动语义与连续一致。
            // 普通滚动 = 非「鼠标缩放」水平位移 → 复位非溢出水平偏移/沟槽兜底锚（回中）。
            self.reset_x_zoom();
            return;
        }
        if timing_view() {
            eprintln!(
                "[{:.1}ms] [VIEW-WHEEL] Ctrl ev_ctrl={} win_ctrl={} os_ctrl={} delta_y={:.0} zoom_before={:.2}",
                crate::pdf::timing_ms(),
                event_ctrl,
                win_ctrl,
                os_ctrl,
                pan_zoom::wheel_delta_y(event),
                self.zoom,
            );
        }
        let factor = pan_zoom::zoom_factor(delta_y, ZOOM_STEP);
        if self.grid_mode {
            // 网格**独立缩放**：只改 `grid_zoom` → 卡宽/列数变化（`grid_card_width()` 派生），
            // **不碰单列阅读 `self.zoom`**（退出网格回阅读保持用户阅读缩放）。不复用
            // `adjust_zoom`（那会改 `self.zoom` + 重排单列布局 + 步进 zoom_epoch）；这里只
            // 步进 grid_zoom 并同比重锚 grid_scroll。缩略图**仅跨分桶才失效**——worker 按
            // `grid_bucket_width`（GRID_BUCKET_PX=32 量化）分桶缓存，同一桶内缩放只改卡宽/
            // 列数/滚动重锚，缩略图与在途请求**复用**（连续 Ctrl+滚轮跨多桶时每档全清会
            // 闪占位 + 逐档重栅）；同桶复用、**跨桶保图清在途**（旧桶缩略图保留作桥——渲染
            // 拉伸顶住新卡盒防整屏白闪，只丢旧桶在途请求，下一帧按新分桶重取替换桥）。
            let old_card = self.grid_card_width();
            // 网格**列数钳制**（K167 本线）：随当前视口宽动态钳到 2/9 列（GRID_MAX_COLS /
            // GRID_MIN_COLS，见 `grid_zoom_limits_for_cols`）——不再用阅读共享的
            // [ZOOM_MIN, ZOOM_MAX]。钳界与 `set_grid_zoom`（scroll bounds 口径）同源，
            // 与 render 每帧归一化同一列数契约。
            let (z_min, z_max) = grid_zoom_limits_for_cols(
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                self.grid_viewport(window).0,
                GRID_MAX_COLS,
                GRID_MIN_COLS,
            );
            if pan_zoom::apply_zoom(&mut self.grid_zoom, factor, z_min, z_max) {
                let new_card = self.grid_card_width();
                if (new_card - old_card).abs() > 1e-3 {
                    let ratio = new_card / old_card;
                    let sy = f32::from(-self.grid_scroll.offset().y) * ratio;
                    self.grid_scroll.set_offset(gpui::point(px(0.), px(-sy)));
                    if grid_bucket_width(new_card) != grid_bucket_width(old_card) {
                        // 跨分桶：保图清在途——旧桶缩略图保留作桥（渲染拉伸顶住，防整屏
                        // 占位白闪），只丢弃旧桶在途请求；新桶图异步到达后替换桥。
                        self.reset_grid_dispatch_for_zoom_bucket();
                    }
                    cx.notify();
                }
            }
        } else {
            // 真实 Ctrl+滚轮：以**鼠标所指页面点为焦点**缩放。`window_to_pt` 命中页 →
            // 捕获 `ZoomMouseFocus`（鼠标窗位 + 页内 PDF 点），缩放前后该内容点钉在鼠标
            // 屏幕位（连续/Facing 两模式同生）；命中空白（沟槽/留白/状态栏）→ `None` →
            // 与无焦点 `adjust_zoom` 完全一致（视口顶锚，既有 Z1 语义）。
            let focus = self
                .window_to_pt(window, event.position)
                .map(|(page, px, py)| ZoomMouseFocus {
                    pos: event.position,
                    page,
                    px,
                    py,
                });
            self.adjust_zoom_mouse(factor, focus, window, cx);
        }
        cx.stop_propagation();
        if timing_view() {
            eprintln!(
                "[{:.1}ms] [VIEW-WHEEL] adjust_zoom 后 zoom={:.2} page_width={:.0}",
                crate::pdf::timing_ms(),
                self.zoom,
                self.page_width(),
            );
        }
    }

    /// 应用缩放因子并维护其后的一致性（**无鼠标焦点**——视口顶锚）：锚定滚动偏移、重算
    /// 页列布局，经 [`super::PdfViewer::zoom_target`] 落地。⚠️ **仅测试/程序化直接驱动**
    /// （view.rs `minimal_viewer` 系列直调验证 Z1 顶锚公式）：真实 Ctrl+滚轮已改走带鼠标
    /// 焦点的 [`Self::adjust_zoom_mouse`]，**生产零调用** → `#[cfg(test)]` 门控防 dead-code
    /// 告警。共享落地实现 [`super::PdfViewer::zoom_target_impl`]（与 `set_zoom_abs` 同一逻辑，
    /// K32）。
    #[cfg(test)]
    pub(super) fn adjust_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.zoom_target(self.zoom * factor, cx);
    }

    /// 带**可选鼠标焦点**的滚轮缩放（真实 Ctrl+滚轮专属）：`focus = Some` → 鼠标所指
    /// 页面内容点缩放前后钉在同一屏幕位置（连续/Facing 两模式同式）；`None`（命中
    /// 空白）→ 与无焦点缩放完全一致（视口顶锚）。落地在
    /// [`super::PdfViewer::zoom_target_mouse`]（与绝对缩放共用 [`super::PdfViewer::zoom_target_impl`]）。
    pub(super) fn adjust_zoom_mouse(
        &mut self,
        factor: f32,
        focus: Option<ZoomMouseFocus>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_target_mouse(self.zoom * factor, focus, window, cx);
    }

    /// 页列 wrap 宽度 = 滚动容器实际可视宽。⚠️ 不用 `window.bounds()`（那是全窗口宽）：
    /// 侧边栏开启时可视区比窗口窄，若 wrap 按窗口宽居中，页列会相对可视区整体右偏。
    /// 首帧未布局时 `scroll.bounds()` 宽为 0，回退到窗口宽——只影响首帧，布局后即校正。
    pub(super) fn wrap_width(&self, window: &Window, page_width: f32) -> f32 {
        let view = f32::from(self.scroll.bounds().size.width);
        let view = if view > 0.0 {
            view
        } else {
            window.bounds().size.width.as_f32()
        };
        view.max(page_width + 2.0 * PAGE_PAD_X)
    }

    /// 是否**横向溢出**（内容宽于视口、可横向平移）。两条件缺一不可：
    /// - `max_offset().x > 1px`：内容确实宽于视口（防 0.x 的舍入抖动）；
    /// - `zoom > 1`：**放大**产生的溢出才是用户可感知的「被截断」。适配宽（`zoom==1`）
    ///   时页宽基线随容器收敛，哪怕容器临时窄于页宽+边距（窗口回退基线未收敛的瞬时
    ///   ~46px 级溢出），也仍按「选中文本」处理——否则 shell b1 在打开头几帧即拖选会
    ///   被误切进平移（选中路径回归）。
    ///
    /// 溢出时左键拖拽语义从「选中文本」切换为「平移页面」（行为表见 [`Self::on_mouse_down`]）。
    pub(crate) fn horizontal_overflow(&self) -> bool {
        self.scroll.max_offset().x > px(1.) && self.zoom > 1.0 + 1e-4
    }
}

impl PdfViewer {
    // ---- P2 文本层：命中测试 / 选区 / 复制 / 懒加载缓存 ----

    /// 窗口坐标 → 页内 PDF 点 `(page, px_pdf, py_pdf)`（y up）。坐标链与 `hit_test`
    /// 同源（窗口 → 滚动局部 → wrap → 列 → `content_to_local` 定页 → `local_to_pt` 还原
    /// PDF 点）；点空白（列外/页间沟槽）返回 `None`。`hit_test` 在其上再叠 `hit_char`
    /// 定字符；注释命中（灰框）直接用它判定点是否落在 pending quads 内、无需文本层。
    pub(super) fn window_to_pt(
        &self,
        window: &Window,
        pos: Point<Pixels>,
    ) -> Option<(usize, f32, f32)> {
        if self.dims.is_empty() {
            return None;
        }
        let bounds = self.scroll.bounds();
        let mx = pos.x.as_f32() - bounds.left().as_f32();
        let my = pos.y.as_f32() - bounds.top().as_f32();
        let off = self.scroll.offset();
        let wx = mx - off.x.as_f32();
        let wy = my - off.y.as_f32();
        // 分页页拍（R3）：内容坐标 (wx,wy)（显示 px）。y 轴 = row_top×zoom 均匀缩放 → 由
        // `wy/zoom` 定行；对该行每页用**唯一显示矩形源** `paged_display_rect` 做包含性复核
        // （水平已按视口重算居中、非均匀缩放，不能再 ÷zoom 走 `page_at`）。命中 → 页内局部
        // 显示坐标 → 按卡显示宽（rect.w）还原 PDF pt。间隙/留白/越界 → None（同连续语义）。
        if self.paged_mode_active() {
            let layout = self.paged_layout_cell.borrow().clone()?;
            if layout.rows == 0 {
                return None;
            }
            let zoom = self.zoom.max(0.01);
            let r = layout.row_index_at_y(wy / zoom)?;
            let s = layout.row_page_start[r];
            let e = layout.row_page_start[r + 1].min(self.dims.len());
            for i in s..e {
                let Some(rect) = self.paged_display_rect(i) else {
                    continue;
                };
                if wx >= rect.x && wx < rect.x + rect.w && wy >= rect.y && wy < rect.y + rect.h {
                    let dim = self.dims[i];
                    let pw = rect.w; // 显示宽 = 卡宽（= page_cell_width(i)，同口径）
                    let scale = render_scale(pw, window.scale_factor(), dim.0);
                    let (px_, py_) = local_to_pt(wx - rect.x, wy - rect.y, dim.0, dim.1, pw, scale);
                    return Some((i, px_, py_));
                }
            }
            return None;
        }
        let page_width = self.page_width();
        let wrap_w = self.wrap_width(window, page_width);
        // 连续页列水平原点 = `column_left + x_zoom_offset`（非溢出鼠标缩放偏移，渲染同口径）。
        let cx = wx - (column_left(wrap_w, page_width) + self.x_zoom_offset);
        let (page, lx, ly) = content_to_local(&self.dims, &self.page_tops, page_width, cx, wy)?;
        let scale = render_scale(page_width, window.scale_factor(), self.dims[page].0);
        let (px_, py_) = local_to_pt(
            lx,
            ly,
            self.dims[page].0,
            self.dims[page].1,
            page_width,
            scale,
        );
        Some((page, px_, py_))
    }

    /// 页内 PDF 点 `(page, px_pdf, py_pdf)` → **窗口坐标**（[`Self::window_to_pt`] 的纯逆变换，
    /// 缩放鼠标锚[`super::PdfViewer::zoom_target_impl`]用：求「同一内容点缩放后落在哪」；
    /// `pub(crate)`：测试探针据此把锚点函数定位到鼠标处）。
    /// 坐标链与 [`Self::char_window_pos`] **完全同源**：`pt_to_local`（每页真实显示宽
    /// [`super::PdfViewer::page_cell_width`]，连续=Facing 同口径）→ [`Self::page_local_to_window`]
    /// ——保证 `test` 中「缩放前 `window_to_pt(m)` 命中、缩放后 `pt_to_window` 钉回」用的是
    /// 渲染/命中同一条几何链，锚点误差仅剩 fp 舍入与设备网格半像素（≤0.5 逻辑 px）。
    pub(crate) fn pt_to_window(
        &self,
        window: &Window,
        page: usize,
        px: f32,
        py: f32,
    ) -> gpui::Point<Pixels> {
        let dim = self.dims[page];
        // 页宽口径与正向 [`Self::window_to_pt`] 对齐（加 `paged_mode_active()` 门控）：
        // Facing→Continuous 切换后同帧内 `paged_layout_cell` 快照可能残留 → 若直接走
        // [`super::PdfViewer::page_cell_width`] 会读到陈旧 Facing `cell_w_per_row`，与下方
        // `page_local_to_window` 的连续分支（`page_width()`）口径错位 → 鼠标锚 `after` 漂移。
        let page_width = if self.paged_mode_active() {
            self.page_cell_width(page)
        } else {
            self.page_width()
        };
        let scale = render_scale(page_width, window.scale_factor(), dim.0);
        let (lx, ly) = pt_to_local(px, py, dim.0, dim.1, page_width, scale);
        self.page_local_to_window(window, page, lx, ly)
    }

    /// 窗口坐标 → (页号, 字符索引)。点空白（列外/页间沟槽/无文本页）返回 `None`。
    pub(super) fn hit_test(&self, window: &Window, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let (page, px_, py_) = self.window_to_pt(window, pos)?;
        let text = self.text_pages.get(&page)?;
        hit_char(text, px_, py_).map(|ci| (page, ci))
    }

    // ---- 图片命中 / 选中 / 「复制图片」取数（P 图片对象交互）----
    //
    // 与文本层同款坐标链（`window_to_pt` → 页内 PDF 点 → `image_pages` 页图片盒），
    // 页图片盒由 [`super::PdfViewer::prefetch_images`] 与文本层同节奏懒加载预取；
    // 未缓存/未命中 → `None`（回落到文本划选语义）。

    /// 窗口坐标 → (页号, 对象下标)：点落在某页某张图片盒内（1pt 容差）→ 取**该页最上层**
    /// （对象顺序最靠后）命中盒；否则 `None`。页图片盒未缓存（预取未落地）视为未命中。
    pub fn image_at_window_pos(
        &self,
        window: &Window,
        pos: Point<Pixels>,
    ) -> Option<(usize, usize)> {
        let (page, px_, py_) = self.window_to_pt(window, pos)?;
        let boxes = self.image_pages.get(&page)?;
        // 倒序找最上层：后绘制图片覆盖先绘制者（点击上层命中上层，同注释最近优先精神）。
        boxes
            .iter()
            .rev()
            .find(|b| b.contains_pt_tol(px_, py_, IMAGE_HIT_TOL_PT))
            .map(|b| (page, b.obj_index))
    }

    /// 图片盒 → **窗口坐标**（盒中心；测试探针/右键命中定位用）。页图片盒未缓存或
    /// 对象下标不存在 → `None`。坐标链与 [`Self::char_window_pos`] 同源（`pt_to_local`
    /// 翻转 → `page_local_to_window`）。
    pub fn image_pos(
        &self,
        window: &Window,
        page: usize,
        obj_index: usize,
    ) -> Option<gpui::Point<Pixels>> {
        if page >= self.dims.len() {
            return None;
        }
        let b = self
            .image_pages
            .get(&page)?
            .iter()
            .find(|b| b.obj_index == obj_index)?;
        let dim = self.dims[page];
        // 每页真实显示宽（连续 = page_width；分页 = cell 宽 × zoom），与 char_window_pos 同口径。
        let page_width = self.page_cell_width(page);
        let scale = render_scale(page_width, window.scale_factor(), dim.0);
        let (lx0, ly0) = pt_to_local(b.x0, b.y1, dim.0, dim.1, page_width, scale); // (left, top → 小 y)
        let (lx1, ly1) = pt_to_local(b.x1, b.y0, dim.0, dim.1, page_width, scale); // (right, bottom → 大 y)
        Some(self.page_local_to_window(window, page, (lx0 + lx1) / 2.0, (ly0 + ly1) / 2.0))
    }

    /// 页图片盒访问器（shell 测试/定位用）：页未缓存（预取未落地）→ `None`；
    /// 页已缓存但无图 → `Some(&[])`。返回的盒为 PDF 点、y 向上。
    pub fn image_boxes(&self, page: usize) -> Option<&[PdfImageBox]> {
        self.image_pages.get(&page).map(Vec::as_slice)
    }

    /// 把某图置为选中（右键「未选中则先选中」/ 测试直接驱动）。不触碰文本选区
    /// （互斥只发生在**左键**点击路径，右键仅选中图片、保留文本选区语义）。
    pub fn select_image(&mut self, page: usize, obj_index: usize, cx: &mut Context<Self>) {
        if self.selected_image != Some((page, obj_index)) {
            self.selected_image = Some((page, obj_index));
            cx.notify();
        }
    }

    /// 触发「复制图片」取数：按选中图**自然分辨率**经 worker 取紧凑 BGRA 像素，
    /// 返回结果通道（oneshot：`Some(PdfImagePixels)` / 无选中/对象失效/取位图失败
    /// `None`）。取数是**按需一次性**、不缓存像素（大图驻留浪费，只过一手剪贴板）。
    pub fn request_image_pixels(
        &self,
        page: usize,
        obj_index: usize,
    ) -> Option<mpsc::Receiver<Option<PdfImagePixels>>> {
        let worker = self.worker.as_ref()?;
        let boxes = self.image_pages.get(&page)?;
        let b = boxes.iter().find(|b| b.obj_index == obj_index)?;
        let w = b.natural_w.max(1);
        let h = b.natural_h.max(1);
        Some(worker.image_pixels(self.doc_id, page, obj_index, w, h))
    }

    /// 鼠标按下：聚焦（供 Ctrl+C）。**同时关闭选中弹卡**（点卡片外 / 重新开始拖选 /
    /// 点击 PDF 任意处都会先走到这里——卡片在独立浮层上，卡片自身点击不会冒泡到此）。
    /// 命中 → 置锚点/活动端并进入拖拽；点空白 → 清空选区。
    ///
    /// **左键拖拽行为表**（超宽 vs 适配宽）：
    /// - 未横向溢出（正常适配宽度）：按下 → 命中选中起点；拖拽 → 扩展选区；
    ///   松手 → 弹选中菜单（既有语义，完整保留）。
    /// - 横向溢出（Ctrl+滚轮放大后内容宽于视口）：按下 → 进入平移（`panning=true`）；
    ///   拖拽 → 页面跟手移动（`on_mouse_move`）；松手 → 结束平移（无选中、无菜单）。
    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 鼠标点击 = 用户直接操作 → 取消进行中的形态变换过渡（用新布局）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        self.focus_handle.focus(window, cx);
        self.sel_card = None;
        if event.button != MouseButton::Left {
            return;
        }
        // 超宽平移：左键按下即进入平移（不依赖命中文本），不进选中。
        if self.horizontal_overflow() {
            // 平移 = 非「鼠标缩放」水平位移 → 复位非溢出水平偏移/沟槽兜底锚（回中）。
            self.reset_x_zoom();
            self.panning = true;
            self.pan_origin = event.position;
            self.pan_offset0 = self.scroll.offset();
            self.selecting = false;
            cx.notify();
            return;
        }
        // 图片命中优先于文本划选：左键单击页内图片 → 选中该图（描框高亮）+ **互斥清除**
        // 文本选区（不回落到拖选起点、不弹卡）。
        if let Some(img) = self.image_at_window_pos(window, event.position) {
            self.selected_image = Some(img);
            self.sel_anchor = None;
            self.sel_active = None;
            self.selecting = false;
            cx.notify();
            return;
        }
        // 未命中图片（点文字/空白）：清除图片选中（文本选区逻辑不变）。
        if self.selected_image.take().is_some() {
            cx.notify();
        }
        match self.hit_test(window, event.position) {
            Some(pos) => {
                // C9：双击 / 三击按点击计数扩展选区（词 / 行），单击 = 点位选中（既有语义
                // 完整保留）。gpui 双击序列：第一击 `click_count=1` 先点位选中、第二击
                // `=2` 才扩为词、第三击 `=3` 扩为整行——与网格双击「先单击选中、再双击处理」
                // 同套点击计数语义（见 open.rs `grid_click_commit`）。文本页未缓存 / 词界
                // 退化 → 回落点位选中。行 / 词界算法与选区高亮矩形同口径（旋转感知分桶，
                // 见 [`row_bucket_pt`] / [`word_char_bounds`] / [`line_char_bounds`]）。
                let (anchor, active) = if let Some(text) = self.text_pages.get(&pos.0) {
                    if event.click_count >= 3 {
                        let (lo, hi) = line_char_bounds(text, pos.1);
                        (Some((pos.0, lo)), Some((pos.0, hi)))
                    } else if event.click_count >= 2 {
                        let (lo, hi) = word_char_bounds(text, pos.1);
                        (Some((pos.0, lo)), Some((pos.0, hi)))
                    } else {
                        (Some(pos), Some(pos))
                    }
                } else {
                    (Some(pos), Some(pos))
                };
                self.sel_anchor = anchor;
                self.sel_active = active;
                self.selecting = true;
            }
            None => {
                self.sel_anchor = None;
                self.sel_active = None;
                self.selecting = false;
            }
        }
        cx.notify();
    }

    /// 按住左键拖拽 → 活动端随鼠标更新（选区实时扩展/收缩）。
    /// 平移模式（超宽）：滚动偏移 = 按下时快照 + 指针位移（页面跟手，`window.mouse_position`
    /// 比拖拽事件 position 即时——gpui 移动事件可被上层消费，mouse_position 是真实光标）。
    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 鼠标移动：**仅主动交互**（按住平移 / 拖选）才取消形态变换——裸悬停（无按键）让
        // 动画播完（Folio「点击/拖拽/滚动/缩放才取消」；评审 A-E/B-F 收敛）。真实滚动位移 /
        // wheel / 滚动条漂移 / 键盘 / 程序化跳页缩放由各自挂点保留取消链。
        if (self.panning || self.selecting) && self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        if self.panning {
            let delta = window.mouse_position() - self.pan_origin;
            self.scroll.set_offset(self.pan_offset0 + delta);
            cx.notify();
            return;
        }
        // 兜底自愈：`selecting` 臂若因任一路径漏配 `mouse_up` 而滞留（菜单/弹层关闭、
        // 事件被上层 stop_propagation 吃掉等），下一次「未按住左键」的移动即复位——
        // 防止菜单点击后无按键移动被误当拖选。正常拖选期间移动事件携带
        // `pressed_button=Left`（`dragging()` 为真）不触发；松手由 `on_mouse_up` 正常复位。
        if self.selecting && !event.dragging() {
            self.selecting = false;
            cx.notify();
            return;
        }
        if !self.selecting {
            return;
        }
        let pos = window.mouse_position();
        if let Some(cur) = self.hit_test(window, pos)
            && self.sel_active != Some(cur)
        {
            self.sel_active = Some(cur);
            cx.notify();
        }
    }

    /// 松开：拖拽结束（`selecting` 复位），**选区保留**（anchor + active 都在，可 Ctrl+C）。
    /// Phase B1：若是一次**真实拖选**（松手时光标 ≠ 按下点，即选区非空）→ 在**松开鼠标处**
    /// 弹操作菜单（复制/高亮/删除线/下划线，同右键菜单定位在点击处），并清「灰框」焦
    /// （选区高亮接管）；单击（锚==活动）不弹卡 → **灰框命中**：点在待存注释 quads 内 →
    /// 框住该注释文字（点非注释文字 → 清灰框）。
    pub(super) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 鼠标松手 = 用户直接操作 → 取消进行中的形态变换过渡（用新布局；幂等）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        // 平移模式松手：结束平移、不弹选中菜单。放最前（先于 `if !self.selecting`）。
        if self.panning {
            self.panning = false;
            self.selecting = false;
            cx.notify();
            return;
        }
        if !self.selecting {
            return;
        }
        self.selecting = false;
        // P3 安全声明（不改行为）：selection 非空即弹卡——含双击/三击选词（a≠b），与
        // on_mouse_down 设区间一致；单击（a==b，锚==活动）不弹卡走灰框命中分支。
        let dragged = self.selection().is_some_and(|(a, b)| a != b);
        if dragged {
            self.focused_annot = None;
            // 菜单位于松手处（窗口坐标，锚点 TopLeft，越界由渲染层 snap 夹回）——
            // 与右键菜单「点在哪出在哪」的交互一致，而非选区几何中心（K39）。
            self.sel_card = Some(SelCard {
                pos: event.position,
                scroll: self.scroll.offset(),
            });
        } else {
            // 单击：命中待存注释 → 置灰框；点非注释文字 → 清灰框
            let hit = self
                .window_to_pt(window, event.position)
                .and_then(|(page, px, py)| self.pending_annot_at_pt(page, px, py));
            if self.focused_annot != hit {
                self.focused_annot = hit;
            }
        }
        cx.notify();
    }

    /// 快捷键：`Ctrl/Cmd+C` 复制选区；`Ctrl/Cmd+Z` 撤销上一条待存编辑（注释/页面操作）
    /// 且 stop_propagation 不再冒泡给全局编辑器 Undo；`Esc` 关闭选中弹卡。
    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 键盘 = 用户直接操作 → 取消进行中的形态变换过渡（用新布局；幂等）。
        if self.morph_running_resolved() {
            self.cancel_mode_morph(cx);
        }
        let m = event.keystroke.modifiers;
        // P3：仅在实际状态变更分支置 changed（末尾据此 notify；未命中任何键不 notify）。
        let mut changed = false;
        if (m.control || m.platform) && !m.alt && !m.shift && event.keystroke.key == "c" {
            // 复制到剪贴板不改视图状态 → 不置 changed（无需重绘）。
            self.copy_selection(window, cx);
        }
        // 旋转（切3）：Ctrl+R 顺旋 90°（quarter=+1）、Ctrl+Shift+R 逆旋 90°（quarter=−1），
        // 仅阅读态（非网格）对「旋转前当前页」（索引同页）生效；命中 → stop_propagation 不
        // 冒泡给全局（切3 已核实全仓 ctrl-r 无占用：base/actions.rs 的 ctrl-right 是方向键）。
        if (m.control || m.platform) && !m.alt && event.keystroke.key == "r" && !self.grid_mode {
            let q = if m.shift { -1 } else { 1 };
            if let Some((pg, _)) = self.current_page() {
                self.rotate_pages(vec![pg.saturating_sub(1)], q, cx);
                cx.stop_propagation();
                changed = true;
            }
        }
        if (m.control || m.platform)
            && !m.alt
            && !m.shift
            && event.keystroke.key == "z"
            && !self.undo_stack.is_empty()
        {
            self.undo_last(cx);
            cx.stop_propagation();
            changed = true;
        }
        if event.keystroke.key == "escape" && self.sel_card.is_some() {
            self.sel_card = None;
            // 与相邻 grid_drag 分支一致：消费 Esc 后 stop_propagation，防全局 Esc 双消费。
            cx.stop_propagation();
            changed = true;
        }
        // wave6：网格拖拽中 Esc → 取消拖拽（放弃提交、选中保持原样），并 stop_propagation
        // 不冒泡给全局（避免其它 Escape 消费方误处理）。
        if event.keystroke.key == "escape" && self.grid_drag.is_some() {
            self.grid_drag_cancel(cx);
            cx.stop_propagation();
            changed = true;
        }
        // P3：仅在实际状态变更分支 notify（未命中任何键不 notify，省无谓重绘）。
        if changed {
            cx.notify();
        }
    }

    /// 把当前选区文本写入系统剪贴板。
    pub(super) fn copy_selection(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// 归一化选区（锚点 ≤ 活动端，页号与字符索引均按此序）。
    pub(super) fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let a = self.sel_anchor?;
        let b = self.sel_active?;
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    /// 选区文本：逐页取**已缓存**文本（缺页跳过，尽力而为），跨页以 `\n` 拼接。
    /// `pub`：Phase B 选中弹卡「复制」与 shell 测试共享同一实现。
    pub fn selected_text(&self) -> Option<String> {
        let ((ap, ac), (bp, bc)) = self.selection()?;
        let mut out = String::new();
        for page in ap..=bp {
            let Some(text) = self.text_pages.get(&page) else {
                continue;
            };
            let n = text.chars.len();
            if n == 0 {
                continue;
            }
            let lo = if page == ap { ac.min(n - 1) } else { 0 };
            let hi = if page == bp { bc.min(n - 1) } else { n - 1 };
            if lo > hi {
                continue;
            }
            let seg = page_segment_text(text, lo, hi);
            if seg.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&seg);
        }
        (!out.is_empty()).then_some(out)
    }

    // ---- Phase B1：选中弹卡（坐标几何 + 生命周期 + 注释写回）----

    /// 页卡局部 `(page, lx, ly)` → **窗口坐标**。坐标链与 [`Self::hit_test`] 同源互逆：
    /// 页卡局部 → 内容(wrap)坐标（加 [`column_left`] / `page_tops`）→ 窗口坐标
    /// （加滚动容器原点与本帧滚动偏移）。`SelCard` 锚点与 `char_window_pos` 共用。
    pub(super) fn page_local_to_window(
        &self,
        window: &Window,
        page: usize,
        lx: f32,
        ly: f32,
    ) -> gpui::Point<Pixels> {
        let bounds = self.scroll.bounds();
        let off = self.scroll.offset();
        // 分页页拍（R4）：页内容原点 = `paged_display_rect(page).origin`（唯一显示矩形源，
        // 水平按视口居中，与渲染定位同源），页内局部坐标加在其上、再加滚动偏移 → 窗口坐标。
        if self.paged_mode_active()
            && let Some(rect) = self.paged_display_rect(page)
        {
            let cx = rect.x + lx;
            let cy = rect.y + ly;
            return gpui::point(
                px(bounds.left().as_f32() + cx + off.x.as_f32()),
                px(bounds.top().as_f32() + cy + off.y.as_f32()),
            );
        }
        let page_width = self.page_width();
        let wrap_w = self.wrap_width(window, page_width);
        // 连续页列水平原点 = `column_left + x_zoom_offset`（非溢出鼠标缩放偏移，命中同口径）。
        let cx = column_left(wrap_w, page_width) + self.x_zoom_offset + lx;
        let cy = self.page_tops.get(page).copied().unwrap_or(0.0) + ly;
        gpui::point(
            px(bounds.left().as_f32() + cx + off.x.as_f32()),
            px(bounds.top().as_f32() + cy + off.y.as_f32()),
        )
    }

    /// 字符索引 → **窗口坐标**（字符盒中心；`page` 文本未缓存 / 索引越界 → `None`）。
    /// Phase B2 测试/探针定位拖选起点用（shell `app::tests` 经真实拖选驱动弹卡）。
    pub fn char_window_pos(
        &self,
        window: &Window,
        page: usize,
        idx: usize,
    ) -> Option<gpui::Point<Pixels>> {
        if page >= self.dims.len() {
            return None;
        }
        let text = self.text_pages.get(&page)?;
        let c = text.chars.get(idx)?;
        if c.synthetic || c.right <= c.left || c.top <= c.bottom {
            return None;
        }
        let dim = self.dims[page];
        // 每页真实显示宽（连续 = page_width；分页 = cell 宽 × zoom，R3 反向命中同口径）。
        let page_width = self.page_cell_width(page);
        let scale = render_scale(page_width, window.scale_factor(), dim.0);
        let (lx0, ly0) = pt_to_local(c.left, c.top, dim.0, dim.1, page_width, scale);
        let (lx1, ly1) = pt_to_local(c.right, c.bottom, dim.0, dim.1, page_width, scale);
        Some(self.page_local_to_window(window, page, (lx0 + lx1) / 2.0, (ly0 + ly1) / 2.0))
    }

    /// 选区包围盒（**窗口坐标**）：逐页把 [`selection_spans_pt`] 的 span 转窗口坐标取并集。
    /// 缺文本页跳过（与 `selected_text` 尽力而为口径一致）；无任何 span → `None`。
    fn selection_window_bounds(&self, window: &Window) -> Option<((f32, f32), (f32, f32))> {
        let ((ap, ac), (bp, bc)) = self.selection()?;
        let scale_factor = window.scale_factor();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for page in ap..=bp {
            let Some(text) = self.text_pages.get(&page) else {
                continue;
            };
            // P3：缺 dims 页跳过（尽力而为，与 selected_text 口径一致），不再整段 None。
            let Some(&dim) = self.dims.get(page) else {
                continue;
            };
            let n = text.chars.len();
            if n == 0 {
                continue;
            }
            let lo = if page == ap { ac.min(n - 1) } else { 0 };
            let hi = if page == bp { bc.min(n - 1) } else { n - 1 };
            if lo > hi {
                continue;
            }
            // 每页真实显示宽（连续 = page_width；分页 = cell 宽 × zoom，与命中同口径）。
            let page_width = self.page_cell_width(page);
            let scale = render_scale(page_width, scale_factor, dim.0);
            for (l, b, r, t) in selection_spans_pt(text, lo, hi) {
                let (x0, y_top) = pt_to_local(l, t, dim.0, dim.1, page_width, scale);
                let (x1, y_bottom) = pt_to_local(r, b, dim.0, dim.1, page_width, scale);
                let tl = self.page_local_to_window(window, page, x0.min(x1), y_top.min(y_bottom));
                let br = self.page_local_to_window(window, page, x0.max(x1), y_top.max(y_bottom));
                min_x = min_x.min(f32::from(tl.x));
                min_y = min_y.min(f32::from(tl.y));
                max_x = max_x.max(f32::from(br.x));
                max_y = max_y.max(f32::from(br.y));
            }
        }
        (min_x.is_finite()).then_some(((min_x, min_y), (max_x, max_y)))
    }

    /// 弹卡锚点（**仅测试探针用**：无真实鼠标位置可取）：选区包围盒**上缘中心**上方一点。
    /// 真实拖选路径已改用「松手处窗口坐标」（`on_mouse_up` 的 `event.position`）。
    /// 取不到包围盒 → `None`。
    pub(super) fn selection_card_anchor(&self, window: &Window) -> Option<gpui::Point<Pixels>> {
        let ((min_x, min_y), (max_x, _)) = self.selection_window_bounds(window)?;
        Some(gpui::point(px((min_x + max_x) / 2.0), px(min_y - 8.0)))
    }

    /// 关闭选中弹卡（点卡片外 / 重新拖选 / 滚动 / Esc 均走此收敛）。
    pub(super) fn close_sel_card(&mut self, cx: &mut Context<Self>) {
        if self.sel_card.take().is_some() {
            cx.notify();
        }
    }

    /// 把当前选区逐页转 PDF pt quad（y 向上），合并成**一次**批量注释写回源文件（跨页
    /// 也只一次落盘 + 一次重载，见 [`super::open::PdfViewer::submit_annotations`] 的竞态
    /// 说明）；完成后清选区 + 关卡。缺文本页跳过（尽力而为）。
    pub(super) fn annotate_selection(&mut self, kind: AnnotKind, cx: &mut Context<Self>) {
        let Some(((ap, ac), (bp, bc))) = self.selection() else {
            return;
        };
        let mut items: Vec<AnnotateItem> = Vec::new();
        for page in ap..=bp {
            let Some(text) = self.text_pages.get(&page).cloned() else {
                continue;
            };
            let n = text.chars.len();
            if n == 0 {
                continue;
            }
            let lo = if page == ap { ac.min(n - 1) } else { 0 };
            let hi = if page == bp { bc.min(n - 1) } else { n - 1 };
            if lo > hi {
                continue;
            }
            if page >= self.dims.len() {
                continue;
            }
            let quads: Vec<QuadPt> = selection_spans_pt(&text, lo, hi)
                .into_iter()
                .map(|(l, b, r, t)| QuadPt {
                    x0: l,
                    y0: b,
                    x1: r,
                    y1: t,
                })
                .collect();
            if quads.is_empty() {
                continue;
            }
            items.push(AnnotateItem {
                page_index: page,
                kind,
                quads,
            });
        }
        if items.is_empty() {
            return;
        }
        self.submit_annotations(items, cx);
        // 写完即清选区与卡片（注释已上屏，选区高亮不再保留）。
        self.sel_anchor = None;
        self.sel_active = None;
        self.sel_card = None;
        cx.notify();
    }

    /// 页内 PDF 点是否落在某条待存注释的 quads 内（含点击容差 [`ANNOT_HIT_TOL_PT`]）。
    /// 多条叠实时取**最近添加**的一条（用户通常点最新高亮）。
    fn pending_annot_at_pt(&self, page: usize, px: f32, py: f32) -> Option<u64> {
        self.pending_annots
            .iter()
            .rev()
            .filter(|a| a.page == page)
            .find(|a| {
                a.quads_pt.iter().any(|q| {
                    let (x0, y0) = (q.x0.min(q.x1), q.y0.min(q.y1));
                    let (x1, y1) = (q.x0.max(q.x1), q.y0.max(q.y1));
                    px >= x0 - ANNOT_HIT_TOL_PT
                        && px <= x1 + ANNOT_HIT_TOL_PT
                        && py >= y0 - ANNOT_HIT_TOL_PT
                        && py <= y1 + ANNOT_HIT_TOL_PT
                })
            })
            .map(|a| a.id)
    }

    /// 右键/点击命中待存注释：`pos` 落在某条注释 quads 内 → 置灰框焦并返回 id；
    /// 否则清灰框返回 `None`。壳层右键菜单据此决定是否追加「删除注释」。
    pub fn focus_annot_at_window_pos(
        &mut self,
        window: &Window,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let hit = self
            .window_to_pt(window, pos)
            .and_then(|(page, px, py)| self.pending_annot_at_pt(page, px, py));
        if self.focused_annot != hit {
            self.focused_annot = hit;
            cx.notify();
        }
        hit
    }

    /// 测试探针（shell `app::tests` 用）：跳过真实拖选几何，直接把选区设为 `(lo, hi)`
    /// 并弹卡——等价于「拖选到 lo→hi 后松手」。真实拖选状态机路径由
    /// `char_window_pos + simulate_mouse_*` 的端到端用例另盖。
    pub fn open_selection_card_for_test(
        &mut self,
        lo: (usize, usize),
        hi: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.sel_anchor = Some(lo);
        self.sel_active = Some(hi);
        self.selecting = false;
        if let Some(pos) = self.selection_card_anchor(window) {
            self.sel_card = Some(SelCard {
                pos,
                scroll: self.scroll.offset(),
            });
        }
        cx.notify();
    }
}
