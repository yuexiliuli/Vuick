//! PDF 阅读器子模块：纹理/瓦片/缩略图/预取/逐出/预算子系统（原 `view/tiles.rs` 拆出）。
//!
//! 覆盖瓦片级虚拟化的「产出侧」：自刷新泵（在途瓦片清空前的 ~16ms 重绘驱动）、
//! 常态瓦片调度、快速拖动占位、在途结果回收与逐类内存预算淘汰。调度入口由 `open`
//! 子模块的 `ensure_window` 每帧驱动；回收的 `RenderImage` 一律经 `pending_drops`
//! 显式 `drop_image` 下线（防显存/提交内存缓慢累积）。
//!
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变。子模块按职责拆到 `tiles/` 下：
//! - [`schedule`]：常态/快速/占位调度 + 可见几何 + 瓦片规划；
//! - [`collect`]：在途瓦片/封面/中清/缩略/重着色结果回收；
//! - [`evict`]：瓦片/封面/走廊/高倍 cover 逐出与缩放前置迁移；
//! - [`budget`]：动态瓦片预算 + R4 均匀降级状态机；
//! - [`thumbs`]：网格（Grid）缩略图通道（派发/回收/逐出/世代/清退）；
//! - [`prefetch`]：空闲预取走廊 + 跳变/缩放低清底图派发。
//! 本模块保留自刷新泵、内存水位、速度状态机、导航/网格世代与大跳检测、中清缓存命中。

#![allow(clippy::too_many_arguments)]

use super::*;

/// 包1 1c **几何求值计数探针**（debug-only，release 零开销）：累计
/// `page_visible_rect`（`GEOM_RECT_EVAL`）与 `page_tile_window`（`GEOM_TILEWIN_EVAL`）
/// 的调用次数，供「帧内同参几何去重」before/after 同窗判别——调用次数不下降 = 改动
/// 未生效（1c 判别式）。测试串行（--test-threads=1）下在探针测试内 reset/读回，跨测试
/// 不互扰。非测试/生产构建不编译（无零成本负担）。
#[cfg(debug_assertions)]
pub(crate) mod geom_evals {
    use std::sync::atomic::{AtomicU64, Ordering};
    pub(crate) static RECT: AtomicU64 = AtomicU64::new(0);
    pub(crate) static TILE_WIN: AtomicU64 = AtomicU64::new(0);
    pub(crate) fn reset() {
        RECT.store(0, Ordering::Relaxed);
        TILE_WIN.store(0, Ordering::Relaxed);
    }
    pub(crate) fn rect() -> u64 {
        RECT.load(Ordering::Relaxed)
    }
    pub(crate) fn tile_win() -> u64 {
        TILE_WIN.load(Ordering::Relaxed)
    }
}

mod budget;
mod collect;
mod evict;
mod prefetch;
mod schedule;
mod thumbs;

/// `RenderImage` 实际驻留位图像素字节（与瓦片 [`TileSlot::bytes`] 同风格：R8 luma 1BPP、
/// 其余 RGBA 4BPP）。按 `Arc<RenderImage>` 的**实际宽高 × bpp** 计——prev_cover 可持
/// 非 cap 密度的 stale cover、prefetch_cover 可持 0.5 密度 preview，只读记录在册的
/// `prefetch_cover_scale`/理论密度重推会失真，位图真实尺寸才是 GPU 驻留真值（K199 口径单源）。
#[inline]
pub(crate) fn render_image_held_bytes(img: &std::sync::Arc<gpui::RenderImage>) -> u64 {
    let bpp = if img.is_luma(0) { 1u64 } else { 4u64 };
    let sz = img.size(0);
    (sz.width.0 as u64) * (sz.height.0 as u64) * bpp
}

/// 渲染驻留内存水位的**结构化构成**（`log_memory_waterline` 打印与测试判别共用这一份口径，
/// 禁测试侧再自实现一份、防两路漂移）。
///
/// 计入：瓦片字节（`tile_bytes`）、封面（整页位图，按当前密度估算字节——与既有打印一致）、
/// **`prev_cover` 桥 + `prefetch_cover` 走廊（[`render_image_held_bytes`] 实际像素字节，
/// P2 口径补齐：>5.2 rest 下 S5 转桥的整页封面此前从日志不可见）**、中清/缩略计数近似。
#[derive(Clone, Copy, Default)]
pub(crate) struct MemoryWaterline {
    pub tile_bytes: u64,
    pub cover_count: usize,
    pub cover_bytes: u64,
    pub prev_count: usize,
    pub prev_bytes: u64,
    pub prefetch_count: usize,
    pub prefetch_bytes: u64,
    pub mid_count: usize,
    pub mid_bytes: u64,
    pub thumb_count: usize,
    pub thumb_bytes: u64,
    pub total: u64,
}

impl PdfViewer {
    // ---- 瓦片在途自刷新泵 ----

    /// 瓦片在途期间的自刷新泵：仅当「有在途瓦片/封面」或「已加载但滚动容器尚未拿到真实
    /// 布局高度（首帧 bounds=0，此时视口为空 → 调度不到任何瓦片）」时启动，每 ~16ms 触发
    /// 一次窗口重绘（`refresh_windows`），直到工作清空后自动停止。避免"派发了瓦片但没有任何
    /// 事件触发重绘 → 首屏永远停留在占位/加载中"以及"首帧 bounds=0 → 永远调不到瓦片"。
    pub(crate) fn ensure_tile_pump(&mut self, cx: &mut Context<Self>) {
        if self.tile_pump_running || !self.pump_still_needed() {
            return;
        }
        self.tile_pump_running = true;
        if timing_view() {
            eprintln!(
                "[{:.1}ms] [VIEW-PUMP] start pending_t={}",
                crate::pdf::timing_ms(),
                self.pending_tiles.len()
            );
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                let still = this
                    .update(cx, |v, cx| {
                        if timing_view() {
                            eprintln!(
                                "[{:.1}ms] [VIEW-PUMP] tick pending_t={}",
                                crate::pdf::timing_ms(),
                                v.pending_tiles.len()
                            );
                        }
                        // 关键：`refresh_windows()` 无条件要求全部窗口重绘（不依赖实体是否被
                        // 窗口 tracking，测试/真实 app 都可靠）。单用 `notify()` 在实体未被
                        // `tracked_entities` 收录时是空操作 → “worker 渲完了但从未重绘”。
                        // 16ms 泵节流，工作清空即停。
                        cx.refresh_windows();
                        v.pump_still_needed()
                    })
                    .unwrap_or(false);
                if !still {
                    break;
                }
            }
            let _ = this.update(cx, |v, _cx| v.tile_pump_running = false);
        })
        .detach();
    }

    /// 泵是否仍需运行：有在途瓦片/封面 → 重绘收图；已加载但滚动容器布局仍为零高
    /// （首帧 layout 落后于 render）→ 重绘以拿到真实视口、否则瓦片永远调度不出来。
    /// **额外关键分支：仍处快速模式（`prev_fast`）时持续出帧。** 速度 EMA 靠“帧”衰减，
    /// 而帧由输入驱动——滚轮骤停时最后几帧速度还在快速阈值上（`fast=true` 且无在途 →
    /// 泵自停 → 再没有帧 → `prev_fast` 卡死、`ensure_window` 不再跑 → 可见页停在低清占位，
    /// 直到用户下一次输入才换挡补瓦片（实测日志：1.7 秒无 `[VIEW-TICK]`，正是“随机页先
    /// 模糊、数秒后清晰”的根因）。本分支让泵一直驱动到退出快速态并完成清尾，无需输入。
    pub(crate) fn pump_still_needed(&self) -> bool {
        // S3 缩放防抖：`zoom_armed` 期间持续出帧——否则缩放事件后的渲染帧只有一次
        // （preview 收完泵就停、无输入就无新帧），`zoom_idle_frames` 永远到不了
        // [`config::pdf::ZOOM_DEBOUNCE_FRAMES`]，防抖永不收敛收口（雾感/空白无从消灭）。
        if self.zoom_armed {
            return true;
        }
        if self.prev_fast {
            return true;
        }
        if !self.pending_tiles.is_empty() || !self.pending_cover.is_empty() {
            return true;
        }
        // F4/B：中清/缩略在途也要续帧收集——否则 Fast 带派发的中清/缩略在换挡后
        // `pump_still_needed` 停泵、结果滞留无人收集（静置 idle 门/预取走廊要求四队列
        // 全空才能触发，滞留会让走廊永远等不到空闲帧）。中清/缩略渲染 ~1-5ms，多出几帧即清。
        if !self.pending_mid.is_empty() || !self.pending_thumb.is_empty() {
            return true;
        }
        // 网格缩略图在途：继续出帧收集（网格模式无输入时唯一驱动重绘的来源——派发后若无
        // 泵，grid 卡图永远停留在占位）。
        if !self.pending_grid.is_empty() {
            return true;
        }
        // **R4 降级候选待激活**：预算触顶（静态 + 连续 [`config::pdf::DEGRADE_STATIC_FRAMES`]
        // 帧）才会把候选页计入 `degrade_frames`——而该计数只在**新帧**的
        // `update_tile_budget_and_degrade` 里推进。若候选出现时瓦片/封面恰好清空（高倍收口
        // 自愈后收敛干净、泵已自停），无这帧泵则会永远停在「超预算却没降级」的冻结态
        // （A3 `budget_capped_uniform_degrade_then_recovers` 的 ② 依赖此推进）。候选非空即续帧，
        // 激活降级（`degrade_frames` 清空）或运动中清计数后自然停，不引入无界逐帧重绘。
        if !self.degrade_frames.is_empty() {
            return true;
        }
        // F4 走廊封面在途：继续出帧收集空闲预取结果（idle 分支派发后自启动泵的延续）。
        if !self.pending_prefetch_cover.is_empty() {
            return true;
        }
        // 重着色刷新在途：继续出帧直到 worker 回传的新着色副本 drain 完（否则晚到的
        // 回传没有下一帧可收集，重着色画面停在旧着色上）。
        if self.pending_recolor.is_some() {
            return true;
        }
        if !self.state.loading && !self.dims.is_empty() && self.state.load_error.is_none() {
            let viewport_h = f32::from(self.scroll.bounds().size.height);
            if viewport_h <= 0.0 {
                return true;
            }
        }
        false
    }

    /// `RenderImage` 实际驻留位图像素字节（见模块级 [`render_image_held_bytes`]，P2 探针口径
    /// 单源：日志与测试共用）。
    pub(crate) fn estimate_memory_waterline(&self, scale_factor: f32) -> MemoryWaterline {
        let pw = self.page_width();
        let mut w = MemoryWaterline {
            tile_bytes: self.tile_bytes,
            ..Default::default()
        };
        for (p, s) in self.slots.iter().enumerate() {
            if s.cover.is_some() {
                w.cover_count += 1;
                let cscale = cover_scale(self.dims[p], pw, scale_factor);
                let (w_px, h_px) = page_bitmap_size(self.dims[p], cscale);
                w.cover_bytes += (w_px as u64) * (h_px as u64) * 4;
            }
            if let Some(img) = &s.prev_cover {
                w.prev_count += 1;
                w.prev_bytes += render_image_held_bytes(img);
            }
            if let Some(img) = &s.prefetch_cover {
                w.prefetch_count += 1;
                w.prefetch_bytes += render_image_held_bytes(img);
            }
            if s.mid.is_some() {
                w.mid_count += 1;
            }
            if s.thumb.is_some() {
                w.thumb_count += 1;
            }
        }
        // 中清 ~2MB、缩略 ~0.37MB 为近似（不逐页精确，仅用于水位构成）
        w.mid_bytes = w.mid_count as u64 * 2 * 1024 * 1024;
        w.thumb_bytes = w.thumb_count as u64 * 385 * 1024;
        w.total = w.tile_bytes
            + w.cover_bytes
            + w.prev_bytes
            + w.prefetch_bytes
            + w.mid_bytes
            + w.thumb_bytes;
        w
    }

    /// 渲染驻留内存水位（计时日志，`VUICK_PDF_TIMING=1` 时每 ~30 帧打一行）：
    /// 瓦片字节 + 封面（整页位图，按当前密度估算字节）+ **prev_cover 桥 + prefetch_cover 走廊
    /// （按实际位图像素字节，P2 口径补齐）** + 中清/缩略计数，便于实时看“内存到底是谁占的”
    /// （瓦片 vs 封面 vs 桥 vs 走廊 vs pdfium 内部未计入部分）。
    pub(crate) fn log_memory_waterline(&self, scale_factor: f32) {
        let w = self.estimate_memory_waterline(scale_factor);
        eprintln!(
            "[{:.1}ms] [VIEW-MEM] tiles={:.1}MB covers={}({:.1}MB) prev={}({:.1}MB) pref={}({:.1}MB) mids={} thumbs={} est_total={:.1}MB",
            crate::pdf::timing_ms(),
            w.tile_bytes as f64 / 1048576.0,
            w.cover_count,
            w.cover_bytes as f64 / 1048576.0,
            w.prev_count,
            w.prev_bytes as f64 / 1048576.0,
            w.prefetch_count,
            w.prefetch_bytes as f64 / 1048576.0,
            w.mid_count,
            w.thumb_count,
            w.total as f64 / 1048576.0,
        );
    }

    // ---- 快速拖动判定 / 中清缓存命中 ----

    /// 迟滞比较（F3 三速状态机）：进入快速态用 [`MOVE_THRESHOLD_PX`]，退出用其×
    /// [`MOVE_THRESHOLD_LOWER_RATIO`]（更小）；再上跳高速带（VeryFast）用 ×
    /// [`MOVE_THRESHOLD_VERY_RATIO`]（≈480px/帧），退出再乘退出比率（≈336px/帧）。
    /// 中间区间保持上一状态，避免临界速度下 LOD 降级/恢复反复横跳造成调度抖动。
    /// `speed_state` 为新真值，`prev_fast` = `is_fast()` 派生布尔（两者恒同步）。
    pub(crate) fn update_fast_flag(&mut self) {
        let enter = MOVE_THRESHOLD_PX;
        let exit = MOVE_THRESHOLD_PX * MOVE_THRESHOLD_LOWER_RATIO;
        let very = MOVE_THRESHOLD_PX * MOVE_THRESHOLD_VERY_RATIO;
        let very_exit = very * MOVE_THRESHOLD_LOWER_RATIO;
        let v = self.scroll_velocity;
        self.speed_state = match self.speed_state {
            // 非快速带：近静止 → Idle；穿 enter → Fast；高速 flick（首帧即 >very）直接冲进
            // VeryFast（纯平移，不派新栅格——见 `ensure_window` 的高速带分支）。
            SpeedState::Idle | SpeedState::Slow => {
                if v > very {
                    SpeedState::VeryFast
                } else if v > enter {
                    SpeedState::Fast
                } else if v > 1.0 {
                    SpeedState::Slow
                } else {
                    SpeedState::Idle
                }
            }
            // 中速带内：向上穿 very → VeryFast；向下穿 exit → 慢速（保持进入阈值迟滞）。
            SpeedState::Fast => {
                if v > very {
                    SpeedState::VeryFast
                } else if v > exit {
                    SpeedState::Fast
                } else if v > 1.0 {
                    SpeedState::Slow
                } else {
                    SpeedState::Idle
                }
            }
            // 高速带内：退出用更小的 very_exit（防 480px/帧 附近横跳）；回落幅度大直接进 Fast。
            SpeedState::VeryFast => {
                if v > very_exit {
                    SpeedState::VeryFast
                } else if v > exit {
                    SpeedState::Fast
                } else if v > 1.0 {
                    SpeedState::Slow
                } else {
                    SpeedState::Idle
                }
            }
        };
        self.prev_fast = self.speed_state.is_fast();
    }

    // ---- L1 快速跨页跳：停稳快进 / 大跳检测 / 落点直达派发 / 世代失效 ----

    /// L1.3 **停稳快进**：`ensure_window` 每帧在 `update_fast_flag` 后调用。连续
    /// [`config::pdf::STOP_DETECT_FRAMES`] 帧 |Δy| < [`config::pdf::STOP_DETECT_PX`] → 速度**直落
    /// Slow**（绕过 0.7ⁿ EMA 衰减）——拖拽停稳瞬间不再等 ~150-250ms 的指数衰减，落点封面立刻
    /// 可被既有 Slow/Idle 调度（`schedule_tiles`）消费。需 **K 帧连续**约束：拖拽中单帧微停/
    /// 手指微抖不误触；任何 ≥2px 位移帧清零计数。只影响快速态（Fast/VeryFast）——本就 Slow/
    /// Idle 时直落无意义（且不破坏 E1/E2/E3 速度门：200/700px/帧 的 dy 恒 > 2px，计数恒 0）。
    pub(crate) fn update_stop_detection(&mut self, dy: f32) {
        if dy < config::pdf::STOP_DETECT_PX {
            self.stop_small_frames = self.stop_small_frames.saturating_add(1);
            if self.stop_small_frames >= config::pdf::STOP_DETECT_FRAMES
                && self.speed_state.is_fast()
            {
                // 直落 Slow：绕过 0.7ⁿ 衰减，`schedule_tiles`（含封面）即刻接管落点。prev_fast
                // 派生同步为 false（`Slow.is_fast()==false`），泵/门控/文本预取等消费点同相。
                // C 实测（E 帧账）：跳变 end-to-end 已由自然 EMA 衰减在 2 帧内降入 Slow、无
                // 弹回（首 Slow f2 由 velocity < very_exit 自然触发，早于 K=3 stop 检测）——
                // 同帧归零 velocity 实测首 Slow 帧/VF 帧数零变化 ⇒ 无帧数收益，按「无收益即
                // 舍弃」已还原，仅保留 K=3 防误触停稳检测。
                self.speed_state = SpeedState::Slow;
                self.prev_fast = false;
            }
        } else {
            self.stop_small_frames = 0;
        }
    }

    /// 批S1：**世代步进**（`nav_gen++` + worker 镜像 + 清旧世代在途）——让「已滚走页」的封面/
    /// 瓦片/占位在 worker 出队侧世代 drop，是「never-start」的 dequeue 兜底。被大跳
    /// （[`Self::update_nav_jump`]）与拖动边界（[`super::ensure_window`] 的进入/落出快速带）
    /// 调用。
    pub(crate) fn step_nav_gen(&mut self) {
        // L2.4：nav_gen++ 当帧清掉世代 < 新 n_gen 的在途条目（预算立即释放）+ 通知 worker
        // 镜像（控制消息，sweep 当下应用；FIFO 保证早于本帧新渲染请求出队生效）。
        self.nav_gen = self.nav_gen.saturating_add(1);
        if let Some(w) = self.worker.as_ref() {
            w.navigate(self.doc_id, self.nav_gen);
        }
        self.clear_stale_pending();
    }

    /// 批S2：**网格世代步进**（`grid_gen++` + worker 镜像 + 清旧世代网格在途）——网格风暴
    /// 专用、与读侧 [`Self::step_nav_gen`] 相互独立。**2026-12-01 起只在风暴入口与出口各一次**
    /// （`ensure_window_grid` 调用）：风暴入口（由前 idle 帧 `grid_storm_last_center` 置 None
    /// 判别）清 idle 期遗留「已有图页」全清升级在途；风暴出口（停滚边界）清风暴积压让位 idle
    /// 新派发。**风暴期中心变化不再逐帧步进**——滚期逐帧世代杀把在途全 drop 致 0 落地（网格
    /// 滚动加载空白根因）；worker 侧 never-start 改由 [`super::ensure_window`] 推送的风暴窗
    /// （[`WorkerMsg::SetGridStormWindow`]）区间化承担：出队时页出窗直接 drop（不渲「已滚走旧
    /// 带」积压——探针基线里 0→150 页全滚走却逐条被渲染成浪费、且 FIFO 延迟落底带整结算窗）。
    /// 只清 `pending_grid`（按新 grid 世代 retain），**不碰**读侧 pending/预算（网格风暴与阅读
    /// 互不污染，grid 生命周期由退出网格 `clear_grid_resources` 收口）。
    pub(crate) fn grid_step_gen(&mut self) {
        self.grid_gen = self.grid_gen.saturating_add(1);
        if let Some(w) = self.worker.as_ref() {
            w.set_grid_gen(self.doc_id, self.grid_gen);
        }
        // 清掉世代 < 新 grid_gen 的在途网格请求（rx drop → worker 已渲结果 send 静默失败）。
        self.pending_grid.retain(|_, e| e.0 >= self.grid_gen);
    }

    /// L1.1 **大跳检测**（每帧在 `update_fast_flag` 后、调度前调用；需已算 `start..=end`）：
    /// 比较当前可见中心页与上帧可见中心页，位移超过 [`config::pdf::JUMP_PAGES_THRESHOLD`]
    /// （MARGIN 与走廊覆盖够不到的 ~6-8 页）→ 判定「大跳」：置 `jump_armed=true`、
    /// `jump_target=当前可见中心`，并 L2.4 推进 `nav_gen`（**每帧每 doc 至多一次**）+ 清掉
    /// 世代 < 新 n_gen 的全部在途条目（预算立即释放，解开 COVER_INFLIGHT 被旧在途占死）。
    /// 快速连续跳/变向时每帧以当前中心重算（后到覆盖先到，无积压队列）。速度离开快速带
    /// （VeryFast/Fast）后 `jump_armed` 由调用方随 `dispatch_jump_covers` 落点全到位清空；
    /// 本方法只负责「检测 + 武装 + 世代推进」，不动调度分派。
    /// **批S1**：快速带（Fast/VeryFast）的**持续拖**世代步进不在此做（每帧漂移只 0.2-0.5 页、
    /// 到不了大跳阈值）——改由 [`super::ensure_window`] 在「进入/落出快速带」两个边界各步进一次
    /// （进入清预拖尘封的走廊/旧在途、落出清本次拖动积压的滚走页封面 => 停滚即回账），避免
    /// 逐 horizon 步进反复清当前窗在途造成派发 churn（实测 disp 24→224 = 每步回补全窗）。
    pub(crate) fn update_nav_jump(
        &mut self,
        start: usize,
        end: usize,
        vis_span: (Option<usize>, Option<usize>),
    ) {
        let n = self.dims.len();
        if n == 0 {
            self.last_center_page = None;
            return;
        }
        let start = start.min(n - 1);
        let end = end.max(start).min(n - 1);
        // 当前可见中心页：优先取「真可见页 span」的算术中心（`keep_window` 中心含 MARGIN 缓冲，
        // 与本帧落点窗口径一致），span 为空（极端横溢/空视口）退化为 keep_window 中心。
        // 包1 1c：span 由帧头一次算好传入（与 `update_tile_budget_and_degrade` 同参同值，
        // 不再每帧重复整窗 `page_visible_rect` 扫描）。
        let center =
            match vis_span {
                (Some(a), Some(b)) => (a + b) / 2,
                _ => (start + end) / 2,
            };
        let jumped = self
            .last_center_page
            .is_some_and(|prev| center.abs_diff(prev) > config::pdf::JUMP_PAGES_THRESHOLD);
        if jumped {
            self.jump_armed = true;
            self.jump_target = Some(center);
            self.step_nav_gen();
        }
        self.last_center_page = Some(center);
    }

    /// L2.4 **预算即释**：清掉世代 < 当前 `nav_gen` 的全部在途条目（含封面/瓦片/中清/缩略/
    /// 走廊封面/网格缩略图）——`nav_gen++` 当帧调用，旧在途条目即刻不再占 `COVER_INFLIGHT`/
    /// 各额度，目标封面能立刻被派发；到达结果若对应 pending 已不存在则丢弃（rx drop 后
    /// worker 的 `let _ = tx.send(...)` 静默失败）。只清世代标记：**不清** `cover_failures`/
    /// `cover_blacklist`
    /// （W2 语义：封面失败按 recolor 世代判定、黑名单随封面窗滚动复位，与导航世代正交）。
    pub(crate) fn clear_stale_pending(&mut self) {
        let n_gen = self.nav_gen;
        // P1-16：先收集「世代 < 当前 nav_gen」被清在途条目的页集（中清/缩略各一份；封面/瓦片/
        // 走廊无槽级 loading 标志、其"在途"语义 = pending map 成员本身，不需复位）。
        let stale_pages: Vec<usize> = self
            .pending_mid
            .iter()
            .filter(|(_, e)| e.0 < n_gen)
            .map(|(&p, _)| p)
            .chain(
                self.pending_thumb
                    .iter()
                    .filter(|(_, e)| e.0 < n_gen)
                    .map(|(&p, _)| p),
            )
            .collect();
        self.pending_cover.retain(|_, e| e.2 >= n_gen);
        self.pending_tiles.retain(|_, e| e.1 >= n_gen);
        self.pending_mid.retain(|_, e| e.0 >= n_gen);
        self.pending_thumb.retain(|_, e| e.0 >= n_gen);
        self.pending_prefetch_cover.retain(|_, e| e.1 >= n_gen);
        // 被清条目对应的槽 loading 标志一并复位（对齐 `invalidate_page_bitmaps_for_r8_flip`）
        // ——否则结果永不回（rx 随条目丢弃、worker send 静默失败）、标志永不复位，
        // 该页占位链永久失能（永远停「加载中」，大跳后无法再派发）。
        for page in stale_pages {
            if let Some(slot) = self.slots.get_mut(page) {
                slot.mid_loading = false;
                slot.thumb_loading = false;
            }
        }
    }

    /// P2：O(1) 主线程中清缓存命中（`slots[i].mid` 即内存缓存本体）。命中触摸 `mid_lru`
    /// （最近使用在队尾）并**复用纹理**——调用方据此跳过 Worker 请求；未命中返回 `None`
    /// → 走 Worker 渲染路径。仅主线程调用、只做哈希/克隆，不阻塞。
    pub(crate) fn mid_cached(&mut self, i: usize) -> Option<Arc<RenderImage>> {
        let img = self.slots.get(i).and_then(|s| s.mid.clone());
        if img.is_some() {
            self.mid_lru.retain(|&p| p != i);
            self.mid_lru.push_back(i);
        }
        img
    }

    /// （K153 密度/几何链单源，2026-12-02）：瓦片调度（`plan_tiles_in_window`）、预算钉住
    /// （`update_tile_budget_and_degrade`）、evict 组齐对账（`clear_zoom_bases_when_group_complete`）
    /// 共用的**页瓦片窗口**整链——`page_card_display_size → render_scale → page_bitmap_size →
    /// page_visible_rect → visible_tile_range_axis` 一次收口。各段均为纯函数、输入一致 →
    /// 输出逐值一致，天然 token=同参同值。
    ///
    /// **分页表达层（`paged_display_rect` / contain-fit 封顶的 `cell_h`）由
    /// `page_card_display_size` 唯一携带**——调用方禁止自推 `disp_h`（旧 evict 的
    /// `display_height(dim, card_w)` 自推与分页封顶后的 `cell_h` 分道，见红测
    /// `evict_zoom_base_group_complete_uses_schedule_disp_h`）。
    ///
    /// 返回 `Some((card_w, disp_h, scale, bmp, rect, (r0, c0, r1, c1)))`；页不可见 / 窗口退化
    /// → `None`。边距常量固定取 [`TILE_SIZE`]/[`TILE_MARGIN`]/
    /// [`config::pdf::TILE_MARGIN_COL`]（各消费方本就用同套常量）。`page_width` = 连续模式
    /// 页列宽（分页模式 `page_visible_rect` 走 `paged_display_rect`、不使用它，仅连续分支用）。
    #[allow(clippy::type_complexity)]
    pub(crate) fn page_tile_window(
        &self,
        page: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        wrap_w: f32,
        scale_factor: f32,
    ) -> Option<(
        f32,
        f32,
        f32,
        (u32, u32),
        (f32, f32, f32, f32),
        (u32, u32, u32, u32),
    )> {
        #[cfg(debug_assertions)]
        geom_evals::TILE_WIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // ① 页卡显示尺寸（单一真源：分页 = paged_display_rect 的卡宽/卡高——Paged 表达层含
        //    contain-fit 封顶的 `cell_h`；连续 = (page_width, display_height)）。
        let dim = self.dims.get(page)?;
        let (card_w, disp_h) = self.page_card_display_size(page);
        // ② 瓦片/封面密度（px/pt，卡宽驱动）。
        let scale = render_scale(card_w, scale_factor, dim.0);
        // ③ 页位图（物理像素）尺寸。
        let bmp = page_bitmap_size(*dim, scale);
        // ④ 页卡局部可见矩形（与 render/命中同源）。
        let rect = self.page_visible_rect(page, scroll_y, viewport_h, page_width, wrap_w)?;
        // ⑤ 可见瓦片网格区间（含 TILE_MARGIN 缓冲）。
        let range = visible_tile_range_axis(
            bmp,
            card_w,
            disp_h,
            rect,
            TILE_SIZE,
            TILE_MARGIN,
            config::pdf::TILE_MARGIN_COL,
        )?;
        Some((card_w, disp_h, scale, bmp, rect, range))
    }
}
