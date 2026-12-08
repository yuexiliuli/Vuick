    use super::*;

    /// 本模块 pdfium 测试的串行锁（实现见 [`test_util::lock`]）。
    fn pdf_lock() -> &'static std::sync::Mutex<()> {
        test_util::lock()
    }

    /// T4 GPU 重着色门控的测试覆盖守卫：构造时把进程级门控设为 `on`，Drop（含 panic）时
    /// 还原为 `prev`——防断言失败后门控残留 true 泄漏到后续用例（须在持 `pdf_lock` 时用）。
    struct GpuGateGuard {
        prev: bool,
    }
    impl GpuGateGuard {
        fn set_on() -> Self {
            let prev = crate::recolor::gpu_recolor_gate();
            crate::recolor::set_gpu_recolor_gate_for_test(true);
            GpuGateGuard { prev }
        }
    }
    impl Drop for GpuGateGuard {
        fn drop(&mut self) {
            crate::recolor::set_gpu_recolor_gate_for_test(self.prev);
        }
    }

    /// raw 缓存预算覆盖的测试守卫（对称于 `GpuGateGuard`）：构造时把预算压到极小（钉死
    /// 逐出语义：预算紧张下部分刷新，批G3 起逐出为 LRU），Drop（含 panic）时还原。仅可在
    /// 持 `pdf_lock` 时用。
    struct RawBudgetGuard {
        prev: u64,
    }
    impl RawBudgetGuard {
        fn set(budget: u64) -> Self {
            let prev = crate::pdf::parser::raw_cache_budget_override();
            crate::pdf::parser::set_raw_cache_budget_for_test(budget);
            RawBudgetGuard { prev }
        }
    }
    impl Drop for RawBudgetGuard {
        fn drop(&mut self) {
            crate::pdf::parser::set_raw_cache_budget_for_test(self.prev);
        }
    }

    /// 曲线策略 latch 的测试覆盖守卫（对称于 `GpuGateGuard`）：构造时设为 `c`，Drop 还原
    /// 为 `prev`。仅可在持 `pdf_lock` 时用（与 gate 守卫同样的并发纪律）。
    struct CurveGuard {
        prev: crate::recolor::RecolorCurve,
    }
    impl CurveGuard {
        fn set(c: crate::recolor::RecolorCurve) -> Self {
            let prev = crate::recolor::recolor_curve();
            crate::recolor::set_recolor_curve_for_test(c);
            CurveGuard { prev }
        }
    }
    impl Drop for CurveGuard {
        fn drop(&mut self) {
            crate::recolor::set_recolor_curve_for_test(self.prev);
        }
    }

    fn test_pdf_paths() -> Vec<std::path::PathBuf> {
        test_util::test_pdf_paths()
    }

    /// P1-17 配套：轮询「第 0 页 live 文档异步读回含 Highlight」直到命中/超时。
    /// `annotations_for_page` 已改非阻塞（后台执行器 + 结果通道，K167 姿势）：本函数
    /// 派发一次读回后**持同一结果通道跨轮询 `try_recv`**（每次派发后先 advance 时钟给
    /// 后台任务落定的时间再取，K37 效果断言）。重载窗口内 `annotations_for_page` 返回
    /// `None`（无 worker）或读回为空列表（live 文档尚未重载成含注释副本）→ 作废重派，
    /// 直到 save/save_as 的重载完成、读到已写注释。
    fn wait_pending_highlight_readback(
        cx: &mut gpui::TestAppContext,
        vid: &gpui::Entity<crate::pdf::PdfViewer>,
    ) -> bool {
        use std::time::Duration;
        let mut rx: Option<std::sync::mpsc::Receiver<Option<Vec<crate::pdf::AnnotationInfo>>>> =
            None;
        for _ in 0..800 {
            if rx.is_none() {
                rx = cx.update(|app| vid.update(app, |v, cx| v.annotations_for_page(0, cx)));
            }
            if let Some(r) = &rx
                && let Ok(Some(a)) = r.try_recv()
            {
                if a.iter().any(|x| x.kind == AnnotKind::Highlight) {
                    return true;
                }
                // 读回成功但无高亮：live 文档还没重载成含注释副本 → 作废重派
                rx = None;
            }
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    /// 缺夹具即 SKIP 守卫：无 `target/pdf测试*.pdf` 时打印并 `return`（CI 有夹具则真跑）。
    macro_rules! skip_if_missing_pdf_fixture {
        () => {
            if test_util::missing_pdf_fixture() {
                eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
                return;
            }
        };
    }

    mod core;
    mod zoom;
    mod input;
    mod band;
    mod bench_static;
    mod recolor_gpu;
    mod page_ops;
    mod paged_mode;

    // ---- 缩放雾感修复 S1-S5 回归（2026-10-30）：Ctrl+滚轮连续多档不「雾蒙蒙」 ----

    // 缩放雾感测试用到的 gpui trait（本组测试仅适用）：`ZoomProbe` 渲染与 `add_window_view`
    // 建 view 需要。函数内 `use gpui::{...}` 与这里重复导入不同作用域，合法。
    use gpui::{AppContext as _, ParentElement as _, Styled as _};

    /// 缩放雾感测试的窗口宿主（`zoom_add_window` 用）。
    struct ZoomProbe {
        pdf: gpui::Entity<crate::pdf::PdfViewer>,
    }
    impl gpui::Render for ZoomProbe {
        fn render(
            &mut self,
            _w: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div().size_full().child(self.pdf.clone())
        }
    }

    // ---- 鼠标焦点缩放锚：真实宿主偏移（K185）----

    /// 读物宿主相对窗口原点的偏移（仿真生产壳层的侧边栏/页签/状态栏位移）。
    /// 全窗容器会让 `scroll.bounds().top/left == 0`，测不出「容器离窗原点 Δ」时
    /// `window_to_pt` ↔ `pt_to_window` 坐标链的偏移是否早被消掉（K185：视口/命中
    /// 测试必须用真实宿主结构）。
    const HOST_OFFSET_TOP: f32 = 48.0;
    const HOST_OFFSET_LEFT: f32 = 84.0;

    /// 带「容器偏移」的缩放测试宿主：外层 pad 把读物整体推到窗口偏下/偏右——
    /// `pdf-scroll`（阅读滚动容器）相对窗口原点有非零位移（仿真生产壳层）。
    struct OffsetZoomProbe {
        pdf: gpui::Entity<crate::pdf::PdfViewer>,
    }
    impl gpui::Render for OffsetZoomProbe {
        fn render(
            &mut self,
            _w: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
                .size_full()
                .pt(gpui::px(HOST_OFFSET_TOP))
                .pl(gpui::px(HOST_OFFSET_LEFT))
                .child(self.pdf.clone())
        }
    }

    /// 新建一个「缩放雾感」测试的空 viewer 句柄容器（holder 依调用方持有的 Rc 生命周期）。
    fn zoom_holder(
    ) -> std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>> {
        std::rc::Rc::new(std::cell::RefCell::new(None))
    }

    /// 缩放雾感测试的打开辅助：创建窗口与 viewer（装入 `holder`）、等加载并预热布局。
    /// **必须在测试体内直接遮蔽**：`let (_root, cx) = zoom_add_window(cx, &holder, name);`
    /// —— `add_window_view` 返回的 `&mut VisualTestContext` 借用自 `cx`（TestAppContext），
    /// 之后的一切 `cx.update`/`cx.simulate_event`/`cx.executor()` 都作用于新绑定 `cx`。
    /// 容器 1500×900（整页入屏 ≈636px，A4）。复制 `pdf_ctrl_wheel_zooms_in_out` 的骨架。
    fn zoom_add_window<'a>(
        cx: &'a mut gpui::TestAppContext,
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
        pdf_name: &str,
    ) -> (gpui::Entity<ZoomProbe>, &'a mut gpui::VisualTestContext) {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/{pdf_name}"));
        assert!(path.exists(), "测试 PDF 应存在: {path:?}");
        cx.update(crate::test_support::bind_local_keymaps);
        let h = holder.clone();
        let (root, cx) = cx.add_window_view(move |_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(path.clone(), cx));
            *h.borrow_mut() = Some(pdf.clone());
            ZoomProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .map(|pv| pv.read(cx).is_loaded())
                    .unwrap_or(false)
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "测试 PDF 应加载完成");
        for _ in 0..6 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
        }
        (root, cx)
    }

    /// **带真实容器偏移**的打开辅助（等价 [`zoom_add_window`]，但用 [`OffsetZoomProbe`]）：
    /// 读物滚动容器相对窗口原点偏 `(left, top) = (84, 48)`（仿真生产壳层）。其余同
    /// `zoom_add_window` 的口径与用法说明。
    fn offset_zoom_add_window<'a>(
        cx: &'a mut gpui::TestAppContext,
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
        pdf_name: &str,
    ) -> (gpui::Entity<OffsetZoomProbe>, &'a mut gpui::VisualTestContext) {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/{pdf_name}"));
        assert!(path.exists(), "测试 PDF 应存在: {path:?}");
        cx.update(crate::test_support::bind_local_keymaps);
        let h = holder.clone();
        let (root, cx) = cx.add_window_view(move |_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(path.clone(), cx));
            *h.borrow_mut() = Some(pdf.clone());
            OffsetZoomProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .map(|pv| pv.read(cx).is_loaded())
                    .unwrap_or(false)
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "测试 PDF 应加载完成");
        for _ in 0..6 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
        }
        (root, cx)
    }

    /// 等「泵停 + 全部在途清空 + 非快速」的完整沉降（jump 测试同款 settle 谓词）。
    /// 仅调试/极端需要全渲染收敛时用；新测试默认用 [`zoom_wait_frames`]（机制断言无需等
    /// worker 全量渲染——测试平台 2× DPI + debug 下高密栅格极慢且时序抖动量级大）。
    #[allow(dead_code)]
    fn zoom_settle(
        cx: &mut gpui::VisualTestContext,
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
    ) {
        use std::time::Duration;
        // 收敛判据 = 连续 40 帧「非快速 + 泵停 + 在途总量不增长」（容忍高密密度追赶期的
        // 极度缓慢渲染/单瓦片重派杂音——测试平台 2× DPI + debug 下实测达此量级）。
        let mut stable = 0u32;
        let mut last_total: Option<usize> = None;
        for _ in 0..1500 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_tiles.len() + v.pending_cover.len() + v.pending_prefetch_cover.len(),
                    !v.prev_fast && !v.tile_pump_running,
                )
            });
            let total = st.0;
            if st.1 && last_total == Some(total) {
                stable += 1;
                if stable >= 40 {
                    return;
                }
            } else {
                stable = 0;
            }
            last_total = Some(total);
            // 真清空（非快速 + 泵停 + 在途 0）立即收敛。
            if st.1 && total == 0 {
                return;
            }
        }
        let (pt, pc, pp, pf, pump) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.len(),
                v.pending_cover.len(),
                v.pending_prefetch_cover.len(),
                v.prev_fast,
                v.tile_pump_running,
            )
        });
        panic!(
            "状态应沉降：pending_t={pt} pending_c={pc} pending_pf={pp} prev_fast={pf} pump={pump}"
        );
    }

    /// 固定帧预热：`n` 次 `advance_clock(16ms)+run_until_parked`（每次 16ms 量级推进渲染/泵
    /// 循环）。用于「机制状态」断言前的确定性推进；**不等于**等 worker 全量渲染收敛——
    /// 测试平台 2× DPI + debug 下高密栅格极慢且时序抖动量级大，等全清会超时误判（依赖
    /// `zoom_settle` 的断言只在真正需要「渲染完成」时才用，且须容忍杂音）。
    fn zoom_wait_frames(cx: &mut gpui::VisualTestContext, n: usize) {
        use std::time::Duration;
        for _ in 0..n {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// 读某页**页顶相对视口顶偏移**（字符 window-y 的代表）——Z1 端到端守恒断言用。
    fn zoom_anchor_rel(
        cx: &mut gpui::VisualTestContext,
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
        page: usize,
    ) -> f32 {
        cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let top = v.page_tops[page];
            let sy = f32::from(-v.scroll.offset().y);
            top - sy
        })
    }

    /// Ctrl+滚轮缩放事件构造（vertical pixel delta；向上 >0 放大、向下 <0 缩小）。
    ///
    /// **位置选左缘 `(10, 500)`（既有测试刻意钉在待存「视口顶锚」语义）**：真实 Ctrl+滚轮
    /// 现在带鼠标焦点（`event.position` 进 [`PdfViewer::window_to_pt`]，命中页 → 鼠标锚）。
    /// 为让这批 Z1/调度联测保持**无鼠标焦点 = 顶锚**原语义，位置须落在「任何 zoom/滚动态
    /// 下都不可能命中页」的左缘留白：连续页列 `column_left ≥ PAGE_PAD_X(20)`（适配宽居中
    /// `(view−pw)/2 ≥ pad`；横向溢出 wrap=pw+2pad → 恰 `pad`），`x=10 < 20` 恒在页左缘
    /// 沟槽 → `window_to_pt → None` → 顶锚（与缩放无关）。鼠标锚语义由独立用例
    /// (`zoom_mouse_anchor_*`) 用显式命中位置验证。
    fn zoom_wheel(control: bool, delta_y: f32) -> gpui::ScrollWheelEvent {
        gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(10.), gpui::px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Ctrl+滚轮缩放事件构造（**显式窗口位置**，鼠标锚测试用）：在 `pos` 处派发，验证
    /// 缩放前后该处页面内容点钉在同一屏幕位置。
    fn zoom_wheel_at(control: bool, delta_y: f32, pos: gpui::Point<gpui::Pixels>) -> gpui::ScrollWheelEvent {
        gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// 页内 PDF 点 → 窗口坐标（测试探针，封装 [`PdfViewer::pt_to_window`]）。
    fn pdf_pt_to_window(
        cx: &mut gpui::VisualTestContext,
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
        page: usize,
        px: f32,
        py: f32,
    ) -> Option<gpui::Point<gpui::Pixels>> {
        cx.update(|window, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            if page >= v.dims.len() {
                return None;
            }
            Some(v.pt_to_window(window, page, px, py))
        })
    }

    /// 与 view 的 `page_visible_rect` 同口径：卡片与视口相交即“真正可见页”。
    fn pdf_visible_pages(
        v: &crate::pdf::PdfViewer,
        page_width: f32,
        off_y: f32,
        viewport_h: f32,
    ) -> Vec<usize> {
        v.dims
            .iter()
            .enumerate()
            .filter(|(i, (w, h))| {
                let dh = layout::display_height((*w, *h), page_width);
                let top = v.page_tops[*i];
                top + dh > off_y && top < off_y + viewport_h
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// 拷贝夹具到 temp 独立文件（Phase A 写回测试操作副本，不污染仓库夹具）。
    fn temp_pdf_copy(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join("vuick-pdf-tests");
        let _ = std::fs::create_dir_all(&dir);
        let dst = dir.join(format!(
            "{name}-{}-{}.pdf",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        test_util::copy_fixture_writable(&test_pdf_paths()[0], &dst).expect("拷贝夹具到 temp");
        dst
    }

    fn pdf_path_of() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试2.pdf")
    }

    /// [回归，纯数学不触 pdfium] Facing=连续自由滚动下，行中位 → 渲染窗 `paged_render_window`
    /// 必须覆盖全可见行（K177 演算）：视口顶落在行 0 中部、视口底落入行 1 →
    /// `first_visible_row` 返回 (0, 1)（两行都真可见），渲染窗按全可见行 ± 缓冲推出页区间
    /// (0, 2)——旧 `paged_visible_pages` 只按**首行 r0** 会漏行 1（自由滚动停在行中间时
    /// 下一行空白）。本测试锁「渲染窗覆盖全可见行」这一契约。
    ///
    /// 演算：Facing cols=2、3 页 A4 (793,1123)、视口 1500×700、h_gap=PAGED_GAP_X=1、
    /// v_gap=PAGED_GAP_Y=6、padding=20：
    ///   content_w=1460 → cap_w=(1460−1)/2=729.5；AR=793/1123≈0.70614 →
    ///   fit_w=700×0.70614≈494.3 → cell_w=min(729.5,494.3)=494.3、cell_h=494.3×(1123/793)=700
    ///   → row_top=[20, 726]（20+700+6）、row_page_start=[0,2,3]、total=20+700+6+700+20=1446。
    #[test]
    fn paged_mid_row_render_window_covers_visible_rows() {
        let l = crate::layout::paged_layout(
            &[(793.0, 1123.0); 3],
            1500.0,
            700.0,
            2,
            config::pdf::PAGED_GAP_X,
            config::pdf::PAGED_GAP_Y,
            20.0,
            false, // contain-fit（本测试锁渲染窗覆盖契约与手算几何，与宽度档无关）
        );
        assert_eq!(l.rows, 2, "Facing 3 页 → 2 行");
        assert!(
            (l.row_top[1] - 726.0).abs() < 0.5,
            "row_top[1]≈726，实测 {}",
            l.row_top[1]
        );
        assert!(
            (l.row_height(0) - 700.0).abs() < 0.5,
            "行高≈700，实测 {}",
            l.row_height(0)
        );
        // 视口顶贴行 0 顶下 45（自由滚动片段）、视口底（765）落进行 1（726..1426）。
        let scroll_y = -(20.0 + 45.0);
        let vis = l.first_visible_row(scroll_y, 700.0);
        assert_eq!(vis, Some((0, 1)), "行中自由滚动：两行都应真可见，got {vis:?}");
        // 旧 helper 只取首行 r0 页区间 → 漏行 1 页（2）＝旧渲染窗的下一行空白缺口。
        let old = crate::layout::paged_visible_pages(&l, scroll_y, 700.0, 3);
        assert_eq!(old, Some((0, 1)), "paged_visible_pages 只按 r0 返回，got {old:?}");
        // 新渲染窗 = 全可见行（r0..=r1）± 缓冲：r_lo=0、r_hi=1 →
        // 页 [row_page_start[0], row_page_start[2]−1] = (0, 2)（全部 3 页）。
        let win = crate::layout::paged_render_window(&l, scroll_y, 700.0, 3, 1);
        assert_eq!(win, Some((0, 2)), "新渲染窗应含全部 3 页，got {win:?}");
        // 行中停稳命中：内容 y=740（行 1 内）→ row_index_at_y=1（命中链已支持任意行中位）。
        assert_eq!(l.row_index_at_y(740.0), Some(1));
        // 缩放锚连续语义：zoom_rescroll_anchor_paged 在行中位（行 0 内 45/700）保持行内比例。
        let pl_old = crate::layout::paged_layout_scaled(&l, 1.0);
        let pl_new = crate::layout::paged_layout_scaled(&l, 2.0);
        let sy = 20.0 + 45.0;
        let sy_new = crate::layout::zoom_rescroll_anchor_paged(&pl_old, &pl_new, 0, 2.0, sy);
        let frac = (sy - pl_old.row_top[0]) / pl_old.row_height(0);
        let frac_new = (sy_new - pl_new.row_top[0]) / pl_new.row_height(0);
        assert!(
            (frac_new - frac).abs() < 1e-3,
            "缩放锚应保持行内比例 {frac}，got {frac_new}"
        );
    }

    /// 批G2-P1a **路径直开 vs 字节整读 探针**（`target/pdf测试长.pdf`：**中文路径**、242 页、
    /// 16MB image 型，同 `pdf_long_stage_timings` 语料）——子项 A「探针先行」的裁决证据：
    /// ① 中文路径 `load_pdf_from_file` 能否开、页数一致；② 第 0 页渲染等价（路径 vs 字节
    /// 逐字节）；③ 墙钟（open wall / 首帧，多轮交错中位）+ 结构性内存（字节整读在 doc
    /// 存活期驻留 `file_len` 字节 vs 路径直开 ≈0）。`--ignored` 手动跑，输出 `PROBE-PATH-OPEN`
    /// 行；硬断言只打在①/②（正确性），③打桩供主 agent 裁决。
    ///
    /// ```text
    /// cargo test -p pdf probe_path_open_vs_byte_cjk_long --release -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn probe_path_open_vs_byte_cjk_long() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        use std::time::Instant;
        let long = test_pdf_paths()[0]
            .parent()
            .expect("夹具父目录")
            .join("pdf测试长.pdf");
        if !long.exists() {
            eprintln!("SKIP-LONG: missing {}", long.display());
            return;
        }
        assert!(
            long.to_string_lossy().contains("测试"),
            "探针语料应为中文路径：{}",
            long.display()
        );
        let file_len = std::fs::metadata(&long).map(|m| m.len()).unwrap_or(0);
        eprintln!(
            "PROBE-PATH-OPEN fixture={} len={file_len}B ({:.1}MiB)",
            long.display(),
            file_len as f64 / 1048576.0
        );

        // ① 中文路径直开 + 页数一致
        let (wpath, dpath, dims_p) =
            PdfWorker::open_from_path(&long).expect("中文路径直开应成功");
        let bytes = std::fs::read(&long).expect("读字节应成功");
        // ⚠️ bytes 在全探针结束前保持存活（模拟生产 byte-vec 路径的整档驻留），供③内存对比。
        let (wball, dball, dims_b) = PdfWorker::open_and_dims(bytes).expect("字节打开应成功");
        assert_eq!(dims_p, dims_b, "路径直开与字节打开页尺寸序列应一致");
        assert_eq!(dims_p.len(), 242, "长档应 242 页，实际 {}", dims_p.len());
        eprintln!(
            "PROBE-PATH-OPEN ① pages path={} byte={} dims_equal",
            dims_p.len(),
            dims_b.len()
        );

        // ② 首屏渲染等价（第 0 页整页 @1.0；同窗两档并存、同引擎 → 逐字节一致）
        let rp = wpath
            .request_render(dpath, RenderRequest { page: 0, scale: 1.0 }, 0, 0)
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("路径档首封应成功")
            .expect("路径档渲染应为 Some");
        let rb = wball
            .request_render(dball, RenderRequest { page: 0, scale: 1.0 }, 0, 0)
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("字节档首封应成功")
            .expect("字节档渲染应为 Some");
        assert_eq!((rp.width, rp.height), (rb.width, rb.height), "两通道首屏几何应一致");
        assert_eq!(rp.bgra, rb.bgra, "路径与字节第 0 页渲染应逐字节一致");
        eprintln!(
            "PROBE-PATH-OPEN ② render0 {}x{} bgra_equal ({}B)",
            rp.width,
            rp.height,
            rp.bgra.len()
        );

        // ③ 墙钟：open wall（路径直开 vs 字节整读+打开）多轮交错中位；首帧 wall。
        //    首轮含 pdfium 绑定/缓存冷加载，弃；取第 2..4 轮中位。
        let mut path_ms = Vec::new();
        let mut byte_ms = Vec::new();
        let mut first_path = Vec::new();
        let mut first_byte = Vec::new();
        for i in 0..4 {
            let t = Instant::now();
            let (w, d, _) = PdfWorker::open_from_path(&long).expect("路径直开应成功");
            if i >= 1 {
                path_ms.push(t.elapsed().as_secs_f64() * 1e3);
            }
            let tf = Instant::now();
            let _ = w
                .request_render(d, RenderRequest { page: 0, scale: 1.0 }, 0, 0)
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("路径档渲染应成功");
            if i >= 1 {
                first_path.push(tf.elapsed().as_secs_f64() * 1e3);
            }
            w.close(d);

            let bs = std::fs::read(&long).expect("读字节应成功");
            let tb = Instant::now();
            let (w2, d2, _) = PdfWorker::open_and_dims(bs).expect("字节打开应成功");
            if i >= 1 {
                byte_ms.push(tb.elapsed().as_secs_f64() * 1e3);
            }
            let tf2 = Instant::now();
            let _ = w2
                .request_render(d2, RenderRequest { page: 0, scale: 1.0 }, 0, 0)
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("字节档渲染应成功");
            if i >= 1 {
                first_byte.push(tf2.elapsed().as_secs_f64() * 1e3);
            }
            w2.close(d2);
        }
        let med = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        let (path_open_med, byte_open_med) = (med(path_ms.clone()), med(byte_ms.clone()));
        let (first_path_med, first_byte_med) = (med(first_path.clone()), med(first_byte.clone()));
        eprintln!(
            "PROBE-PATH-OPEN ③ open_wall_med path={path_open_med:.2}ms byte={byte_open_med:.2}ms \
             | first_frame_med path={first_path_med:.2}ms byte={first_byte_med:.2}ms \
             | raw = path_open_ms={path_ms:?} byte_open_ms={byte_ms:?} first_path={first_path:?} first_byte={first_byte:?}"
        );
        // 内存（结构性，确定值）：字节路径 doc 存活期持有整档 Vec（file_len 字节）+ pdfium
        // source_byte_buffer 再引用同份 = ≈1× file_len 驻留；路径直开 = Rust File 惰性按需读块
        // （pdfium FPDF_LoadCustomDocument 回调），无整档缓冲驻留 ≈0。
        eprintln!(
            "PROBE-PATH-OPEN ③ mem_structural byte_retained={file_len}B ({:.1}MiB) vs path_retained=0B ({:.1}MiB saved)",
            file_len as f64 / 1048576.0,
            file_len as f64 / 1048576.0,
        );
        wpath.close(dpath);
        wball.close(dball);
    }
