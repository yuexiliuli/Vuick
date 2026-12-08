    use super::*;

    /// 回归：Ctrl+滚轮应放大/缩小页面（页列宽、整列高随之变化），普通滚轮不改变缩放。
    #[gpui::test]
    async fn pdf_ctrl_wheel_zooms_in_out(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{
            AppContext, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled,
        };
        use std::cell::RefCell;
        use std::rc::Rc;

        struct ZoomProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for ZoomProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div()
                    .id("zoom-pane")
                    .w(gpui::px(1200.))
                    .h_full()
                    .child(self.pdf.clone())
            }
        }

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            ZoomProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        for _ in 0..200 {
            cx.run_until_parked();
            let loaded = cx.update(|_w, cx| {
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 强制重绘 + 泵：测试平台假时钟不自动重绘 → 滚动容器在无 refresh 时保持未布局态
        // （bounds=0 → ensure_window 回退窗口默认 1920×1080）。显式 refresh 驱动容器布局到
        // 真实 1200×900（同 `pdf_resize_refits_page_width` 的 pump / `pdf_column_centers` 口径），
        // 使 contain-fit 基线按真实容器尺寸算（否则读回退值 764，非本测试意图的几何）。
        for _ in 0..10 {
            let _ = cx.update(|w, _| w.refresh());
            cx.run_until_parked();
        }
        let (w0, total0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_width(), v.total_height)
        });
        // **自适应宽度**（fit-width，默认）：宿主容器 1200×900（ZoomProbe w=1200、h_full）、
        // 页宽基线 = 内容宽 = 1200−2×20 = 1160（页列铺满内容宽，不再高度限幅）。
        // 回退 contain-fit（整页入屏、高度优先）由 `VUICK_PDF_FIT_WIDTH=0` / 用户偏好承载。
        assert!(
            (w0 - (1200.0 - 2.0 * config::pdf::PAGE_PAD_X)).abs() < 2.0,
            "初始页宽应铺满内容宽（容器−2pad = 1160）：{w0}"
        );
        // 先滚到第 5 页，留出纵向滚动余量；布局稳定后记录滚动偏移作为缩放锚点
        cx.update(|_w, cx| {
            let pdf = holder.borrow().as_ref().unwrap().clone();
            pdf.update(cx, |v, cx| {
                v.scroll_to_page(5);
                cx.notify();
            });
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let off0 = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).scroll.offset()
        });
        assert!(
            off0.y.as_f32() < 0.0,
            "滚到第 5 页后应向下偏移（负值）：{off0:?}"
        );
        // Z1：记录缩放前 layout（锚点公式需旧/新 tops 对账；dims 全文档不变）。
        let (tops0, dims0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_tops.clone(), v.dims.clone())
        });

        let wheel = |control: bool, delta_y: f32| gpui::ScrollWheelEvent {
            // 左缘沟槽（x=10 < column_left≥20）：本 Z1「顶锚不滚」语义测试不喂鼠标焦点
            // （命中页会变鼠标锚；鼠标锚语义由 `zoom_mouse_anchor_*` 独立覆盖）。
            position: gpui::point(gpui::px(10.), gpui::px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        };

        // Ctrl+向上滚（y>0）→ 放大
        cx.simulate_event(wheel(true, 240.0));
        for _ in 0..4 {
            cx.run_until_parked();
        }
        let (w1, z1, total1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_width(), v.zoom, v.total_height)
        });
        assert!(w1 > w0, "Ctrl+向上滚应放大：{w0} → {w1}");
        assert!(z1 > 1.0, "zoom 应 >1：{z1}");
        assert!(total1 > total0, "整列高应随缩放增大：{total0} → {total1}");
        // Ctrl 滚轮**不应滚动**：滚动偏移按 Z1 锚点公式锚定——锚点页 K 的页顶按新布局
        // 换算 + 页内相对位移同比，常量区（PAGE_PAD_Y/PAGE_GAP）不被 ×ratio 放大（旧
        // 「整段 ×ratio」在深页每档漂移 (ratio−1)(PAD+K·GAP)，正是行上下跳动源）。
        let (off1, tops1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.scroll.offset(), v.page_tops.clone())
        });
        let sy0 = -off0.y.as_f32();
        let ratio = w1 / w0;
        let k = layout::first_visible_page(&dims0, &tops0, w0, sy0);
        let exp_y1 = -(tops1[k] + (sy0 - tops0[k]) * ratio);
        let exp_x1 = off0.x.as_f32() * ratio;
        assert!(
            (off1.y.as_f32() - exp_y1).abs() < 1.0 && (off1.x.as_f32() - exp_x1).abs() < 1.0,
            "Ctrl 放大不应产生额外滚动：锚定 y={exp_y1:.1} 实际 y={:.1}（K={k}，x 锚={exp_x1:.1} 实际 x={:.1}）",
            off1.y.as_f32(),
            off1.x.as_f32()
        );

        // 普通滚轮（无 Ctrl）→ 缩放不变，且照常滚动
        let z_before = z1;
        let off_before_plain = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).scroll.offset()
        });
        cx.simulate_event(wheel(false, 240.0));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (z2, off2) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.zoom, v.scroll.offset())
        });
        assert!((z2 - z_before).abs() < 1e-4, "普通滚轮不应改变缩放：{z_before}→{z2}");
        assert!(
            off2.y.as_f32() != off_before_plain.y.as_f32(),
            "普通滚轮应照常滚动（偏移发生变化）"
        );

        // Ctrl+向下滚（y<0）→ 缩小：锚定基准 = 当前（普通滚轮已滚动后）的偏移
        let tops_before_out =
            cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_tops.clone());
        cx.simulate_event(wheel(true, -240.0));
        for _ in 0..4 {
            cx.run_until_parked();
        }
        let (w3, z3, off3, tops3) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.page_width(),
                v.zoom,
                v.scroll.offset(),
                v.page_tops.clone(),
            )
        });
        assert!(w3 < w1, "Ctrl+向下滚应缩小：{w1} → {w3}");
        assert!(z3 < z1, "zoom 应变小：{z1} → {z3}");
        let sy0b = -off2.y.as_f32();
        let ratio_b = w3 / w1;
        let k2 = layout::first_visible_page(&dims0, &tops_before_out, w1, sy0b);
        let exp_y3 = -(tops3[k2] + (sy0b - tops_before_out[k2]) * ratio_b);
        let exp_x3 = off2.x.as_f32() * ratio_b;
        assert!(
            (off3.y.as_f32() - exp_y3).abs() < 1.0 && (off3.x.as_f32() - exp_x3).abs() < 1.0,
            "Ctrl 缩小也不应滚动：锚定 y={exp_y3:.1} 实际 y={:.1}（K={k2}）",
            off3.y.as_f32()
        );
    }

    /// 回归（A 超宽平移）：**左键拖拽区分「超宽平移 / 适配宽选中」**。
    /// - 阶段 1（适配宽，未横向溢出）：真实拖选命中文本 → 选中并弹卡（既有路径未破坏），
    ///   `panning` 必须为 false；
    /// - 阶段 2（Ctrl+滚轮放大 ×2 → 横向溢出）：左键按下即进入平移、拖拽左移、松手结束，
    ///   断言 `scroll.offset().x` 变负（页面左移）且不弹选中菜单。
    #[gpui::test]
    async fn pdf_overflow_pan_while_fit_selects(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;

        struct ZoomProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for ZoomProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div()
                    .id("zoom-pane")
                    .w(gpui::px(1200.))
                    .h_full()
                    .child(self.pdf.clone())
            }
        }

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            ZoomProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        for _ in 0..200 {
            cx.run_until_parked();
            let loaded = cx.update(|_w, cx| {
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 强制重绘 + 泵（同 pdf_ctrl_wheel_zooms_in_out）：驱动滚动容器布局到真实 1200×900，
        // 使整页入屏基线按真实容器尺寸（min(1160, 900×0.7071≈636.4)=636.4）计算。
        for _ in 0..10 {
            let _ = cx.update(|w, _| w.refresh());
            cx.run_until_parked();
        }

        // ---- 阶段 1（适配宽）：真实拖选命中文本 → 选中 + 弹卡，panning 必须为 false ----
        // 同步预热文本层（`load_text_for_test` 阻塞等 worker），再扫字符盒定位**视口内**
        // 一段可拖字符（k..k+3）的窗口坐标（此时文档在顶部，offset.y=0，前几页可见；
        // 同 shell `first_char_range_points` 姿势）。
        let ((_page, _k), (p1, p3)) = cx.update(|window, cx| {
            let pv = holder.borrow().as_ref().unwrap().clone();
            let mut found: Option<(
                (usize, usize),
                (gpui::Point<gpui::Pixels>, gpui::Point<gpui::Pixels>),
            )> = None;
            for page in 0..12usize {
                pv.update(cx, |v, _| {
                    v.load_text_for_test(page);
                });
                for k in 0..800usize {
                    if let (Some(p), Some(q)) = (
                        pv.read(cx).char_window_pos(window, page, k),
                        pv.read(cx).char_window_pos(window, page, k + 3),
                    ) {
                        if p.y >= gpui::px(0.)
                            && p.y <= gpui::px(900.)
                            && q.y >= gpui::px(0.)
                            && q.y <= gpui::px(900.)
                        {
                            found = Some(((page, k), (p, q)));
                            break;
                        }
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            found.expect("视口内（文档顶部）应存在可用字符盒（文本层未缓存？）")
        });
        // 真实拖选：按下 p1 → 拖到 p3 → 松手（与 shell b1 同姿势）
        let mods = gpui::Modifiers::default();
        cx.simulate_mouse_move(p1, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_down(p1, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_move(p3, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_up(p3, gpui::MouseButton::Left, mods);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (panning_fit, sel_card_fit) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.panning, v.sel_card.is_some())
        });
        assert!(!panning_fit, "适配宽下拖选不应进入平移：panning={panning_fit}");
        assert!(sel_card_fit, "适配宽下真实拖选应弹选中卡（既有路径未被破坏）");

        // ---- 阶段 2（放大 ×2 → 横向溢出）：左键拖拽 = 平移，无选中/无菜单 ----
        // 先滚到第 5 页，留出纵向滚动余量（同 pdf_ctrl_wheel_zooms_in_out）。
        cx.update(|_w, cx| {
            let pdf = holder.borrow().as_ref().unwrap().clone();
            pdf.update(cx, |v, cx| {
                v.scroll_to_page(5);
                cx.notify();
            });
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let wheel = |control: bool, delta_y: f32| gpui::ScrollWheelEvent {
            // 左缘沟槽（x=10 < column_left≥20）：本 Z1「顶锚不滚」语义测试不喂鼠标焦点
            // （命中页会变鼠标锚；鼠标锚语义由 `zoom_mouse_anchor_*` 独立覆盖）。
            position: gpui::point(gpui::px(10.), gpui::px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        };
        // 6 档（×1.12^6 ≈ 1.974，K177）：连续基线已整页入屏 base_w≈636.4（Pod 容器 1200），
        // 需放大到 636.4×1.974 ≈ 1256 > 1200 容器宽才横向溢出（旧满宽 1160 仅 2 档即溢出）。
        for _ in 0..6 {
            cx.simulate_event(wheel(true, 240.0));
            for _ in 0..4 {
                cx.run_until_parked();
            }
        }
        let (overflow, off_before) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.scroll.max_offset().x.as_f32() > 1.0, v.scroll.offset())
        });
        assert!(overflow, "Ctrl+滚轮放大 6 档后应横向溢出");

        // 在页内按下 → 进入平移 → **向左拖 120px** → 松手。「跟手」语义：页面随光标移动，
        // 左缘（offset.x=0）时向右拖无内容可露（precise clamp 到 0），向左拖即露出被截断
        // 的右侧 → offset.x 更负（scroll 偏移量程 [-max, 0]，见 gpui div.rs clamp）。
        let press = gpui::point(gpui::px(600.), gpui::px(450.));
        let released = gpui::point(gpui::px(600. - 120.), gpui::px(450.));
        cx.simulate_mouse_down(press, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_move(released, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_up(released, gpui::MouseButton::Left, mods);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (off_after, panning_after, sel_card_after) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.scroll.offset(), v.panning, v.sel_card.is_some())
        });
        assert!(!panning_after, "平移松手后应退出 panning");
        assert!(
            off_after.x.as_f32() < off_before.x.as_f32(),
            "放大超宽后左键拖拽应向左平移（offset.x 更负）：{} → {}",
            off_before.x.as_f32(),
            off_after.x.as_f32()
        );
        assert!(!sel_card_after, "平移路径不应弹选中菜单");
    }

    /// 回归：**窗口拉宽/拉窄 → 页面自适应**。页宽基线 = 容器宽 − 两侧页边距，随
    /// `simulate_resize` 变化自动重排；缩放倍率 `zoom` 保持不变（页面等比缩放）。
    #[gpui::test]
    async fn pdf_resize_refits_page_width(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let (_root, holder, cx) = crate::pdf::test_support::open_pdf_and_settle(
            cx,
            "pdf测试.pdf",
            gpui::size(gpui::px(1500.), gpui::px(900.)),
        );
        for _ in 0..4 {
            cx.run_until_parked();
        }
        let pad = config::pdf::PAGE_PAD_X;
        // 「强制重绘 + 泵」：真机里窗口 resize 必触发重绘 → `ensure_window` 每帧按最新
        // 容器宽重算基线；测试平台的假时钟不会自带重绘，需显式 refresh 驱动同一路径。
        let pump = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                // 窗口本体重绘（非 app.refresh_windows）：确保 foreground 帧被调度后泵掉
                let _ = cx.update(|w, _| w.refresh());
                cx.run_until_parked();
            }
        };
        let read = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.page_width(),
                    v.zoom,
                    v.total_height,
                    f32::from(v.scroll.bounds().size.width),
                )
            })
        };

        // ① 宽窗 1500×900：**自适应宽度**（fit-width，默认）——页宽 = 内容宽 =
        //   容器−2·pad = 1460（页列铺满内容宽，整列随窗口宽度缩放；zoom 保持 1.0）。
        //   回退 contain-fit（整页入屏、高度优先）由 `VUICK_PDF_FIT_WIDTH=0` / 用户偏好承载。
        pump(cx);
        let (w_wide, z0, total_wide, container_wide) = read(cx);
        assert!(
            (w_wide - (container_wide - 2.0 * pad)).abs() < 2.0,
            "宽窗应铺满内容宽（容器−2pad）：期望 {}，实际={w_wide}",
            container_wide - 2.0 * pad
        );
        assert!(w_wide > 200.0, "页宽应明显非零：{w_wide}");
        assert!((z0 - 1.0).abs() < 1e-4, "起始 zoom 应保持 1.0：{z0}");

        // ② 拉窄窗口 900×700 → 页宽 = 容器−2·pad = 860（zoom 倍率不变，整列高随宽度缩小）。
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        pump(cx);
        let (w_narrow, z1, total_narrow, container_narrow) = read(cx);
        assert!(
            container_narrow < container_wide,
            "容器应变窄：{container_wide} → {container_narrow}"
        );
        assert!(
            (w_narrow - (container_narrow - 2.0 * pad)).abs() < 2.0,
            "窄窗应铺满内容宽（容器−2pad）：期望 {}，实际={w_narrow}",
            container_narrow - 2.0 * pad
        );
        assert!(w_narrow < w_wide, "页宽应变小：{w_wide} → {w_narrow}");
        assert!((z1 - z0).abs() < 1e-4, "resize 不应改 zoom 倍率：{z0}→{z1}");
        assert!(
            total_narrow < total_wide * 0.99,
            "页宽收窄后整列高应随之减小：{total_wide} → {total_narrow}"
        );

        // ③ 拉回宽窗 1500×900 → 页宽弹回内容宽（zoom 仍保持）。
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        pump(cx);
        let (w_back, z2, _, container_back) = read(cx);
        assert!(
            (w_back - (container_back - 2.0 * pad)).abs() < 2.0,
            "拉回宽窗应恢复内容宽（容器−2pad）：实际={w_back}"
        );
        assert!(w_back > w_narrow, "拉宽后页宽应更大：{w_narrow} → {w_back}");
        assert!((z2 - z0).abs() < 1e-4, "全程不应改 zoom 倍率：{z0}→{z2}");
    }

    // ---- fit-width 判别测试（R4，2026-11-30）：K201「撤掉本修复=红」----

    /// 测试守卫：强制 fit-width **回退 contain**（等价 `VUICK_PDF_FIT_WIDTH=0`），Drop 复位
    /// （`--test-threads=1` 串行下进程级覆写槽安全；panic 时守卫 Drop 仍复位，防污染后续）。
    struct FitWidthContainGuard;
    impl FitWidthContainGuard {
        fn new() -> Self {
            crate::pdf::view::set_fit_width_for_test(-1);
            Self
        }
    }
    impl Drop for FitWidthContainGuard {
        fn drop(&mut self) {
            crate::pdf::view::set_fit_width_for_test(0);
        }
    }

    /// R4 判别：**默认（fit-width）打开铺满内容宽**——1500×900 开 pdf测试.pdf →
    /// `page_width() == 容器内容宽（≈1460，非 contain 的 636）`（视觉铺满窗口内容宽）。
    /// 撤掉 fit-width（改回 contain `min(内容宽, 视口高×min_ar)`）= 红。
    #[gpui::test]
    async fn fit_width_open_matches_content_width(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let (_root, holder, cx) = crate::pdf::test_support::open_pdf_and_settle(
            cx,
            "pdf测试.pdf",
            gpui::size(gpui::px(1500.), gpui::px(900.)),
        );
        let pump = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let _ = cx.update(|w, _| w.refresh());
                cx.run_until_parked();
            }
        };
        pump(cx);
        let (pw, container) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_width(), f32::from(v.scroll.bounds().size.width))
        });
        let pad = config::pdf::PAGE_PAD_X;
        assert!(
            (pw - (container - 2.0 * pad)).abs() < 2.0,
            "fit-width 应铺满内容宽（容器−2pad = {}），实况 {pw}（contain 会是 636）",
            container - 2.0 * pad
        );
        assert!(pw > 1000.0, "页宽应明显宽于 contain 的 636：{pw}");
    }

    /// R4 判别：**resize 保持当前页 + 页内相对进度**（R2 重锚）——滚到第 5 页中途 → 窗口
    /// 1500×900 → 900×700 → `first_visible_page == 5` 且 `(sy−top)/disp_h` 页内比例保持。
    /// 撤掉 R2 重锚（refit 不搬 scroll）= 红（页会跳位/比例漂移）。
    #[gpui::test]
    async fn fit_width_resize_keeps_page_and_inpage_frac(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let (_root, holder, cx) = crate::pdf::test_support::open_pdf_and_settle(
            cx,
            "pdf测试.pdf",
            gpui::size(gpui::px(1500.), gpui::px(900.)),
        );
        let pump = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let _ = cx.update(|w, _| w.refresh());
                cx.run_until_parked();
            }
        };
        pump(cx);
        // 锚到第 5 页（index 4）顶，再下移到页内 ~40%（构造页内相对进度）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(4);
                cx.notify();
            });
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let top = v.page_tops[4];
                let disp_h = layout::display_height(v.dims[4], v.page_width());
                v.scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(-(top + 0.4 * disp_h))));
            });
        });
        pump(cx);
        // 记录旧几何（tops_old / 页宽 / 页内比例）。
        let (pw_old, tops_old, sy_old, frac_old) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y);
            let disp_h = layout::display_height(v.dims[4], v.page_width());
            let frac = (sy - v.page_tops[4]) / disp_h;
            (v.page_width(), v.page_tops.clone(), sy, frac)
        });
        assert!(
            (frac_old - 0.4).abs() < 0.02,
            "前提：页内比例应 ≈0.4，实况 {frac_old:.3}"
        );
        // resize → refit → R2 重锚。
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        pump(cx);
        let (page, frac_new, pw_new, container) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            // 锚点页 K = 旧布局下 sy_old 的 first_visible_page（应 = 4）。
            let k = layout::first_visible_page(&v.dims, &tops_old, pw_old, sy_old);
            let sy = f32::from(-v.scroll.offset().y);
            let disp_h = layout::display_height(v.dims[k], v.page_width());
            let frac = (sy - v.page_tops[k]) / disp_h;
            (
                k,
                frac,
                v.page_width(),
                f32::from(v.scroll.bounds().size.width),
            )
        });
        assert_eq!(page, 4, "resize 后锚点页应保持第 5 页（index 4），实况 {page}");
        assert!(
            (frac_new - frac_old).abs() < 0.02,
            "resize 后页内比例应保持（{frac_old:.3} → {frac_new:.3}）"
        );
        assert!(
            (pw_new - (container - 2.0 * config::pdf::PAGE_PAD_X)).abs() < 2.0,
            "resize 后应仍 fit-width（窄窗内容宽）：{pw_new} vs {container}"
        );
    }

    /// R4 判别：**env 回退 `VUICK_PDF_FIT_WIDTH=0` → contain-fit**——打开 1500×900 →
    /// `page_width ≈ 636`（含最高限幅，非 fit 的 1460），且分支命中计数证明真走了 contain
    /// 分支（CONTAIN_REFIT_HITS 增、FIT_WIDTH_REFIT_HITS 不增）——防 env 门失效假绿（K215）。
    #[gpui::test]
    async fn fit_width_env_disabled_uses_contain(cx: &mut gpui::TestAppContext) {
        let _fw = FitWidthContainGuard::new();
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试.pdf");

        struct FitProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for FitProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let hit_fit_before = crate::pdf::view::FIT_WIDTH_REFIT_HITS
            .load(std::sync::atomic::Ordering::Relaxed);
        let hit_contain_before = crate::pdf::view::CONTAIN_REFIT_HITS
            .load(std::sync::atomic::Ordering::Relaxed);

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            FitProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        for _ in 0..200 {
            cx.run_until_parked();
            let loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        let pump = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let _ = cx.update(|w, _| w.refresh());
                cx.run_until_parked();
            }
        };
        pump(cx);
        let (pw, container) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_width(), f32::from(v.scroll.bounds().size.width))
        });
        // contain 口径：min(内容宽, 视口高×doc_min_ar)。
        let doc_ar = 595.28_f32 / 841.89; // pdf测试.pdf A4 ≈ 0.7071
        let contain_w = (container - 2.0 * config::pdf::PAGE_PAD_X).min(900.0 * doc_ar);
        assert!(
            (pw - contain_w).abs() < 2.0,
            "env 回退应 contain-fit（≈636）：期望 {}，实况 {pw}（fit 会是 {:.0}）",
            contain_w,
            container - 2.0 * config::pdf::PAGE_PAD_X
        );
        let hit_fit_after = crate::pdf::view::FIT_WIDTH_REFIT_HITS
            .load(std::sync::atomic::Ordering::Relaxed);
        let hit_contain_after = crate::pdf::view::CONTAIN_REFIT_HITS
            .load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            hit_contain_after > hit_contain_before,
            "contain 分支应真被走到（计数 {hit_contain_before} → {hit_contain_after}）"
        );
        assert_eq!(
            hit_fit_after, hit_fit_before,
            "fit 分支计数不应增长（防 env 门失效假绿）：{hit_fit_before} → {hit_fit_after}"
        );
    }

    /// 瓦片管线端到端（视口驱动）：打开 pdf测试.pdf 后，视口覆盖的首页应经
    /// 「调度 → pdfium worker 栅格化 → 主线程收集」产出**非空瓦片缓存**；页槽
    /// `tile_scale` 与当前显示密度一致；且可视区只驻留少量瓦片（内存按视口封顶）。
    #[gpui::test]
    async fn tiles_fill_viewport_on_visible_pages(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let (_root, holder, cx) = crate::pdf::test_support::open_pdf_and_settle(
            cx,
            "pdf测试.pdf",
            gpui::size(gpui::px(1500.), gpui::px(900.)),
        );
        // 无任何输入/显式 refresh：只用 advance_clock 推进虚拟时钟驱动 16ms 自刷新泵 +
        // 少量真实等待给 pdfium worker（真实 app 是真实时钟，帧天然持续）。
        // 验证完整链路：负载完成 → refresh → 布局就位 → 调度瓦片/封面 + 邻居封面预取 →
        // worker 回传 → 收集入槽（此前"负载完成 notify 空操作 + 首帧 bounds=0"导致永不调度）。
        let mut got_content = false;
        for _ in 0..800 {
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
            let (c0, c1) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let content0 = v.slots.first().map(|s| {
                    s.cover.is_some() || !s.tiles.is_empty() // 封面或瓦片皆可（封面到位即回收瓦片）
                });
                (
                    content0.unwrap_or(false),
                    v.slots.get(1).map(|s| s.cover.is_some()).unwrap_or(false),
                )
            });
            if c0 && c1 {
                got_content = true;
                break;
            }
        }
        // 再泵几帧让泵停表（避免遗留在途任务）
        for _ in 0..10 {
            cx.run_until_parked();
        }
        let (pages, page0_tiles, page0_scale, page0_cover, page1_cover) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let page0 = v.slots.first();
            let page1 = v.slots.get(1);
            (
                v.page_count(),
                page0.map(|s| s.tiles.len()).unwrap_or(0),
                page0.map(|s| s.tile_scale).unwrap_or(0.0),
                page0.map(|s| s.cover.is_some()).unwrap_or(false),
                page1.map(|s| s.cover.is_some()).unwrap_or(false),
            )
        });
        assert!(pages >= 1, "应载入至少 1 页");
        assert!(
            got_content && (page0_cover || page0_tiles >= 1),
            "视口覆盖的首页应渲染到位（整页锐化封面 或 瓦片，实际 cover={page0_cover} tiles={page0_tiles}）"
        );
        assert!(
            page0_cover,
            "首屏应先有整页锐化封面（一渲铺满，消除瓦片逐片渲染前的模糊）"
        );
        assert!(
            page1_cover,
            "空闲期应预取滚动方向邻居页的封面（滚到下一页立即澄清）"
        );
        assert!(
            page0_tiles == 0 || (page0_scale > 0.5 && page0_scale.is_finite()),
            "有驻留瓦片时首页瓦片密度应与显示一致：tiles={page0_tiles} scale={page0_scale}"
        );
        assert!(
            page0_tiles <= 16,
            "可视区只应驻留少量瓦片（{page0_tiles} > 16 说明过度栅格化）"
        );

        // 回归：沉降后必须收尾——在途清空、自刷新泵停止。若封面候选把 margin 页也纳入
        // 导致「收集→淘汰→重请求」换页风暴，此处 pending_c 永不清零、泵永不停（worker
        // 被封面重渲占满 → 滚动变慢、模糊变多）。
        for _ in 0..40 {
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (pending_t, pending_c, pump_running) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.len(),
                v.pending_cover.len(),
                v.tile_pump_running,
            )
        });
        assert!(
            pending_t == 0 && pending_c == 0,
            "沉降后无在途工作（换页风暴检测）：pending_t={pending_t} pending_c={pending_c}"
        );
        assert!(
            !pump_running,
            "沉降后自刷新泵应停止：pump={pump_running}"
        );

        // 回归：来回滚动多次、累积覆盖大量页后，封面不得累积（窗外封面逐帧回收）——
        // 旧实现按“页数上限淘汰”会让滚动越过的页面积攒封面，最终把当前窗口边缘的邻居
        // 页淘汰并反复重请求 → 换页风暴（worker 被封面重渲占满、滚动变慢变糊）。
        for target in [30usize, 10, 50, 20] {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, cx| {
                        v.scroll_to_page(target);
                        cx.notify();
                    });
            });
            for _ in 0..200 {
                cx.executor().advance_clock(std::time::Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(5));
                let done = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && !v.tile_pump_running
                });
                if done {
                    break;
                }
            }
            let (pending_t, pending_c, covers_held) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let held = v
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.cover.is_some())
                    .count();
                (v.pending_tiles.len(), v.pending_cover.len(), held)
            });
            assert!(
                pending_t == 0 && pending_c == 0,
                "第 {target} 页沉降后无在途工作：t={pending_t} c={pending_c}"
            );
            assert!(
                covers_held <= 5,
                "第 {target} 页停稳后封面驻留有界（F2 起窗口=可见页+方向预取 1，上限更小；{covers_held} > 5 = 封面在累积）"
            );
        }
    }
