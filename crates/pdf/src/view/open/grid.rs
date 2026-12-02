//! PDF 阅读器子模块：网格总览（卡宽/缩放/带宽预熟/模式切换/多选/拖拽重组）。
//! 纯搬移自 `view/open.rs`（K205），逻辑逐字不变；可见性 `pub(crate)`→`pub(crate)`。

use super::super::*;
use crate::pdf::parser::grid_bucket_width;

impl PdfViewer {
    /// 网格模式滚动容器可视区 `(宽, 高)`：容器已布局回真实 bounds；首帧 bounds=0 回退
    /// 窗口尺寸（与 `wrap_width` 首帧口径一致），两轴夹 ≥1 防退化布局。
    /// **包4 4d 单源**：收敛进公共 [`crate::pdf::view::scroll_viewport`]（与 `paged_viewport`
    /// 逐行同构收敛；`grid_zoom_viewport_w` 的 `last_grid_viewport_w` 兜底语义不同，不动）。
    pub(crate) fn grid_viewport(&self, window: &Window) -> (f32, f32) {
        scroll_viewport(&self.grid_scroll, window)
    }
    /// 本线 A：进入网格「以当前阅读页为焦点」的**目标滚动偏移**（内容 y，正向向下）——读
    /// `grid_pending_entry_page` 所在行 `r = p / cols`，把「该行中心」对齐视口中心：
    /// `off = (row_top[r] + 行高 / 2 − vh / 2).clamp(0, total − vh)`（行高 = 该行内最大卡高，
    /// 与 [`grid_layout`] 同式；上界 `max(0)` 守卫防 total < vh 时 clamp 上界为负 → f32 panic，
    /// 且整本都在视口内时 off 恒 0 = 不滚动）。与渲染/调度同一口径（[`grid_layout`] + 真实
    /// 视口 [grid_viewport]）。由 `ensure_window_grid` 在网格滚动容器布局就绪后消费；空档/页
    /// 越界 → `None`（消费方回落 0 = 顶部）。
    pub(crate) fn grid_entry_scroll_off(&self, window: &Window) -> Option<f32> {
        let vh = self.grid_viewport(window).1;
        // 布局走单源访问器（方案包 A/D）：本帧共享缓存，vw 口径 = `grid_viewport(w).0`
        // 与渲染侧逐式一致（K153 同输入 → 同值）。
        let layout = self.grid_layout_cached(Some(window));
        self.grid_entry_scroll_off_with(&layout, vh)
    }
    /// `grid_entry_scroll_off` 的**共享布局变体**（2026-12-02 性能修复）：pump 进网格每帧已算好
    /// 一次 `grid_layout`，把 `layout` + 视口高传进来即免逐页重建（K153——同一公式同输入 → 同值，
    /// 滑动过渡全帧共享该布局，字节一致）。`ensure_window_grid` 仍走原入口（自算布局，语义不变）。
    pub(crate) fn grid_entry_scroll_off_with(
        &self,
        layout: &GridLayout,
        viewport_h: f32,
    ) -> Option<f32> {
        let page = self.grid_pending_entry_page?;
        if self.dims.is_empty() {
            return None;
        }
        if layout.rows == 0 {
            return None;
        }
        let r = (page / layout.cols).min(layout.rows.saturating_sub(1));
        let row_top = layout.row_top[r];
        let s = layout.row_page_start[r];
        let e = layout.row_page_start[r + 1];
        let row_h = layout.cell_h[s..e].iter().copied().fold(0.0f32, f32::max);
        let off = (row_top + row_h / 2.0 - viewport_h / 2.0)
            .clamp(0.0, (layout.total_height - viewport_h).max(0.0));
        Some(off)
    }
    /// 网格**请求卡宽**（逻辑 px）：由**独立网格缩放 `grid_zoom`** 派生（`GRID_CARD_WIDTH ×
    /// grid_zoom`），**独立于单列阅读缩放 `self.zoom`**——网格 Ctrl+滚轮只改 `grid_zoom`
    /// （卡宽/列数变化 + 缩略图按新分桶重取，view/input.rs `on_scroll_wheel` 网格臂），
    /// 不碰阅读 `zoom`；阅读 Ctrl+滚轮 / `set_zoom` 也不再联动网格卡宽。render 布局 /
    /// tiles 调度 / evict 三处都走本口径，保证「物化 = 派发 = 保留」同一几何。grid_zoom
    /// 按 `grid_zoom_limits_for_cols` **列数钳制**（2/9 列，见 [`Self::set_grid_zoom`]）。
    pub(crate) fn grid_card_width(&self) -> f32 {
        GRID_CARD_WIDTH * self.grid_zoom
    }
    /// 网格布局**单源访问器**（2026-12-02 方案包 A/D，K153）：渲染侧 `grid_layout_cache`
    /// 指纹缓存（输入 = `grid_layout_dims` / `grid_card_width` / 视口宽）的唯一计算点——
    /// 本帧所有消费点（render / prewarm / 风暴中心 / schedule / evict / compact / switch
    /// pump）从本方法取**同一输入 → 同一值**（K153），同帧只重建/克隆一次，杜绝多消费点
    /// 各自重复 `grid_layout` 的 O(rows) 分配。命中 → `Arc<GridLayout>` clone 返回（O(1)
    /// 引用计数，包1 1b——不再每调用整份 O(rows) 克隆；原版本帧一次 O(rows) clone 进一步
    /// 归零）；miss → 重建并写回缓存。`window`：
    /// - `Some` → 用 `grid_viewport(w).0`（与 render 侧每帧口径逐式一致）；
    /// - `None` → 用 `grid_scroll` 自身 bounds 宽（进入网格/缩放/退出网格无窗口路径），
    ///   `.max(1.0)` 防退化（口径原子保留）。
    /// 指纹 = O(1) 归并（包1 1a）：dims FNV 哈希由 [`PdfViewer::grid_dims_hash`] 预维护读入，
    /// 命中判断不再对全部页逐项重哈希（值 == 旧 `GridFingerprint::of` 逐项 FNV，同
    /// `dims_fnv_hash` 循环 → 指纹语义不变，K153 几何逐字节不变）。
    pub(crate) fn grid_layout_cached(&self, window: Option<&Window>) -> std::sync::Arc<GridLayout> {
        let vw = match window {
            Some(w) => self.grid_viewport(w).0,
            None => f32::from(self.grid_scroll.bounds().size.width).max(1.0),
        };
        let grid_dims = self.grid_layout_dims();
        let card_w = self.grid_card_width();
        let fp = GridFingerprint::of(grid_dims.len(), self.grid_dims_hash, card_w, vw);
        let mut cache = self.grid_layout_cache.borrow_mut();
        if let Some((cached_fp, cached)) = cache.as_ref()
            && *cached_fp == fp
        {
            return cached.clone();
        }
        let fresh = std::sync::Arc::new(grid_layout(grid_dims, card_w, GRID_GAP, GRID_PADDING, vw));
        *cache = Some((fp, fresh.clone()));
        fresh
    }
    /// 程序化设置**网格独立缩放** `grid_zoom`（按当前视口宽**列数钳制**到
    /// `[GRID_MIN_COLS, GRID_MAX_COLS]` 列，见 [`grid_zoom_limits_for_cols`]），同比重锚
    /// `grid_scroll`（保位）+ **仅跨分桶**清缩略图（同 input.rs 网格 Ctrl+滚轮臂口径）+
    /// `notify`。`#[doc(hidden)]`：供 headless 网格缩放独立性测试用；真实交互走网格
    /// Ctrl+滚轮（input.rs `on_scroll_wheel` 网格臂），只改 `grid_zoom`、不碰阅读 `self.zoom`。
    #[doc(hidden)]
    pub fn set_grid_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let old_card = self.grid_card_width();
        let (z_min, z_max) = grid_zoom_limits_for_cols(
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            self.grid_zoom_viewport_w(),
            GRID_MAX_COLS,
            GRID_MIN_COLS,
        );
        let zoom = zoom.clamp(z_min, z_max);
        if (self.grid_zoom - zoom).abs() < 1e-4 {
            return;
        }
        self.grid_zoom = zoom;
        let new_card = self.grid_card_width();
        if (new_card - old_card).abs() > 1e-3 {
            let ratio = new_card / old_card;
            let sy = f32::from(-self.grid_scroll.offset().y) * ratio;
            self.grid_scroll.set_offset(gpui::point(px(0.), px(-sy)));
            if grid_bucket_width(new_card) != grid_bucket_width(old_card) {
                // 跨分桶：保图清在途——旧桶缩略图保留作桥（渲染拉伸顶住，防整屏占位白闪），
                // 只丢弃旧桶在途请求；新桶图异步到达后替换桥。
                self.reset_grid_dispatch_for_zoom_bucket();
            }
            // 本批「带宽预熟」配合：卡宽变化推 worker 更新预熟目标（跨桶 → worker 端按桶级
            // 比较发现 target bucket 变了、从新中心重扫新桶；同桶小步缩放桶不变不动扫描）。
            self.push_grid_prewarm(None);
        }
        cx.notify();
    }
    /// **带宽预熟几何**（本线）：按「渲染同口径」（[`grid_layout`] + 真实视口/滚动偏移）
    /// 计算当前视口的
    /// - `center_page` = 可视行带中心行首页（外向扫描对称中心）；
    /// - `near` = 中心行 ±[`config::pdf::GRID_NBAND_ROWS`] 行的页区间（**完整覆盖可视带 +
    ///   保留窗** GRID_ROW_BUFFER + GRID_KEEP_ROWS = ±4 行——「可视带永不失图」不变式，
    ///   worker 近带保位图、view keep_range 保纹理，回看零重栅）；
    /// - `window` = 中心行 ±(近+中)行的页区间（中带 = window \ near 仅低清）。
    ///
    /// 无可见行（视口在内容外 / 空文档 / 未布局）→ `None`（本帧不推，下帧可重算）。
    /// `window` 为 `None` 时用 `grid_scroll` 自身 bounds 口径（进入网格/缩放无 Window 路径）。
    pub(crate) fn grid_prewarm_geom(&self, window: Option<&Window>) -> Option<GridPrewarmGeom> {
        if self.dims.is_empty() {
            return None;
        }
        let vh = match window {
            Some(w) => self.grid_viewport(w).1,
            None => f32::from(self.grid_scroll.bounds().size.height).max(1.0),
        };
        // 布局走单源访问器（方案包 A/D）：与渲染/调度同帧共享缓存；vw 口径（Some →
        // grid_viewport(w).0 / None → grid_scroll bounds 宽）与访问器逐式一致（K153）。
        let layout = self.grid_layout_cached(window);
        if layout.rows == 0 {
            return None;
        }
        let off = f32::from(-self.grid_scroll.offset().y);
        let (r0, r1) = layout.first_visible_grid_row(off, vh)?;
        let rows = layout.rows;
        let center_row = ((r0 + r1) / 2).min(rows.saturating_sub(1));
        let n = GRID_NBAND_ROWS as isize;
        let m = (GRID_NBAND_ROWS + GRID_MBAND_ROWS) as isize;
        let center_row = center_row as isize;
        let near_lo_row = (center_row - n).max(0) as usize;
        let near_hi_row = ((center_row + n) as usize).min(rows - 1);
        let lo_row = (center_row - m).max(0) as usize;
        let hi_row = ((center_row + m) as usize).min(rows - 1);
        // 行 → 页闭区间（row_page_start[len]=总页数；闭区间端点 -1 并 min 夹回文档末页）。
        let last_page = self.dims.len().saturating_sub(1);
        let near = (
            layout.row_page_start[near_lo_row],
            layout.row_page_start[near_hi_row + 1]
                .saturating_sub(1)
                .min(last_page),
        );
        let window_interval = (
            layout.row_page_start[lo_row],
            layout.row_page_start[hi_row + 1]
                .saturating_sub(1)
                .min(last_page),
        );
        let center_page = layout.row_page_start[center_row as usize];
        Some(GridPrewarmGeom {
            center_page,
            window: window_interval,
            near,
            storm: self.grid_storm,
        })
    }
    /// **带宽预熟推送（节流）**（本线）：进入网格 / 卡宽变化 / 每帧滚动重定中心共用——
    /// 计算当前几何并 `set_grid_prewarm` 下发给 worker；**节流** = `(中心页, 窗口, 近带, 全清
    /// 桶, 风暴)` 全部未变（同一窗口内微移/静止）→ 幂等跳过（不每帧刷 worker、不打断推进中
    /// 的预熟）。几何或跨桶或**风暴翻转**才推——风暴位进节流 key 保证「起手/停滚」边界必重推
    /// （worker 据此暂停/恢复带宽预熟，见 [`GridPrewarmGeom::storm`]）。`window`：`Some` = 有
    /// 真实 Window（每帧 `ensure_window_grid`），`None` = 进入网格/缩放无 Window 路径（用
    /// `grid_scroll` 自身 bounds 口径；首帧未布局几何不可得 → 本帧不推，下帧 `ensure_window_grid`
    /// 补推）。
    pub(crate) fn push_grid_prewarm(&mut self, window: Option<&Window>) {
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let scale = self.scale_factor.max(1.0);
        let full_card = self.grid_card_width();
        let quick_card = grid_quick_target_px(full_card * scale) / scale;
        let pack_key = |g: &GridPrewarmGeom| {
            (
                g.center_page,
                g.window,
                g.near,
                grid_bucket_width(full_card),
                g.storm,
            )
        };
        let Some(geom) = self.grid_prewarm_geom(window) else {
            return;
        };
        let key = pack_key(&geom);
        if self.grid_prewarm_pushed == Some(key) {
            return; // 同窗口同桶同风暴幂等：不重推（不打断推进中的带宽预熟）。
        }
        worker.set_grid_prewarm(self.doc_id, full_card, quick_card, self.scale_factor, geom);
        self.grid_prewarm_pushed = Some(key);
    }
    /// 网格列数钳用的**当前视口宽**：优先网格滚动容器 bounds（与 [`Self::grid_viewport`]
    /// 同一口径，网格已布局后恒 > 0）；未布局（首帧前 bounds==0）回退最近一次网格 render
    /// 已知宽 [`Self::last_grid_viewport_w`]；仍为 0（从未渲染过网格）→ 退化 1.0。
    /// 本方法与 `input.rs` 网格轮臂的 `self.grid_viewport(window).0` 同源，保证两处钳界一致。
    pub(crate) fn grid_zoom_viewport_w(&self) -> f32 {
        let bw = f32::from(self.grid_scroll.bounds().size.width);
        if bw > 1.0 {
            bw
        } else {
            self.last_grid_viewport_w.max(1.0)
        }
    }
    /// 该页读侧底图桥（Folio「backed by viewer real thumbnails」，B2a 强化）：`slots[i]`
    /// 缓存里**最先可用的底图**（cover → mid → prefetch_cover → thumb 依次取，与
    /// `render/grid.rs` `build_grid_cards` None 分支同一优先级链、K153 防两路分叉）。
    /// 供 `grid_thumb_displayable`（凡有图即上屏判据）与网格卡桥显示共用。
    pub(crate) fn grid_slot_base(&self, page: usize) -> Option<Arc<RenderImage>> {
        self.slots.get(page).and_then(|s| {
            s.cover
                .as_ref()
                .or(s.mid.as_ref())
                .or(s.prefetch_cover.as_ref())
                .or(s.thumb.as_ref())
                .cloned()
        })
    }
    /// A5（2026-12-01）网格 **QUICK 守卫**：读侧封面密度是否**已服务网格卡密度**
    /// （`≥` = 下采样锐，即服务；与 A1 的「服务当前密度」等式语义**不同**）。读侧阅读封面
    /// 通常远锐于网格卡（卡宽 140px → 栅格密度常被钳到 0.5 下限）——进入网格/风暴滚动时
    /// 若再派 QUICK（1/4 面积低清）把它替换，就会出现「进网格先糊后清」降档（QUICK 到达把
    /// 更锐读侧桥图替换成糊，段B FULL 才升回）。守卫 = `cover` 在位且 `cover_scale ≥` 网格卡
    /// 密度 → 不派 QUICK（保持读侧更锐桥显示，由 idle 段B 直接 FULL 建网格缓存）；
    /// 无 cover / 页越界 → `false`（冷页照常派 QUICK 铺满）。
    pub(crate) fn grid_cover_serves_grid_density(&self, page: usize) -> bool {
        let Some(slot) = self.slots.get(page) else {
            return false;
        };
        let Some(&dim) = self.dims.get(page) else {
            return false;
        };
        let grid_density = render_scale(self.grid_card_width(), self.scale_factor.max(1.0), dim.0);
        slot.cover.is_some() && slot.cover_scale + 1e-4 >= grid_density
    }
    /// 网格卡「此页可否上屏」**统一判据**（B2a，Folio organizer 语义「凡有图即上屏」；body
    /// build 网格卡 `build_grid_cards` 唯一消费——K153 防两路分叉）：`grid_thumbs` 缓存有该页
    /// 缩略图（QUICK 低清或 FULL 满密皆可）**或**读侧 `slots[i]` 底图桥任档有图，即**恒上屏**——
    /// **宁糊不白**，低清可见、后续 FULL 就位自然替换；两者全空才白纸占位。旧「足密才上屏 +
    /// storm/latch」分层（`grid_thumb_sharp_for_page` / `grid_thumb_display_need`）随 latch
    /// 一并退役（dormancy：B2a 删 latch，见 `view.rs` `grid_thumb_latched` 退役注）。
    /// `pub(crate)`：`render/grid.rs` 卡构建与 `view::tests` 共用。
    pub(crate) fn grid_thumb_displayable(&self, page: usize) -> bool {
        self.grid_thumbs.contains_key(&page) || self.grid_slot_base(page).is_some()
    }
    /// 是否处于网格模式（页卡缩略图视图；shell 状态栏/粘贴面板与测试消费）。
    pub fn grid_mode(&self) -> bool {
        self.grid_mode
    }
    /// 进入/退出网格模式（供电层 wave4 与测试直接调用）。
    /// - **进入**：网格独立滚动归零（从顶部开始，简单确定；后续 wave 若需可改为「滚动到
    ///   当前页所在行」——非本次范围）。卡宽由 `Self::grid_card_width()`（= GRID_CARD_WIDTH ×
    ///   grid_zoom，独立缩放字段，与阅读 `self.zoom` 无关）派生，进入时不另存固定宽度。
    /// - **退出**：**保留网格缩略图缓存**（Path-K B6 P1）——`compact_grid_cache` 只按退出
    ///   可视带 ±行 + 字节预算收窄 `grid_thumbs`/`grid_bytes`（不清空），重入直接命中缓存
    ///   零重派（Folio 网格 LRU 保留）；在途请求清（结果不落显示）；风/storm 窗移除。
    ///   真全清（含纹理 `drop_image` 下线）保留给重载/关档/全退（`apply_loaded`/`release`）。
    ///   退出同时**滑动过渡到阅读**（Path-K delta，2026-12-02）：`capture_switch_overlay`
    ///   捕捉网格旧态 → 翻转 → 网格卡矩形滑到阅读旧位（toggle）或目标页（双击已先定位）。
    ///
    /// 单列 `scroll` 偏移保持原样——切模式互不干扰，读者退出网格后回到离开时的阅读位置
    /// （toggle 退出 to-rect 即此；双击退出由 `grid_click_commit` 先 `scroll_to_page` 定位）。
    pub fn set_grid_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.grid_mode == enabled {
            return;
        }
        // 进出网格 = 非「鼠标缩放」水平位移 → 复位非溢出水平偏移（回中，见复位规则）。
        self.reset_x_zoom();
        // Path-K（2026-12-01/02 Folio 进网格路径，2026-12-03 全页归位）：进出网格都建三态
        // 统一滑动过渡（`capture_switch_overlay` 内部按 `self.grid_mode` 分派旧态视图）——
        // **进**（`all_pages=true`）= Folio 真机制：捕捉**全部文档页**（from=阅读版式矩形、
        // from_opacity=浏览页 1/其余 0 → to=网格格，全部同时归位）；**退**（toggle 状态栏/
        // 快捷键、双击卡都经本函数） = 网格旧态带捕捉（from=网格 cell → to=阅读 rect；toggle
        // 回阅读旧位、双击已由 grid_click_commit 先 `scroll_to_page` 定位目标页）。双向 guard：
        // `self.grid_mode == enabled` 早退 → `set_grid_mode(false)` 只在网格态调用时才建
        // （幂等，不会重复建过渡）。
        self.capture_switch_overlay(cx, enabled);
        // 2026-12-02（K177 跳页根因）：进入网格**前**（网格未翻转、几何 = 当前阅读模式）先捕获
        // 阅读锚 `(页, 页内比例)`——进入后 `paged_mode_active()` 变 false、`reading_progress()`
        // 走连续分支，若拿 Facing 几何（行高远小于连续页高）的阅读 scroll 反算页码会远小于真实
        //（单列40→双页39→网格≈10）。本锚 = 网格会话内恒定的阅读位置（网格滚动不碰阅读 scroll）；
        // 退出网格读回它、网格态 `set_page_mode` 捕获它也落回同页。Continuous→网格：连续几何
        // 本就走连续分支，捕获值不变（既有正确行为保全）。
        let entry_reading = self.reading_progress();
        self.grid_mode = enabled;
        if enabled {
            // 本线 A：进入网格 =「以当前阅读页为焦点」——不再无条件滚顶，改记 pending 目标页
            // （当前阅读页；Continuous/Facing 的 `reading_progress` 均已正确给出，见
            // `view/open/mod.rs` 的 reading_progress），由 `ensure_window_grid` 在网格滚动容器
            // 布局就绪（bounds.h > 0）后首帧消费为「居中该页所在行」的偏移。首帧 `grid_scroll.
            // bounds()` 为 0、window 未就绪，此刻
            // 直接滚只会落在顶部带。`reading_progress()` 无值（空档/未布局）→ pending = None →
            // 回落既有归零行为（顶部开始）。
            self.grid_pending_entry_page = entry_reading.map(|(p, _, _)| p);
            // 2026-12-02（K177，同上）：网格态阅读锚持久化——`reading_progress`/`current_page`
            // 在网格态直读它（状态栏页码保持「离开阅读面时的页」）；退出网格/结构性重载/关档清，
            // 旋转重载（阅读 scroll 未动）保留。翻转前捕获两分支复用同一 `entry_reading`，
            // 语义与上方 `grid_pending_entry_page` 同源。
            self.grid_entry_reading = entry_reading.map(|(p, f, _)| (p, f));
            // S2：进入网格 = 全新网格会话 → 清「旋转待启动」与动画（阅读态/其它会话残留
            // 的旋转动画不跨界续跑；本帧起按当前网格会话从头调度）。
            self.clear_grid_rotate_anim();
            // B2a：进入网格 = 全新会话 → `grid_thumb_latched` 已整格退役（凡有图即上屏，
            // 低清无需永续位），仅需重置带宽预熟节流 key，确保下帧/下推用新几何开启预熟。
            self.grid_prewarm_pushed = None;
            // 本批「带宽预熟」杠杆：进入网格即通知 worker 以**全清 + 低清两档**目标宽 +
            // 带宽几何开启当前文档的中心带宽预熟（worker 只在四桶全空时空闲补渲近/中带缓存，
            // 优先级最低、任何真实消息到达即抢占，绝不耽误阅读模式——见
            // `WorkerMsg::SetGridPrewarm`；近带两档都预熟才能让风暴低清 / idle 全清两个方向
            // 都命中缓存真零闪，中带仅低清、更远不预熟）。
            // 本线 A：有待定位目标页 → 不按旧 offset 先推顶部带宽预熟（顶部带会被浪费派发，
            // 超 keep-range 请求会被 evict 丢弃）；`ensure_window_grid` 消费 pending 后首帧以
            // 新几何推。无 pending（页 0 / 空档）→ 照旧顶部预熟。
            if self.grid_pending_entry_page.is_none() {
                self.push_grid_prewarm(None);
            }
        } else {
            // Path-K B6（P1）：退出网格**保留缓存**（`compact_grid_cache` 只按退出可视带
            // ±行 + 字节预算收窄，不清 `grid_thumbs`/`grid_bytes`）——重入直接命中缓存零
            // 重派（Folio 网格 LRU 保留）。旧 `clear_grid_resources`（真全清 + 纹理下线）保留
            // 给 重载/关档/全退（`apply_loaded`/`release`）。
            self.compact_grid_cache();
            // 本线 A：退出网格清 pending（未消费的待定位目标不再延时生效）。
            self.grid_pending_entry_page = None;
            // 2026-12-02（K177）：退出网格清入场阅读锚——阅读 scroll 仍停在进入时位置，
            // 阅读位置恢复由 `reading_progress` 按当前模式实时反算（不再直读锚，否则已退网格
            // 仍报旧锚，与阅读 scroll 实际位置脱节）。
            self.grid_entry_reading = None;
        }
        // wave5：选中集 = **一次网格会话语义**——进入清空（上一会话残留不串场）、退出清空
        // （本会话选中作废）都在模式翻转时复位，Shift 锚点一并清（点卡跳页经
        // `set_grid_mode(false)` 走同一条，故点卡退出也自动清选）。
        self.grid_selected.clear();
        self.grid_anchor = None;
        // wave6：拖拽态/待决单击随模式翻转作废（进入 = 无残留拖拽；退出 = 拖拽不可能
        // 跨模式存活）。
        self.grid_drag = None;
        self.grid_press = None;
        // wave8 评审 R1：模式翻转（进入/退出）都清「保持网格」待办位——该位只该存活于
        // 「页操作在途 → reload 消费」的瞬时窗口；任意网格翻转（如退出后手动操作）都取
        // 消它，防「页操作预检失败后 hold 残留 → 下一文档意外以网格模式打开」。
        self.grid_hold_on_reload = false;
        cx.notify();
    }
    /// 切换网格模式（供 shell 快捷键/工具栏与测试调用）。
    pub fn toggle_grid(&mut self, cx: &mut Context<Self>) {
        self.set_grid_mode(!self.grid_mode, cx);
    }
    // ---- 网格多选（wave5）：选中集模型 / Shift 范围选 / 全选清空 ----

    /// 切换第 `i` 页在网格多选中的选中态（Ctrl+单击卡 / 卡 checkbox 勾选共用）：选中集
    /// 含该页 ⇄ 不含，并把 Shift 范围锚点更新为该页（锚点 = 最近一次「单选 / 切换 / 勾选」）。
    /// 页下标越界忽略；`notify` 驱动重绘。仅在网格模式语义下调用（网格外空转无副作用）。
    pub(crate) fn grid_toggle_select(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.dims.len() {
            return;
        }
        if !self.grid_selected.remove(&i) {
            self.grid_selected.insert(i);
        }
        self.grid_anchor = Some(i);
        cx.notify();
    }
    /// Shift+单击范围选：从锚点页到第 `i` 页的**闭区间**（含端点；锚点 > 当前页也正向覆盖）
    /// 全部选中，**其它已选页保持不变**（不重算成仅该区间）——语义即「把锚点→当前页之间的
    /// 页加入选中集」；锚点随后更新为该页。无锚点时退化为单选第 `i` 页（等价 toggle 置位）。
    /// 页下标越界忽略；`notify` 驱动重绘。
    pub(crate) fn grid_select_range(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.dims.len() {
            return;
        }
        match self.grid_anchor {
            Some(a) => {
                let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
                for p in lo..=hi {
                    if p < self.dims.len() {
                        self.grid_selected.insert(p);
                    }
                }
            }
            None => {
                self.grid_selected.insert(i);
            }
        }
        self.grid_anchor = Some(i);
        cx.notify();
    }
    /// 全选：把全部页加入选中集（工具栏「全选」）。锚点保持（批量操作不属「单选」）。
    pub(crate) fn grid_select_all(&mut self, cx: &mut Context<Self>) {
        self.grid_selected.extend(0..self.dims.len());
        cx.notify();
    }
    /// 清空选中集（工具栏「清空选择」）。锚点保持。
    pub(crate) fn grid_clear_selection(&mut self, cx: &mut Context<Self>) {
        self.grid_selected.clear();
        cx.notify();
    }
    /// 第 `i` 页是否在网格选中集（O(1) 存在查询）。
    pub(crate) fn grid_selected(&self, i: usize) -> bool {
        self.grid_selected.contains(&i)
    }
    /// 当前选中页数（工具栏操作按钮计数 badge 与可用/禁用判定用）。
    pub(crate) fn grid_selected_count(&self) -> usize {
        self.grid_selected.len()
    }
    /// Shift 范围选锚点页（`None` = 尚无锚点）。唯一消费方是测试断言 → `#[cfg(test)]`
    /// 收窄，消除生产构建 dead-code 告警（wave8 评审 R3；禁删，网格 Shift 选测试依赖）。
    #[cfg(test)]
    pub(crate) fn grid_selection_anchor(&self) -> Option<usize> {
        self.grid_anchor
    }
    // ---- 网格拖拽重组（wave6）：on_drag 建立 / on_drag_move 更新 / on_mouse_up 收尾 ----

    /// 拖拽开始（卡 `on_drag` 构造器内调用）：若被按页未选中 → **清空既有选择改为单卡选中**
    /// （契约：拖未选卡先选中再整组拖）；被拖组 = 当前选中集快照（升序）。拖拽态单例
    /// （覆盖可能残留的旧拖拽态）；`grid_press` 作废（转入拖拽不再当单击）。越界忽略。
    pub(crate) fn grid_drag_begin(&mut self, page: usize) {
        if page >= self.dims.len() {
            return;
        }
        if !self.grid_selected.contains(&page) {
            self.grid_selected.clear();
            self.grid_selected.insert(page);
            self.grid_anchor = Some(page);
        }
        let mut dragging: Vec<usize> = self.grid_selected.iter().copied().collect();
        dragging.sort_unstable();
        self.grid_press = None;
        // ghost 起始位 = 被按卡中心（内容坐标；首帧即有合理位置，on_drag_move 后随指针）。
        let pointer = self
            .grid_layout_cell
            .borrow()
            .as_ref()
            .and_then(|l| {
                l.cell_rect(page)
                    .map(|(x, y, w, h)| gpui::point(x + w / 2.0, y + h / 2.0))
            })
            .unwrap_or_else(|| gpui::point(0.0, 0.0));
        self.grid_drag = Some(GridDrag {
            dragging,
            insert: None,
            pointer,
        });
    }
    /// 拖拽移动（`pdf-grid` 内容容器 `on_drag_move`）：把指针**窗口**坐标折成**网格内容**
    /// 坐标（`ev.bounds` = 内容容器本帧 laid-out 边界、含滚动平移 → 内容坐标 = 指针 − 原点），
    /// 读上一帧布局快照（[`Self::grid_layout_cell`]）算线性插入位并写回拖拽态（ghost 随
    /// 指针、插入指示线随 `insert` 更新）。无拖拽态早退（幂等）。
    pub(crate) fn grid_drag_move(&mut self, ev: &DragMoveEvent<GridDragData>) {
        let Some(drag) = self.grid_drag.as_mut() else {
            return;
        };
        let x = ev.event.position.x.as_f32() - ev.bounds.origin.x.as_f32();
        let y = ev.event.position.y.as_f32() - ev.bounds.origin.y.as_f32();
        let vw = ev.bounds.size.width.as_f32();
        drag.pointer = gpui::point(x, y);
        drag.insert = self
            .grid_layout_cell
            .borrow()
            .as_ref()
            .and_then(|layout| compute_insert_index(layout, vw, x, y));
    }
    /// 网格内松手（网格根 `on_mouse_up(Left)`，指针在网格根内即达）：
    /// - 有拖拽态 → 消费：`insert` Some → 提交重排（`reorder_pages` 成功路径 reload，
    ///   选中集由 `apply_loaded` 清空，拖拽态在此前已清；无变化 = 拖回原位，不提交但清选）；
    ///   `insert` None（指针在内容外/工具条/尚未有移动事件）→ 放弃不提交、**选中保持**。
    /// - 无拖拽态 → 按「待决单击」消费 wave5 语义（见 [`Self::grid_click_commit`]）。
    pub(crate) fn grid_drag_release(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.grid_drag.take() else {
            self.grid_click_commit(cx);
            return;
        };
        self.grid_press = None;
        let n = self.dims.len();
        let Some(insert) = drag.insert.filter(|&p| p <= n) else {
            // 网格外松手：放弃提交，选中保持原样（契约）。
            cx.notify();
            return;
        };
        let new_order = apply_reorder(n, &drag.dragging, insert);
        if new_order != (0..n).collect::<Vec<_>>() {
            // 拖拽重排是网格内操作：reload 后保持网格模式（apply_loaded 消费该位）。
            if self.grid_mode {
                self.grid_hold_on_reload = true;
            }
            self.reorder_pages(new_order, cx);
        } else {
            // 拖回原位 / 序列无变化：不提交，但拖拽已结束 → 清选中（一次拖拽会话完结）。
            self.grid_selected.clear();
            self.grid_anchor = None;
            cx.notify();
        }
    }
    /// 网格外松手（网格根 `on_mouse_up_out(Left)`）：与「取消」同语义——放弃提交、
    /// 拖拽态复位、选中保持原样。无拖拽态幂等。
    pub(crate) fn grid_drag_release_outside(&mut self, cx: &mut Context<Self>) {
        self.grid_drag_cancel(cx);
    }
    /// 取消拖拽（Esc → `on_key_down`；网格外松手；测试直调）：放弃提交、拖拽态复位、
    /// **选中保持原样**（契约）。`notify` 驱动 ghost/指示线撤下。
    pub(crate) fn grid_drag_cancel(&mut self, cx: &mut Context<Self>) {
        if self.grid_drag.take().is_none() {
            return;
        }
        self.grid_press = None;
        cx.notify();
    }
    /// 待决单击消费（未进入拖拽的松手）：按按下时修饰键 + 点击计数分发——
    /// Ctrl = 切换选中（不退出网格）、Shift = 范围选中（不退出）、**双击**（click_count ≥ 2）
    /// = 退出网格 + 跳页、普通单击（click_count == 1）= 切换选中且**留在网格**。
    /// 「按下即触发」改为「松手判定」是拖拽互斥的必然（位移超阈值转拖拽后不得再误触）。
    /// gpui 双击序列：第一击 count=1 先「选中」（文件管理器「先选定」）、随后第二击 count=2
    /// 才「退出跳页」——两语义同卡依次成立，与文件管理器一致。
    fn grid_click_commit(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.grid_press.take() else {
            return;
        };
        if press.page >= self.dims.len() {
            return;
        }
        if press.modifiers.control {
            self.grid_toggle_select(press.page, cx);
        } else if press.modifiers.shift {
            self.grid_select_range(press.page, cx);
        } else if press.click_count >= 2 {
            // 双击：退出网格 + 单列滚动到该页（wave3 跳页语义迁到双击）+ **滑动过渡**（Path-K
            // delta）。**先 `scroll_to_page` 定位阅读滚动到目标页、再 `set_grid_mode(false)`**：
            // 前者在网格态下直接写 reading scroll（分页快照缺失回退连续口径，与既有跳页语义
            // 一致）→ 退出翻转后首个 pump 的 to-rect 即该页阅读 rect（不先翻转后跳页造成滑动
            // 中途跳变）；后者内部 capture 网格旧态 → flip → 网格卡滑到目标页阅读位。
            // `scroll_to_page` 的 A4 取消只作用于「此前旧过渡」（如入场残留——用户交互本应
            // 取消），本退出过渡在之后才建，不受误杀。
            self.scroll_to_page(press.page);
            self.set_grid_mode(false, cx);
            cx.notify();
        } else {
            // 普通单击：切换该页选中态，**留在网格**（不退出、不跳页）。
            self.grid_toggle_select(press.page, cx);
        }
    }
}
