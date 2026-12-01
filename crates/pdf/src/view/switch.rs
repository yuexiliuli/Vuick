//! PDF 阅读器子模块：模式切换**轻过渡覆盖层**（B1，2026-12-01 三态合一战役）。
//!
//! 背景：morph 整族退役后，Continuous↔Facing 切换若纯直切，to 带**新进页**在目标密度封面
//! 未就绪前会落「纸白占位」15–70ms（真机采帧实证）——用户点名要消灭的白卡原样保留。
//! 因此按 Folio「过渡内容恒为图」语义做**轻过渡覆盖层**：
//! - **捕捉 `begin_switch_overlay`**（`set_page_mode` 真实翻转前、非网格态）：按当前
//!   阅读模式可见带取页、算**静态 from-rect**（旧模式 + 旧滚动折算的 root 覆盖层坐标）、
//!   内容 = 读侧 `page_base_image` 底图链（cover → prev_cover → prefetch → mid → thumb，
//!   **宁糊不白语义翻转**：低清 > 白卡——任何档有图即画；仅当该页任何档都无图才回落
//!   [`render::placeholder_paper_bg`]，与 body 占位同源同色，**不是**旧 morph 的
//!   `img=None` 白卡占位条目）。
//! - **泵 `pump_switch_overlay`**（`ensure_window` 顶部）：目标阅读带全部页 body 同链
//!   base 就绪 → **早退摘罩**；否则推到 [`SWITCH_HOLD_MS`] cap 到点整层硬摘。摘罩前把
//!   各页重绑为 body 当前同链 base（同 Arc，零 pop）。overlay 活跃期 `on_next_frame`
//!   登记续拍（K222：静止窗也要调度下一帧，禁 draw 相位裸 notify）。
//! - **门**：`reduce_motion` / 网格模式 / 未加载 / 滚动容器未布局 → 不建会话（直切）。
//! - **K224**：本线无 root 淡入（`mode_switch_gen` 与 `with_animation` 整族退役），
//!   覆盖层 id 全程稳定、不随模式切换步进 → 无「重挂同 id 的 AnimationElement 重启骤暗」。
//! - **取消/释放**：`apply_loaded`（重载）与 `release`（关闭）清空覆盖层（其图来自将被
//!   drain 的槽位 Arc）；切换期交互（滚轮/点击/缩放）本线**不取消**——覆盖层 ≤96ms、
//!   零监听透传，交互落到下层 body 照常（body 恒渲染）；快速重切由 `set_page_mode`
//!   替换式 `begin_switch_overlay` 直接换会话。

use super::*;
use crate::pdf::layout::Rect;

/// 轻过渡覆盖层**保持时长**（ms）。真机白卡窗 15–70ms + 余量 ≈ 6 帧×16ms；到点未就绪页
/// 按 body 同链 base 重绑后整层硬摘（body 以纸白占位 + 常态调度继续级联填充）。
pub(crate) const SWITCH_HOLD_MS: f32 = 96.0;

/// 轻过渡覆盖层**单页**：切换瞬间钉住的内容快照 + 静态 from-rect。
pub(crate) struct SwitchPage {
    /// 页下标（原页序；Continuous/Facing 共享同一文档页编号）。
    pub(crate) page: usize,
    /// 旧模式矩形（root 覆盖层坐标；含旧滚动位移 + 设备网格 snap，与旧渲染同口径，静态）。
    pub(crate) rect: Rect,
    /// 切换瞬间读侧 `page_base_image` 链快照（宁糊不白；`None` = 该页任何档都无图 →
    /// 纸白兜底，与 body 占位同源同色，**非**新增白卡）。
    pub(crate) img: Option<Arc<RenderImage>>,
}

/// 轻过渡覆盖层会话：一次真实非网格阅读模式翻转（`set_page_mode`）触发。
pub(crate) struct SwitchOverlay {
    pub(crate) pages: Vec<SwitchPage>,
    /// 会话起点时刻（fake 时钟可控，`cx.background_executor().now()`）。
    pub(crate) started: std::time::Instant,
}

impl PdfViewer {
    /// **捕捉**（`set_page_mode` 翻转前、非网格 real_flip）：按当前阅读模式可见带取页、
    /// 算静态 from-rect + 读侧底图建会话。空档/未加载/滚动容器未布局/reduce_motion →
    /// 不建会话（直切，行为与 Folio「切列数恒画内容」一致——不画图就不需要盖）。
    pub(super) fn begin_switch_overlay(&mut self, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            return;
        }
        if self.dims.is_empty() || self.slots.len() != self.dims.len() {
            return;
        }
        if self.state.loading {
            return;
        }
        let from_mode = self.page_mode; // 调用方保证非网格
        let Some((s, e)) = self.switch_visible_band(from_mode) else {
            return; // 滚动容器未布局 → 不建会话（直切）。
        };
        if e < s {
            return;
        }
        let mut pages = Vec::new();
        for page in s..=e {
            if page >= self.dims.len() {
                break;
            }
            let Some(rect) = self.switch_page_rect(from_mode, page) else {
                continue;
            };
            // 宁糊不白：读侧 `page_base_image` 链（cover→prev→prefetch→mid→thumb），
            // 任何档有图即画；全 None → 纸白兜底（与 body 占位同源）。
            let img = self.switch_body_base(page);
            pages.push(SwitchPage { page, rect, img });
        }
        if pages.is_empty() {
            return;
        }
        self.switch_overlay = Some(SwitchOverlay {
            pages,
            started: cx.background_executor().now(),
        });
    }

    /// **每帧泵**（`ensure_window` 顶部）：目标（新）阅读带全部页 body 同链 base 就绪 →
    /// 早退摘罩；否则 `SWITCH_HOLD_MS` cap 到点整层硬摘。摘罩前把 overlay 各页重绑为 body
    /// 当前同链 base（同 Arc，防纹理身份 pop）；overlay 未摘且未到点 → `on_next_frame`
    /// 登记续拍（K222，静止窗也要调度下一帧）。
    pub(super) fn pump_switch_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ov) = self.switch_overlay.take() else {
            return;
        };
        let now = cx.background_executor().now();
        let dt_ms = now.duration_since(ov.started).as_secs_f32() * 1000.0;
        if dt_ms >= SWITCH_HOLD_MS || self.switch_overlay_ready() {
            // 释放帧 overlay 不再渲染：本帧已 take、不放回 → 会话消失；body 以当前同链
            // base 直接呈现（覆盖层已消失，无 pop 面）。旧「把各页重绑为 body 当前同链
            // base」循环是死代码（ov 本帧即被丢弃，重绑永不渲染），删除（B2a NIT 清）。
            // 覆盖层所有图均来自读侧槽位链（body 同源 Arc，槽位仍持有），无需进
            // pending_drops（Arc 释放即由槽位/atlas 正常回收，不 drop_image 不伤 body）。
            return; // 已 take 不放回 → 会话消失。
        }
        // 续拍：draw 相位裸 notify 对静止窗不保证下一帧（K222/P4-2 实测）——
        // `Context::on_next_frame` 内部 `schedule_frame()` + `wake_platform()` 强制帧。
        self.switch_overlay = Some(ov);
        cx.on_next_frame(window, |_this, _window, cx| {
            cx.notify();
        });
    }

    /// 目标（新）阅读带全部页 body 同链 base 是否就绪 → 早退摘罩。带未知（布局未装配/
    /// 滚动未布局）→ 不算就绪（依赖 cap）。
    fn switch_overlay_ready(&self) -> bool {
        let Some((bs, be)) = self.switch_visible_band(self.page_mode) else {
            return false;
        };
        (bs..=be).all(|p| self.switch_body_base(p).is_some())
    }

    /// 阅读模式可见带（闭区间页下标）：Continuous = `keep_window`（页列虚拟化 ±MARGIN 窗）；
    /// Facing = `paged_visible_pages`（负偏移换算回布局坐标 ÷zoom）。滚动容器未布局
    /// （`scroll.bounds()` 为 0）→ `None`（不建会话 / 不算就绪）。
    fn switch_visible_band(&self, mode: PageMode) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        match mode {
            PageMode::Continuous => {
                if f32::from(self.scroll.bounds().size.height) <= 0.0 {
                    return None;
                }
                let scroll_y = f32::from(-self.scroll.offset().y);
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
                let scroll_y = f32::from(-self.scroll.offset().y);
                let vh = f32::from(self.scroll.bounds().size.height);
                let scroll_y_fit = -(scroll_y.max(0.0) / zoom);
                let vh_fit = vh / zoom;
                crate::pdf::layout::paged_visible_pages(layout, scroll_y_fit, vh_fit, self.dims.len())
            }
        }
    }

    /// 页在指定阅读模式的 root 覆盖层坐标显示矩形（K153 单一几何源，与 body 渲染同口径）：
    /// 连续 = `column_left + x_zoom_offset + offset.x`、`y = [snap(content_y + scroll_y)
    /// − scroll_y] + offset.y`（snap 与渲染同式，防摘罩 ±0.5px pop）、`w = page_width`、
    /// `h = display_height`；Facing = `paged_display_rect`（水平按视口重算居中、含
    /// x_zoom_offset）+ 同式 scroll 平移。
    fn switch_page_rect(&self, mode: PageMode, page: usize) -> Option<Rect> {
        match mode {
            PageMode::Continuous => {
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
            PageMode::Facing => {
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
        }
    }

    /// 页在**当前阅读模式**的 body 此刻显示底图（读侧 `page_base_image` 优先级链的逐字节
    /// 复刻——与 body 页卡渲染**同一 Arc**，含 `slot_cover` 密度判定（D1 渲染门同源）与 F4
    /// 走廊预取过滤）：①当前密度封面 → ②旧密度封面拉伸兜底（prev_cover 或 stale cover）→
    /// ③空闲预取走廊封面 → ④中清 → ⑤缩略。**宁糊不白**：任何档有图即返回；仅五档全空
    /// 才 `None`（纸白兜底，与 body 占位一致）。
    fn switch_body_base(&self, page: usize) -> Option<Arc<RenderImage>> {
        let slot = self.slots.get(page)?;
        let dim = *self.dims.get(page)?;
        let card_w = self.page_card_display_w(page);
        let sf = self.scale_factor;
        // 与 build_visible_page_cards 逐行同式（continuous.rs）：cover_now 判定与
        // continuous.rs `slot_cover` 同用 `cover_serves_scale`（D1 渲染门同源，防 K153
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
