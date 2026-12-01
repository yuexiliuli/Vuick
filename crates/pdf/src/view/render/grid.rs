//! PDF 阅读器子模块：网格总览（卡区行带虚拟化 + wave6 拖拽重组覆盖层 + 卡构建）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`render_pdf_grid` 被 mod 入口调用，
//! 升 `pub(super)`；其余（覆盖层 / 插入线 / 卡构建）仅本模块内用，保持私有。

use super::super::*;
use super::{placeholder_bg_element, placeholder_paper_bg};
use gpui::StyledImage as _;
use gpui::prelude::FluentBuilder as _;

impl PdfViewer {
    /// 已加载正文的**网格视图**（`grid_mode` 时）：顶部一条 wave5 工具栏（全选/清空/退出 +
    /// 删除·拆分·提取·合并计数按钮），其下是独立 `grid_scroll` 滚动容器（`flex_1` 占满
    /// 剩余高；工具栏为 out-of-flow 固定头，卡区视口从工具栏底开始），滚动容器里放一个
    /// 「全文档网格总高」的定位容器，只把 **第一可见行 ±1 行缓冲** 内的页卡以绝对定位
    /// 铺进 DOM（`grid_visible_range`），远行不物化（行带虚拟化）。卡宽 = `grid_card_width()`
    /// （derived from zoom）；Ctrl+滚轮缩放 → 卡宽/列数变化（`on_scroll_wheel` 挂在内容元素，
    /// 见下）。每卡 = 页缩略图（`grid_thumbs`，经 `request_grid` 异步拉取；未就绪显示占位
    /// 底色 + 页码）＋ 页码徽标 + wave5 选中视觉（checkbox 勾选 / Ctrl 切换 / Shift 范围选，
    /// 见 `build_grid_cards`）；普通单击卡 → 切换该页选中态（**留在网格**）、双击 →
    /// 退出网格 + `scroll_to_page(该页)`（wave3 跳页语义迁到双击）。滚动偏移、缩略图槽
    /// 均独立于单列状态，切模式互不干扰。
    pub(super) fn render_pdf_grid(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let canvas = self.bg.unwrap_or_else(|| Self::default_canvas(cx));
        let (page_bg, page_border) = Self::page_card_colors(cx);
        let (vw, vh) = self.grid_viewport(window);
        // 记录本帧视口宽：无 window 句柄的 `set_grid_zoom` 用它作列数钳的 bounds 回退
        // （grid scroll 未布局时），保证 wheel/programmatic/render 三处钳界同源。
        self.last_grid_viewport_w = vw;
        // R4：网格缩放**列数钳归一化** —— `grid_zoom` 若超出当前视口宽的 [z_min, z_max]
        // （2/9 列钳，见 `grid_zoom_limits_for_cols`）就归回界内，**走 `set_grid_zoom`**
        // 路径以触发同比重锚 / 跨桶桥 / 管派刷新，不直接写字段。进入网格（首帧）与视口宽
        // 变化（拉宽/拉窄）都在这里收敛（wheel/programmatic 已按同范围钳，此处只管外部
        // 状态变化——如先前较窄视口遗留的越界 grid_zoom；resize 后 1-2 帧内 settle）。
        let (z_min, z_max) = grid_zoom_limits_for_cols(
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            vw,
            GRID_MAX_COLS,
            GRID_MIN_COLS,
        );
        if self.grid_zoom < z_min - 1e-4 || self.grid_zoom > z_max + 1e-4 {
            self.set_grid_zoom(self.grid_zoom.clamp(z_min, z_max), cx);
        }
        // 网格布局缓存：按输入指纹 (dims 长度/内容, card_w, vw) 门控——命中则 move 出复用
        // （零 O(行数) 向量分配），指纹变/首帧才 `grid_layout` 重建。move 出后本帧用引用，
        // 用毕（content 建好）再 move 回缓存供下帧复用（纯滚动/静止帧零重建，几何同源逐字
        // 不变；对齐 `paged_layout_cell` 指纹门控范式）。
        let grid_dims = self.grid_layout_dims();
        let card_w = self.grid_card_width();
        let fp = GridFingerprint::of(grid_dims, card_w, vw);
        let layout = {
            let mut cache = self.grid_layout_cache.borrow_mut();
            match cache.take() {
                Some((cached_fp, cached_layout)) if cached_fp == fp => cached_layout,
                _ => grid_layout(grid_dims, card_w, GRID_GAP, GRID_PADDING, vw),
            }
        };
        // wave6：**仅拖拽态**把布局快照抄入拖拽命中槽——未拖拽时消费者为空（`grid_drag_move`
        // 只在拖拽中读上一帧布局算插入位），避免每帧全量 `clone` 一份 GridLayout；
        // 进入拖拽后下一帧自会重新写入（on_drag 建立拖拽态 → 本帧/下帧写快照）。
        if self.grid_drag.is_some() {
            *self.grid_layout_cell.borrow_mut() = Some(layout.clone());
        }
        let offset = f32::from(-self.grid_scroll.offset().y);
        // 行带虚拟化：仅物化「可视行 ±1 行」的页卡，其余不建 DOM（对齐页列虚拟化口径）。
        // 观测探针（headless 断言虚拟化的确定性证据）：记录本帧实际物化区间与卡数。
        // **body 恒渲染（Folio 忠实重构 2026-11-30）**：同阅读路径——morph 活跃期**不再抑制**
        // 网格 body 卡，下层网格体照常物化渲染（缩略图由 `schedule_grid_thumbs` 常态调度预取，
        // 揭示时已就绪），单影由不透明遮罩保证；`#pdf-grid` 容器宽=vw/高=total 占位不变、
        // 滚动条量程不变。`grid_scroll` 风暴检测/缩略图调度照常。
        let mut cards: Vec<gpui::AnyElement> = match grid_visible_range(&layout, offset, vh) {
            Some((start, end)) => {
                self.obs.grid_last_range.set((start, end));
                self.obs.grid_last_drawn.set(end - start + 1);
                self.build_grid_cards(cx, &layout, start, end, page_bg, page_border)
            }
            None => {
                self.obs.grid_last_range.set((0, 0));
                self.obs.grid_last_drawn.set(0);
                Vec::new()
            }
        };
        // wave6：拖拽中 → 在网格内容容器内叠加 ghost（半透明卡随指针）+ 插入指示线。
        if self.grid_drag.is_some() {
            cards.extend(self.grid_reorder_overlays(cx, &layout));
        }
        let content = div()
            .id("pdf-grid")
            .debug_selector(|| "pdf-grid".into())
            .relative()
            .w(px(vw))
            .h(px(layout.total_height))
            .bg(canvas)
            // wave6 拖拽移动：`pdf-grid`（内容容器）的 laid-out bounds 含滚动平移 →
            // 指针窗口坐标 − bounds 原点即内容坐标（无需额外滚动换算）。
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<GridDragData>, _window, _cx| {
                    this.grid_drag_move(ev);
                }),
            )
            // Ctrl+滚轮缩放：挂在**网格内容元素**上（`pdf-grid-scroll` 的子元素），bubble 期
            // 先于滚动容器的内置滚动处理 → Ctrl 时 `on_scroll_wheel` 内 stop_propagation 阻止
            // 滚动、按 zoom 改卡宽（列数变化 + 缩略图按新分桶重取）；普通滚轮不拦截，仍交
            // 滚动容器垂直滚动。与单列 `pdf-column-wrap` 的挂载姿势一致。
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .children(cards);
        // 布局用毕（content 已建，后续不再读 layout）→ move 回缓存供下帧复用（命中下帧零分配）。
        *self.grid_layout_cache.borrow_mut() = Some((fp, layout));
        // 模式切换动画 to_rects 解析挂点（网格分支补发）：本帧网格布局已就绪（grid_viewport
        // 现算 vw/vh），进入网格（阅读 → 网格）时 `ensure_window_grid` 首帧无布局 → 此处补
        // resolve；幂等（已 resolved 早退）。
        self.resolve_mode_morph(window);
        div()
            .id("pdf-grid-root")
            .debug_selector(|| "pdf-grid-root".into())
            .size_full()
            .flex()
            .flex_col()
            .items_stretch()
            // wave6：网格根聚焦本视图焦点句柄 → 拖拽中 Esc 可达 `on_key_down` 取消拖拽。
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            // 网格区**任意**鼠标按下（背景/内容，含卡——卡挂点先跑记录 grid_press、本处兜底）
            // = 用户直接操作 → 取消进行中的形态变换过渡（真单影抑制期网格卡不可点，点的是
            // 背景/内容区；滚轮/滚动条已覆盖，此处在兜「空区点击」；morph 无 → no-op）。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    if this.morph_running_resolved() {
                        this.cancel_mode_morph(cx);
                    }
                }),
            )
            // wave6 松手收尾：网格根任一松手（卡/内容/padding/工具条）都结算拖拽或单击；
            // 网格外松手（窗口外 / 根之外）→ 放弃（`on_mouse_up_out`）。
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    this.grid_drag_release(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    this.grid_drag_release_outside(cx);
                }),
            )
            // wave5 工具栏：固定头在滚动容器之上（flex 行内先渲染），贴顶不高过卡区。
            .child(self.render_grid_toolbar(cx))
            .child(
                div()
                    .id("pdf-grid-scroll")
                    .debug_selector(|| "pdf-grid-scroll".into())
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.grid_scroll)
                    .child(content),
            )
            .into_any_element()
    }

    /// wave6 网格拖拽覆盖层（拖拽中每帧构建，装进网格内容容器、绝对定位=内容坐标）：
    /// 半透明 ghost（随 `GridDrag::pointer` 居中）+ 插入指示线（[`Self::grid_insert_line_rect`]，
    /// `tab_reorder_line` 纯白语义色——与选项卡拖拽插入线同源颜色）。无拖拽组 → 空。
    fn grid_reorder_overlays(
        &self,
        cx: &Context<Self>,
        layout: &GridLayout,
    ) -> Vec<gpui::AnyElement> {
        let Some(drag) = self.grid_drag.as_ref() else {
            return Vec::new();
        };
        if drag.dragging.is_empty() {
            return Vec::new();
        }
        let theme = ui::theme::Theme::global(cx);
        let colors = theme.colors;
        let chrome = theme.chrome;
        let accent: gpui::Hsla = colors.accent.into();
        let line_color: gpui::Hsla = chrome.tab_reorder_line.into();
        // ghost 尺寸取被拖组首卡的实际卡矩形（无卡矩形时退 cell_w × 120 兜底）。
        let (w, h) = layout
            .cell_rect(drag.dragging[0])
            .map(|(_, _, w, h)| (w, h))
            .unwrap_or((layout.cell_w, 120.0));
        // ghost **双向夹**：内容盒 = (`last_grid_viewport_w` × `layout.total_height`)，与
        // `pdf-grid` 容器 `.w(vw).h(total_height)` 同源。左上 `.max(0.0)` 只夹了上/左，指针
        // 近右/下缘时 `pointer - 半宽高` 会越界 → 溢出内容盒；补 `.min(vw-w)` / `.min(vh-h)`
        // 夹回右下。w>vw（卡比视口宽，防御）时上界取 0 → 退化贴左，不越界。
        let vw = self.last_grid_viewport_w;
        let vh = layout.total_height;
        let gx = (drag.pointer.x - w / 2.0).max(0.0).min((vw - w).max(0.0));
        let gy = (drag.pointer.y - h / 2.0).max(0.0).min((vh - h).max(0.0));
        let mut out = Vec::with_capacity(2);
        out.push(
            div()
                .id("pdf-grid-ghost")
                .debug_selector(|| "pdf-grid-ghost".into())
                .absolute()
                .left(px(gx))
                .top(px(gy))
                .w(px(w))
                .h(px(h))
                .rounded(px(6.))
                .border_1()
                .border_color(accent)
                .bg(accent.opacity(0.22))
                .into_any_element(),
        );
        out.push(
            drag.insert
                .and_then(|p| Self::grid_insert_line_rect(layout, p))
                .map(|(x, y, lw, lh)| {
                    div()
                        .id("pdf-grid-reorder-line")
                        .debug_selector(|| "pdf-grid-reorder-line".into())
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(lw))
                        .h(px(lh))
                        .rounded_full()
                        .bg(line_color)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().size_0().into_any_element()),
        );
        out
    }

    /// 插入指示线矩形（网格内容坐标）：线性位 `insert`（0..=页数）→ 目标格间隙的竖条。
    /// `insert < n` → 目标卡（原序 `insert`）**左缘**（col_gap 中线）；`insert == n` → 末卡
    /// **右缘**（col_gap 中线）。宽 3px、高 = 该卡高。行间垂直 gap 的插入位落在「下一行首」
    /// （= `row_page_start[r]`），线画在该行首卡左缘 = 插入到该行首（可视位对齐线性位）。
    ///
    /// 演算：线中心 `c`；`insert < n` = 目标卡 `x − col_gap/2`，`insert == n` = 末卡
    /// `x + w + col_gap/2`；矩形 = `(c − 1.5, 卡y, 3, 卡高)`。禁止读 `GRID_GAP`——列距由
    /// `col_gap`（渲染列间距，可能被拉伸/封顶）负责，插入线必须对应用户**看到的**列缝隙。
    fn grid_insert_line_rect(layout: &GridLayout, insert: usize) -> Option<(f32, f32, f32, f32)> {
        let n = layout.row_page_start.last().copied().unwrap_or(0);
        if layout.rows == 0 || n == 0 {
            return None;
        }
        if insert >= n {
            let (x, y, w, h) = layout.cell_rect(n - 1)?;
            let c = x + w + layout.col_gap / 2.0;
            Some((c - 1.5, y, 3.0, h.max(1.0)))
        } else {
            let (x, y, _w, h) = layout.cell_rect(insert)?;
            let c = x - layout.col_gap / 2.0;
            Some((c - 1.5, y, 3.0, h.max(1.0)))
        }
    }

    /// 网格页卡构建（[`PdfViewer::render_pdf_grid`] 的可视带内卡片）：绝对定位在 `cell_rect`
    /// 处，卡内 = 缩略图（`ImageSource::Render`）或「第 N 页 加载中…」占位底色，右下角叠
    /// 页码徽标。wave5 起叠加网格多选：
    /// - 右上角 **checkbox**（`pdf-grid-check-<i>`）：单击切换该页选中态，并 `stop_propagation`
    ///   独占（不落到卡的「本底单击」）；
    /// - **普通**左键点卡（无修饰键）= 维持 wave3：退出网格 + `scroll_to_page`（不改选中态）；
    /// - **Ctrl**+左键点卡 = 切换选中态（不退出网格）；
    /// - **Shift**+左键点卡 = 范围选中（锚点→当前闭区间加入选中集，其它保持；不退出网格）；
    ///
    /// 选中态视觉 = 强调色边框 + 全卡强调淡底 + 左上角「✓ 计数」角标（`pdf-grid-badge-<i>`，
    /// 测试经 `debug_bounds` 断言有无）。
    /// wave6：按下不再即时触发勾选/跳页（改记 `grid_press` 待决单击，松手未拖拽才消费——
    /// 与拖拽经位移阈值互斥）；整卡可 `on_drag` 拖拽重组。
    #[allow(clippy::too_many_arguments)]
    fn build_grid_cards(
        &mut self,
        cx: &mut Context<Self>,
        layout: &GridLayout,
        start: usize,
        end: usize,
        page_bg: Hsla,
        page_border: Hsla,
    ) -> Vec<gpui::AnyElement> {
        let colors = ui::theme::Theme::global(cx).colors;
        let fg: gpui::Hsla = colors.fg.into();
        let accent: gpui::Hsla = colors.accent.into();
        let border: gpui::Hsla = colors.border.into();
        let bg: gpui::Hsla = colors.bg.into();
        let selected_count = self.grid_selected_count();
        let mut cards = Vec::with_capacity(end - start + 1);
        // T4 GPU 重着色通道（与 continuous.rs/morph 同构，K221 忠实机制 diff）：门控开启且设了
        // 重着色时，网格卡缩略图显示图（`grid_thumbs` 分支 / 读侧底图复用分支）同样携带重着色
        // 参数——**Night+GPU 下网格缩略图是 R8 单通道 luma**（recolor.rs luma_gate_active），
        // 若 img 不挂 `.recolor(...)` 会走 `PolychromeSprite` 片元把 R8 当 RGBA 采样显红
        //（2026-12-01「夜间+网格→页红」修复）。CPU 回退（gpu 关）与浅色档（ink=None→BGRA）
        // 下挂上亦无害/None 跳过，行为不变。
        let gpu_params = if self.gpu_recolor {
            self.recolor.map(|rc| {
                crate::recolor::diag_view_recolor(rc.bg, rc.ink);
                crate::recolor::to_image_recolor(rc)
            })
        } else {
            None
        };
        // 渲染层观测值：R8 luma 缩略图重着色是否真实接线（GPU + Night(ink) 且已挂参才 true——
        // 与 `gpu_params.is_some()` 分开记录，浅色档 ink=None 虽挂参数但位图是 BGRA 不触发 R8
        // 显红，观测为 false；CPU 回退同样 false）。
        let thumb_recolor_active =
            gpu_params.is_some() && crate::recolor::luma_gate_active(self.recolor, self.gpu_recolor);
        for i in start..=end {
            let Some((x, y, w, h)) = layout.cell_rect(i) else {
                continue;
            };
            let selected = self.grid_selected(i);
            let inner: gpui::AnyElement = match self.grid_thumbs.get(&i).cloned() {
                Some(thumb) => {
                    // S2：旋转动画帧优先——动画在途（`grid_rotate_anim` 命中该页且有上屏
                    // 纹理）时用动画图（旋转中/终态转置的旧缩略图）contain 覆盖；动画结束
                    // （targets 摘除）→ 100% 回退下方 S1 桥/新图路径（不留半态）。
                    let anim_img = self.grid_rotate_anim_image(i);
                    let thumb_img = anim_img.as_ref().unwrap_or(&thumb.image);
                    // S1：缩略图 **contain 居中**——旋转后位图（新纵横比）等比缩放进稳定格盒
                    // （格盒 = 稳定纵横比锚，旋转不改），两轴居中 letterbox（不拉伸 / 不
                    // Cover 裁切）。显示层包装；命中 / 拖拽 / 卡盒几何仍用格盒 `(x,y,w,h)`
                    // 不变。`contain_rect` 以格盒原点 `(0,0,w,h)` 传入 → 返回**卡内相对**
                    // 居中矩形（中心 = 格中心；与 content 坐标版本同构，仅减格盒原点）。
                    let (iw, ih) = {
                        let s = thumb_img.size(0);
                        (s.width.0 as f32, s.height.0 as f32)
                    };
                    let rc = contain_rect((0.0, 0.0, w, h), iw, ih);
                    // 上屏判据（2026-12-01 修复，与 morph 基线同源 `grid_thumb_displayable`，
                    // 防 body↔morph 两路分叉）：足密恒上屏；已被 latch（风暴期显示过）的欠密
                    // QUICK 也上屏；**风暴期**缓存有图的欠密 QUICK 一并上屏并记入 latch 永续；
                    // 仅纯低清未显示过（idle 欠密待满密）→ 白纸占位（欠密放大上屏 = 发糊，
                    // 复用 None 分支占位视觉、计数不变——图在缓存、待满密升级替换）。
                    let show = self.grid_thumb_displayable(i) || self.grid_storm;
                    if show {
                        // 风暴期新建 latch（滚动期显示过→本会话永续，见复位规则：
                        // `collect_grid_results` FULL 桶替换 / `evict_grid_thumbs` 逐出 / 会话重置）。
                        if self.grid_storm {
                            self.grid_thumb_latched.insert(i);
                        }
                        // 渲染层观测：缩略图 img 分支真实挂上的 R8 重着色（K153 防镜像假绿）。
                        self.obs
                            .last_grid_thumb_recolor
                            .set(thumb_recolor_active);
                        div()
                            .debug_selector(move || format!("pdf-grid-thumb-{i}"))
                            .absolute()
                            .left(px(rc.0))
                            .top(px(rc.1))
                            .w(px(rc.2))
                            .h(px(rc.3))
                            .child(
                                img(ImageSource::Render(thumb_img.clone()))
                                    .object_fit(ObjectFit::Fill)
                                    .size_full()
                                    .recolor(gpu_params),
                            )
                            .into_any_element()
                    } else {
                        // 欠密度待满密：只画白纸面占位（不放大低清上屏）。
                        self.render_grid_placeholder(i)
                    }
                }
                None => {
                    // 完全无图（无当前桶、也无旧桶桥）才画占位——网格占位计数。与单列
                    // `loading_placeholder_hits` 对称但独立（单列计数不覆盖网格卡路径）。
                    self.obs
                        .grid_placeholder_hits
                        .set(self.obs.grid_placeholder_hits.get() + 1);
                    // 批G1 跨模式底图复用（接缝最小）：可视带内页若已有**阅读缓存/槽位底图**
                    // （cover → mid → prefetch_cover → thumb 依次取可用者），以其作首屏底图
                    // CSS 拉伸铺满卡盒，替换纯「第 N 页」占位——进入网格瞬间读侧已就位的页
                    // 立即可见；网格低清/全清图异步就位后由 `grid_thumbs` 分支接管替换。
                    // 占位计数不变（计数语义 = 「网格图缺席」，复用读侧底图不改变它），
                    // 且复用图不落 `grid_thumbs`、不进网格字节账/淘汰（属瞬态展示兜底）。
                    if let Some(base) = self.slots.get(i).and_then(|s| {
                        s.cover
                            .as_ref()
                            .or(s.mid.as_ref())
                            .or(s.prefetch_cover.as_ref())
                            .or(s.thumb.as_ref())
                            .cloned()
                    }) {
                        // 批G1 复用图**同样过欠密门**：仅原生设备像素 ≥ 格盒显示设备像素
                        // （`w`/`h` × scale_factor）才可作首屏底图拉伸铺满——欠密复用图也
                        // 禁止放大上屏（同一「欠密→白占位」门；真实读侧封面通常 ≫ 格盒）。
                        // 2026-12-01 修复：**并入 storm latch**——该页风暴期已上屏过（显示过），
                        // 读侧底图也复用上屏（与 `grid_thumb_displayable` 同一 latch 口径）。
                        let s = base.size(0);
                        let sf = self.scale_factor.max(1.0);
                        if crate::pdf::layout::image_sharp_for_display(
                            s.width.0 as f32,
                            s.height.0 as f32,
                            w * sf,
                            h * sf,
                        ) || self.grid_thumb_latched.contains(&i)
                        {
                            // 渲染层观测：读侧底图 img 分支真实挂上的 R8 重着色（K153 防镜像假绿；
                            // CPU 回退 / 浅色档 None 亦如实记录为 false）。
                            self.obs
                                .last_grid_thumb_recolor
                                .set(thumb_recolor_active);
                            img(ImageSource::Render(base))
                                .w(px(w))
                                .h(px(h))
                                .recolor(gpu_params)
                                .into_any_element()
                        } else {
                            // 复用图欠密 → 白纸面占位（不放大低清）。
                            self.render_grid_placeholder(i)
                        }
                    } else {
                        self.render_grid_placeholder(i)
                    }
                }
            };
            let mut card = div()
                .id(SharedString::from(format!("pdf-grid-item-{i}")))
                .debug_selector(move || format!("pdf-grid-item-{i}"))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded(px(4.))
                .border_1()
                .border_color(if selected { accent } else { page_border })
                .overflow_hidden()
                .cursor(gpui::CursorStyle::PointingHand)
                .child(inner);
            // wave5 选中底：强调色淡底整卡覆盖（非交互层，无 handler 不拦截命中——K15）。
            if selected {
                card = card.child(div().absolute().inset_0().bg(accent.opacity(0.16)));
            }
            // wave5 checkbox：右上角勾选钮。单击只切选中态并 stop_propagation 独占，
            // 不落到卡本底（本底单击 = 退出网格）。无独立 handler 时选中视觉走卡边框/底。
            card = card.child(
                div()
                    .id(SharedString::from(format!("pdf-grid-check-{i}")))
                    .debug_selector(move || format!("pdf-grid-check-{i}"))
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .w(px(18.))
                    .h(px(18.))
                    .rounded_sm()
                    .border_1()
                    .border_color(if selected { accent } else { border })
                    .bg(if selected {
                        accent
                    } else {
                        page_bg.opacity(0.7)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(gpui::CursorStyle::PointingHand)
                    .when(selected, |this| {
                        this.child(div().text_size(px(12.)).text_color(bg).child("✓"))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _w, cx| {
                            this.grid_toggle_select(i, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
            // wave5 选中角标：左上角「✓ 计数」（选中态标记；headless 测试经 debug_bounds
            // 断言其出现/消失，是「选中视觉」的确定性证据）。
            if selected {
                card = card.child(
                    div()
                        .id(SharedString::from(format!("pdf-grid-badge-{i}")))
                        .debug_selector(move || format!("pdf-grid-badge-{i}"))
                        .absolute()
                        .top(px(6.))
                        .left(px(6.))
                        .px_1()
                        .rounded_sm()
                        .bg(accent)
                        .text_size(px(10.))
                        .text_color(bg)
                        .child(format!("✓ {selected_count}")),
                );
            }
            // 页码徽标：贴卡右下缘（半透明底，叠加在缩略图/占位之上）。
            card = card.child(
                div()
                    .absolute()
                    .bottom(px(3.))
                    .right(px(3.))
                    .px_1()
                    .rounded_sm()
                    .bg(page_bg.opacity(0.75))
                    .text_size(px(11.))
                    .text_color(fg)
                    .child(format!("{}", i + 1)),
            );
            // 卡交互（wave6 重写）：按下只记录「待决单击」（`grid_press`）——松手时若**未**
            // 进入拖拽（位移未超阈值）才按 wave5/wave3 语义消费（Ctrl 切换 / Shift 范围 /
            // 单击选中 / 双击跳页，见 `grid_click_commit`）；整卡可 `on_drag` 拖拽重组（位移
            // 超阈值即接管，拖拽中不触发勾选/跳页）。拖拽载荷只记页下标（选中组在拖拽开始快照）。
            let weak = cx.weak_entity();
            card = card
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        // morph 活跃且已 resolve 时的网格卡单击 = 用户直接操作 → 取消过渡
                        // （用新布局）；双击退网格链路仍受 pending guard 保护——`grid_click_commit`
                        // 同栈先 `set_grid_mode(false)` 建**新** grid→reading 会话（pending 未
                        // resolve），下方 `grid_drag_release`/`scroll_to_page` 不会误杀它。
                        if this.morph_running_resolved() {
                            this.cancel_mode_morph(cx);
                        }
                        this.grid_press = Some(GridPress {
                            page: i,
                            modifiers: ev.modifiers,
                            // 点击计数随后 `grid_click_commit` 用：1 = 单击（选中）、≥2 = 双击（跳页）。
                            click_count: ev.click_count,
                        });
                    }),
                )
                .on_drag(
                    GridDragData { page: i },
                    move |_value: &GridDragData, _offset, _window, cx| {
                        if let Some(w) = weak.upgrade() {
                            w.update(cx, |this, _cx| {
                                this.grid_drag_begin(_value.page);
                            });
                        }
                        // gpui 拖拽 picture 置空（ghost/指示线由本视图渲染，避免双影）。
                        cx.new(|_| gpui::EmptyView)
                    },
                );
            cards.push(card.into_any_element());
        }
        cards
    }

    /// 网格卡缺图/欠密时的**纯纸占位**（2026-12-01 用户反馈 1 + 2）：纸面底 + **无文字**。
    /// 底色 = [`placeholder_paper_bg`]（随重着色：重着色后=纸色，无重着色=白纸，与就绪内容
    /// 零亮度跳变）。风暴/闲时视觉合一为纯纸（不再区分风暴弱化——无文本可弱化）。计数语义：
    /// `grid_placeholder_hits` 只在**真无图**（`grid_thumbs` 无条目）的 None 分支计——欠密
    /// thumb（图在缓存待满密）走本占位**不计数**（回归断言口径「纹理落地后计数停止」保持）。
    fn render_grid_placeholder(&self, i: usize) -> gpui::AnyElement {
        // D2 渲染层观测：记录本帧占位实际使用的底色（随重着色），供「占位随重着色」连线红测。
        self.obs
            .last_placeholder_paper
            .set(Some(placeholder_paper_bg(self.recolor)));
        div()
            .id(SharedString::from(format!("pdf-grid-ph-{i}")))
            .debug_selector(move || format!("pdf-grid-ph-{i}"))
            .size_full()
            // 2026-12-01 用户反馈 1（本线）：网格占位 = 重着色后纸色 + 无文字。id 保留供网格
            // 占位判别（grid_low_density_thumb_not_shown_white_placeholder / grid_storm_*）。
            .child(placeholder_bg_element(placeholder_paper_bg(self.recolor)))
            .into_any_element()
    }
}
