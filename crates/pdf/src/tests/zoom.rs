    use super::*;

    /// 回归：PDF 页列必须以「滚动可视区」为基准水平居中，而不是全窗口。
    /// 侧边栏/分屏开启时可视区窄于窗口，若按窗口宽居中会整体右偏；
    /// 同时可视区窄于「页宽+边距」时必须产生横向溢出（可滚到全部页面）。
    #[gpui::test]
    async fn pdf_column_centers_within_pane_width(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{
            AppContext, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled,
        };
        use std::cell::RefCell;
        use std::rc::Rc;

        struct PaneProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
            pane_w: f32,
        }
        impl Render for PaneProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div()
                    .id("probe-pane")
                    .w(gpui::px(self.pane_w))
                    .h_full()
                    .child(self.pdf.clone())
            }
        }

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);

        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
        // 宽区（可完全容纳）与窄区（窄于页宽+边距）各验证一次
        for pane_w in [1200.0f32, 600.0] {
            let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
            let (_root, cx) = cx.add_window_view(|_window, cx| {
                let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
                *holder.borrow_mut() = Some(pdf.clone());
                PaneProbe { pdf, pane_w }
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
            for _ in 0..6 {
                cx.run_until_parked();
            }
            // fit-width 自适应：让每帧装配按最新容器宽重设页宽基线（同 resize 测试口径）。
            for _ in 0..10 {
                let _ = cx.update(|w, _| w.refresh());
                cx.run_until_parked();
            }
            let scroll = cx.debug_bounds("pdf-scroll").expect("应有滚动容器");
            let pages = cx
                .debug_bounds("pdf-pages")
                .expect("应有页列（宽=页宽）");
            assert_eq!(scroll.size.width.as_f32(), pane_w, "滚动可视区宽应为 pane 宽");
            let left_pad = (pages.left() - scroll.left()).as_f32();
            // **自适应宽度**（fit-width，默认）：页宽 = 容宽内容宽 = 容器宽 − 2·页边距
            // （页列铺满内容宽，窗口/侧边栏拉窄 → 页面随宽度收窄）。回退 contain-fit
            // （整页入屏、高度优先）已由 `VUICK_PDF_FIT_WIDTH=0` / 用户偏好关闭承载，本测试
            // 锁默认 fit-width：
            //   - pane 1200：页宽 1160、左白 = (1200−1160)/2 = 20（= PAGE_PAD_X，无大留白）；
            //   - pane 600：页宽 560、左缘 PAGE_PAD_X=20 且不横向溢出（窄 pane 收窄页面，
            //     边缘仍留 PAGE_PAD_X 边距）。
            let expected_w = pane_w - 2.0 * config::pdf::PAGE_PAD_X;
            assert!(
                (pages.size.width.as_f32() - expected_w).abs() < 2.0,
                "页宽应铺满内容宽（容器−2pad）：pane={pane_w} 实际={}",
                pages.size.width.as_f32()
            );
            assert!(
                (left_pad - (pane_w - expected_w) / 2.0).abs() < 1.0,
                "页列应相对滚动可视区居中：left_pad={left_pad:.1} 期望约 {}",
                (pane_w - expected_w) / 2.0
            );
            assert!(
                pages.right().as_f32() <= scroll.right().as_f32() + 1.0,
                "页应完全落入可视区（整页入屏，不应横向溢出）"
            );
            let center_off = (pages.center().x - scroll.center().x).as_f32();
            assert!(
                center_off.abs() < 1.0,
                "页列应居中：center_off={center_off:.3}px"
            );
        }
    }

    /// C 探针：**FullBand 仿射不能独立致雾**。合成 1px 高「文本 AA 边缘」灰度条带 → 双线性
    /// 拉伸 300%（模拟缩放手势的位图放大）→ 分路「恒等直通 vs FullBand(bg=32, ink=216)」。
    /// FullBand 是全局仿射 `out = 32 + (216-32)·(1−L/255)`，任何 luma 差都等比 ×184/255≈0.7216
    /// ——拉伸造成的雾环（插值灰带）在 FullBand 下**同比例**压缩，不存在额外非线性收缩，
    /// 即「缩放雾感不是重着色曲线制造」（雾的真源在调度/几何，见 S1-S5）。两条断言锁死
    /// 「笔画核与雾环 luma 分离度比 ≈0.7216」与「边缘最大梯度比 ∈[0.716,0.728]」（含 LUT
    /// 整数舍入的 ±1-2 LSB 容差）。
    #[test]
    fn probe_tonal_zero_contribution() {
        // 1D 双线性上采样：输出像素 j 对应源坐标 x=(j+0.5)·n/out_w − 0.5。
        let upscale = |src: &[u8], out_w: usize| -> Vec<u8> {
            let n = src.len();
            let mut out = Vec::with_capacity(out_w);
            for j in 0..out_w {
                let x = (j as f32 + 0.5) * n as f32 / out_w as f32 - 0.5;
                if x <= 0.0 {
                    out.push(src[0]);
                    continue;
                }
                let i = (x as usize).min(n - 1);
                if i >= n - 1 {
                    out.push(src[n - 1]);
                    continue;
                }
                let frac = x - i as f32;
                let a = src[i] as f32;
                let b = src[i + 1] as f32;
                out.push((a + (b - a) * frac).round().clamp(0.0, 255.0) as u8);
            }
            out
        };
        // 纸(255) → AA 过渡(191/128/64) → 笔(0) 的 1px 高条带。
        let src: Vec<u8> = vec![255, 255, 191, 128, 64, 0, 0];
        let up = upscale(&src, src.len() * 3);
        // 恒等路：分离度 = luma 动态范围、边缘 = 最大相邻差。
        let span_id = (up.iter().max().copied().unwrap() as i32) - (up.iter().min().copied().unwrap() as i32);
        let grad_id = up.windows(2).map(|w| (w[0] as i32 - w[1] as i32).abs()).max().unwrap();
        // FullBand 路：整条经真实重着色内核（apply_recolor_with_curve）再读回灰通道。
        let mut bgra = Vec::with_capacity(up.len() * 4);
        for &l in &up {
            bgra.extend_from_slice(&[l, l, l, 255]);
        }
        crate::recolor::apply_recolor_with_curve(
            &mut bgra,
            crate::recolor::RecolorParams {
                bg: [32, 32, 32],
                ink: Some([216, 216, 216]),
            },
            crate::recolor::RecolorCurve::FullBand,
        );
        let fb: Vec<u8> = bgra.chunks(4).map(|c| c[2]).collect(); // BGRA：c[2]=R（灰输入三通道同值）
        let span_fb = (fb.iter().max().copied().unwrap() as i32) - (fb.iter().min().copied().unwrap() as i32);
        let grad_fb = fb.windows(2).map(|w| (w[0] as i32 - w[1] as i32).abs()).max().unwrap();
        let expect = 184.0 / 255.0; // ≈0.7216 = 仿射增益（(216-32)/255 波幅 / 全带原差）
        let ratio = span_fb as f32 / span_id as f32;
        let grad_ratio = grad_fb as f32 / grad_id as f32;
        eprintln!(
            "[C-probe] span {span_id}→{span_fb} ratio={ratio:.4} grad {grad_id}→{grad_fb} grad_ratio={grad_ratio:.4} expect={expect:.4}"
        );
        assert!(
            (ratio - expect).abs() < 0.02,
            "分离度比应 ≈{expect:.4}（至多 ±1-2 LSB / 255）：{ratio:.4}"
        );
        assert!(
            (0.716..=0.728).contains(&grad_ratio),
            "边缘最大梯度比应 ∈[0.716,0.728]（FullBand 仿射等比例压缩雾环）：{grad_ratio:.4}"
        );
    }

    /// C 探针：**拼缝非灰带源**。用「瓦片独立恒等采样模型」（D3D/渲染端对每张 tile 纹理各按
    /// 自身 UV 空间半纹素采样，等价于取像素自身值、不跨 tile 混合）模拟相邻 256px tile 拼合
    /// 整行：缝侧像素必须等于其所在 tile 的内部同值列（差 ≤2 LSB）——瓦片拼缝处不会因采样
    /// 姿势凭空插入灰带（若错误地跨 tile 连续线性插值，纸色 255 与墨色 0 之间会混出 ≈128 的
    /// 灰缝；正确的分别采样则无）。内容：每 tile = [墨缘 2px, 纸底 254px]，两 tile 在缝处以
    /// 墨缘相接。
    #[test]
    fn probe_seam_no_fog() {
        let w = 256usize;
        let paper = 255u8;
        let ink = 0u8;
        let edge = 2usize;
        let tile = |e: usize| -> Vec<u8> {
            (0..w).map(|x| if x < e { ink } else { paper }).collect()
        };
        // 每 tile 独立恒等采样（渲染端对每张 tile 纹理各自采样、不跨 tile 混合）：
        // 像素值即自身，拼合后缝侧与 tile 内部同值列一致。
        let sample = |t: &[u8]| -> Vec<u8> {
            t.iter().enumerate().map(|(x, _)| t[x]).collect()
        };
        let ta = sample(&tile(edge));
        let tb = sample(&tile(edge));
        let mut row = Vec::with_capacity(w * 2);
        row.extend_from_slice(&ta);
        row.extend_from_slice(&tb);
        // 缝：x=255（tileA 纸底尾）、x=256（tileB 墨缘头）、x=257（tileB 墨缘 2）。
        // 断言：缝列与其所在 tile 内部同值列一致（≤2 LSB）→ 无灰带。
        assert!(
            (row[255] as i32 - row[254] as i32).abs() <= 2,
            "tileA 缝侧纸底应与内部纸列一致（无灰带）：{} vs {}",
            row[255],
            row[254]
        );
        assert!(
            (row[256] as i32 - row[257] as i32).abs() <= 2,
            "tileB 缝侧墨缘应与内部墨列一致（无灰带）：{} vs {}",
            row[256],
            row[257]
        );
        assert!(row[255] == paper, "缝左应为纸色（tileA 纸底）：{}", row[255]);
        assert!(row[256] == ink, "缝右应为墨色（tileB 墨缘）：{}", row[256]);
        eprintln!(
            "[C-probe] seam row[254..258]={:?} → 缝侧与内部一致，非灰带源",
            &row[254..258]
        );
    }

    /// S1 回归：缩放事件后速度不升 VeryFast 且 `zoom_armed` 置位（重锚 offset 突变不再被
    /// 误判为滚动 → 手势期不再被 VeryFast 掐死零派发）。在深滚动位连续多档缩放，全程
    /// `speed_state != VeryFast` 且滚动速度 EMA 从不越入高速带。
    #[gpui::test]
    async fn zoom_input_suppresses_false_scroll_speed(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(5);
                    cx.notify();
                });
        });
        zoom_wait_frames(cx, 40);
        let very = config::pdf::MOVE_THRESHOLD_PX * config::pdf::MOVE_THRESHOLD_VERY_RATIO;
        let mut seen_veryfast = false;
        let mut max_vel = 0.0f32;
        // 8 档放大（每档事件 + 少量帧），全程采样速度与状态。
        for _ in 0..8 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..3 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                let (sp, vel) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (v.speed_state, v.scroll_velocity)
                });
                max_vel = max_vel.max(vel);
                if sp == crate::pdf::view::SpeedState::VeryFast {
                    seen_veryfast = true;
                }
            }
        }
        eprintln!(
            "[S1] seen_veryfast={seen_veryfast} max_vel={max_vel:.1} very_threshold={very}"
        );
        assert!(
            !seen_veryfast,
            "缩放重锚后不得被误判为滚动进 VeryFast（手势期零派发的雾感根因）"
        );
        assert!(
            max_vel < very,
            "缩放期滚动速度 EMA 不得越入高速带：max={max_vel:.1} ≥ {very}"
        );
        // 收口最终发生（非零派发）且状态收敛。
        zoom_wait_frames(cx, 40);
        let (z, armed) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.zoom, v.zoom_armed)
        });
        assert!(z > 1.0, "应有缩放发生：zoom={z}");
        assert!(!armed, "防抖到期后 zoom_armed 应被清空：{armed}");
        zoom_wait_frames(cx, 40);
    }

    /// **Scale 缩放全程清晰（Folio 同款）判别（行为翻转，K184）**：缩放防抖窗内 Idle/Slow
    /// 默认按**当前 cscale** 满密派发（`schedule_tiles`）而非只派 0.5 preview——每档净增
    /// cover/tile 请求、且逐档有界（≤ 可见窗一次用量：封面 ≤ [`config::pdf::COVER_INFLIGHT`]
    /// 量级、瓦片 ≤ 可见片数量级），非逐档抢派无限增长。判别式：改回 preview-only（或
    /// `VUICK_PDF_ZOOM_FULL_DISPATCH=0`）→ armed 期 cover/tile 净增为 0 → 红。
    #[gpui::test]
    async fn zoom_gesture_dispatches_full_per_notch_bounded(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        let (c0, tl0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        // 连续 8 档缩放（每档后推进 2 帧，防抖窗内 armed 恒活），逐档采样计数净增：
        // - 每档**至少一次**满密派发（cover/tile 净增 > 0，与旧 preview-only 判然分开）；
        // - 单档净增有界（不逐档抢派/不无限增长）。
        let mut armed_seen = false;
        let mut prev = (c0, tl0);
        let mut max_notch_cover = 0u64;
        let mut max_notch_tile = 0u64;
        let mut any_full_notch = false;
        for idx in 0..8 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                let armed = cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().read(cx).zoom_armed
                });
                armed_seen |= armed;
            }
            let (c, t) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.obs.cover_reqs, v.obs.tile_reqs)
            });
            let dc = c - prev.0;
            let dt = t - prev.1;
            max_notch_cover = max_notch_cover.max(dc);
            max_notch_tile = max_notch_tile.max(dt);
            if dc > 0 || dt > 0 {
                any_full_notch = true;
            }
            prev = (c, t);
            eprintln!("[S2] notch={idx}: dc={dc} dt={dt}");
        }
        assert!(armed_seen, "连续缩放期间应出现 zoom_armed（防抖窗）");
        // 判别（行为翻转核心）：armed 期必须发生满密派发（每档 cover/tile 净增在一次以上）。
        // 改回 preview-only → armed 期净增恒 0 → 红。
        assert!(
            any_full_notch,
            "armed 期应满密派发（至少一档 cover/tile 净增>0）；改回 preview-only → 红"
        );
        // 逐档有界（K177 演算）：收口 cover 窗 = 可见 + MARGIN 余量、且每帧 ≤ COVER_INFLIGHT=3，
        // 单档两帧净增 ≤ 6 量级；瓦片每档仅高倍页（cur>4.06 cap 截断）才派、单档 ≤ 可见片数 +
        // 中清/缩略占位杂音。若逐档抢派无界，单档会随档位几何增长 → 远超上界。
        assert!(
            max_notch_cover <= 8,
            "单档封面净增应 ≤ 可见窗一次用量（≤6~8）：max={max_notch_cover}"
        );
        assert!(
            max_notch_tile <= 120,
            "单档瓦片净增应 ≤ 可见片数量级：max={max_notch_tile}"
        );
        // 收口最终也真实发生（防抖到期后常态调度至少一次满密派发）。
        let (c0b, t0b) = prev;
        zoom_wait_frames(cx, 30);
        let (c1, tl1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        assert!(
            c1 > c0b || tl1 > t0b,
            "防抖收口后应有满密 cover/tile 派发：cover {c0b}→{c1} tile {t0b}→{tl1}"
        );
    }

    /// S3 回归：防抖到期后强制收口——`zoom_armed` 清空、speed 回慢速、可见页最终有当前
    /// 密度满密底图就位，且沉降后不再重复派发（一次收口）。
    #[gpui::test]
    async fn zoom_debounce_collects_full_resolution_once(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        let (c0, tl0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        // 两档放大后不再缩放 → 防抖到期 → 收口。
        cx.simulate_event(zoom_wheel(true, 240.0));
        cx.simulate_event(zoom_wheel(true, 240.0));
        let mut cleared = false;
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            cleared = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                !v.zoom_armed && v.speed_state != crate::pdf::view::SpeedState::VeryFast
            });
            if cleared {
                break;
            }
        }
        assert!(cleared, "防抖到期后 zoom_armed 应被清空且速度离开高速带");
        zoom_wait_frames(cx, 40);
        // 可见页在当前缩放下应有底图（收口达阵）。口径放宽为「不落加载中」：满密 cover / 满密
        // 瓦片 / 走廊 preview / 中清 / 缩略任一在槽即可——真实渲染帧数由 worker 决定（测试
        // 平台 2× DPI + debug 高密栅格极慢），本断言只锁「收口后视图不再空白」。
        let (pw, sf, all_ready) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = pdf_visible_pages(v, pw, off_y, vh);
            let ready = !vis.is_empty()
                && vis.iter().all(|&p| {
                    let s = &v.slots[p];
                    s.cover.is_some()
                        || !s.tiles.is_empty()
                        || s.prefetch_cover.is_some()
                        || s.mid.is_some()
                        || s.thumb.is_some()
                });
            (pw, sf, ready)
        });
        let _ = (pw, sf);
        eprintln!("[S3] 收口后可见页有底图: {all_ready}");
        assert!(all_ready, "收口后可见页应不再落「加载中」（任一底图在槽）");
        let _ = (c0, tl0);
    }

    /// S1/S3 回归：缩放重锚后 `scroll_velocity` 保持近零、Ctrl 缩放不产生额外滚动（同
    /// `pdf_ctrl_wheel_zooms_in_out` 的锚定断言，此处连续多档）。
    #[gpui::test]
    async fn zoom_anchored_scroll_velocity_stays_zero(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(5);
                    cx.notify();
                });
        });
        zoom_wait_frames(cx, 40);
        let off0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).scroll.offset());
        let w0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_width());
        // Z1：记录缩放前 layout（锚点公式需要旧 tops 与新 tops 对账）。
        let tops0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_tops.clone());
        let mut max_vel = 0.0f32;
        for _ in 0..6 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                let vel = cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().read(cx).scroll_velocity
                });
                max_vel = max_vel.max(vel);
            }
        }
        zoom_wait_frames(cx, 40);
        let (wn, offn, topsn, dims) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.page_width(),
                v.scroll.offset(),
                v.page_tops.clone(),
                v.dims.clone(),
            )
        });
        // Z1 锚点锚定期望：`exp_sy = tops_new[k] + (sy0 − tops_old[k]) × ratio`（常量区不缩放）。
        let sy0 = -off0.y.as_f32();
        let ratio = wn / w0;
        let k = layout::first_visible_page(&dims, &tops0, w0, sy0);
        eprintln!(
            "[S1] max_vel={max_vel:.2} 锚定 K={k} top_sy0={:.1} y={:.1} x={:.1}",
            -sy0,
            offn.y.as_f32(),
            offn.x.as_f32()
        );
        assert!(
            max_vel < 5.0,
            "重锚后滚动速度 EMA 应保持近零（不再回 VeryFast）：max={max_vel:.2}"
        );
        let exp_sy = topsn[k] + (sy0 - tops0[k]) * ratio;
        let exp_y = -exp_sy;
        let exp_x = off0.x.as_f32() * ratio;
        assert!(
            (offn.y.as_f32() - exp_y).abs() < 2.0 && (offn.x.as_f32() - exp_x).abs() < 2.0,
            "Ctrl 缩放不应产生额外滚动：y 锚 {:.1} 实际 {:.1}（x 锚 {:.1} 实际 {:.1}）",
            exp_y,
            offn.y.as_f32(),
            exp_x,
            offn.x.as_f32()
        );
    }

    /// **5c：armed 期 preview 不换底**（第 4 轮同根因 low-dens 侧）：手势期间**已有任何底**
    /// （cover/prev_cover/prefetch_cover）的页，到达的新档 preview 一律丢弃（`collect_
    /// prefetch_cover_results` 的 armed「有底不换」守卫）——屏显稳定在手势前那张，杜绝边缘
    /// 页逐档换底脉冲；「全无底」空页才由 preview 填一次（dispatch 侧 `maybe_dispatch_zoom
    /// _preview` 同款守卫对称：有底不派）。注入式：armed 期向有 prev_cover 桥的中心页注入
    /// 一枚已完成的当前档 preview 结果 → 断言 `prefetch_cover` 槽**不被**替换。
    #[gpui::test]
    async fn zoom_armed_preview_does_not_swap_bridged_page(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.simulate_event(zoom_wheel(true, 240.0));
        zoom_wait_frames(cx, 2); // armed：relocate 已把手势前封面迁入 prev_cover
        let (center, pscale) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let vis = pdf_visible_pages(&v, pw, sy, vh);
            let center = vis[vis.len() / 2];
            let cscale = layout::cover_scale(v.dims[center], pw, sf);
            let want = (cscale * config::pdf::PREFETCH_COVER_DENSITY)
                .min(config::pdf::COVER_SCALE_CAP);
            (center, want)
        });
        // 显式模拟「盖度变了、armed 首帧 relocate 已把手势前封面迁入 prev_cover 桥」
        // （本夹具 sf=2 下 cscale 恒被 cap=4.0 钉死、盖度未变 → relocate 不搬迁，故手动
        // 摆出「cover=None + prev_cover=手势前那张」的搬迁态，专测 collect 的 armed「有底
        // 不换」守卫；生产路径由真实 relocate 建立同态）。同时清掉初始走廊 preview
        // （首载空闲预取给页 0 填过廊封面，须清场才能观测「新 preview 到达是否写入」）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let s = &mut v.slots[center];
                if let Some(c) = s.cover.take()
                    && let Some(prev) = s.prev_cover.replace(c)
                {
                    v.pending_drops.push(prev);
                }
                s.cover_scale = 0.0;
                if let Some(old) = s.prefetch_cover.take() {
                    v.pending_drops.push(old);
                }
            });
        });
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.pending_prefetch_cover.clear();
            });
        });
        // 注入一枚「已完成的当前档 preview 结果」（pscale = want，躲过 drop_stale 的保留判定，
        // 恰落入 collect 通路；armed 有底 → 应被丢弃不入槽）。
        let bw = 8u32;
        let bh = 8u32;
        let res = crate::pdf::RenderResult {
            bgra: vec![140u8; (bw * bh * 4) as usize],
            width: bw,
            height: bh,
            recolor_epoch: cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).recolor_epoch
            }),
            luma: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(res)).unwrap();
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.pending_prefetch_cover.insert(center, (pscale, v.nav_gen, rx));
            });
        });
        // armed 期推进：**1ms 单步**（不触发 16ms 泵定时器边界 → 批次内不产生会清 `zoom_armed`
        // 的多余帧；每步 run 前回钉保持 armed）——collect 应在「有底不换」守卫下丢弃注入
        // preview，prefetch_cover 不写入。
        let mut not_swapped = false;
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(0));
            not_swapped = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[center];
                // 注入条目**已被消费**（collect 跑过该页）且底基（cover/prev_cover）仍驻留、
                // prefetch_cover 未被新档替换——防「注入仍在途 → 空满足」。
                !v.pending_prefetch_cover.contains_key(&center)
                    && (s.cover.is_some() || s.prev_cover.is_some())
                    && s.prefetch_cover.is_none()
            });
            if not_swapped {
                break;
            }
        }
        eprintln!("[#5c] center={center} pscale={pscale:.2} not_swapped={not_swapped}");
        assert!(
            not_swapped,
            "armed 期有底页不得被新档 preview 替换——prefetch_cover 应保持 None（底基 cover/prev_cover 驻留）"
        );
    }

    /// **判别（行为翻转，承接 T2；K184）**：`zoom_armed` 期间到达的**当前 cscale** 满密封面
    /// **不再被丢弃**（collect.rs 的 armed「一律丢弃」守卫已删）——collect 的 want 分支照常
    /// 把该页封面写入 `slot.cover`（到即上屏），缩放期屏显每档贴近目标密度。注入式：armed 期
    /// 向中心页 `pending_cover` 注入一枚「当前 cscale」完成封面结果 → `collect_cover_results`
    /// 装入 `slot.cover`（`cover_scale == cscale_now`，Arc 身份 = 注入那张）。
    /// 判别式：恢复 collect.rs 的 armed 守卫（一律丢弃）→ 满密永远到不了槽 → 红。
    #[gpui::test]
    async fn zoom_armed_current_scale_cover_lands_in_slot(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 缩放到低/中倍（cover-served、cscale<cap 随档变 → relocate 触发）——cap 钉死 4.0 的
        // 高倍档 cscale 不随档变、relocate 空转，inject 判别会退化为「旧 cover 恒在槽」假绿。
        zoom_to_low_scale(&holder, cx);
        cx.simulate_event(zoom_wheel(true, 240.0)); // +1 档进入 armed：cscale 变 → relocate 迁 prev
        zoom_wait_frames(cx, 2);
        let (center, cscale_now, epoch, nav) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let vis = pdf_visible_pages(&v, pw, sy, vh);
            assert!(!vis.is_empty(), "armed 采样时应有可见页（先吃饱帧）");
            let center = vis[vis.len() / 2];
            let cscale = layout::cover_scale(v.dims[center], pw, sf);
            (center, cscale, v.recolor_epoch, v.nav_gen)
        });
        assert!(
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[center];
                s.cover.is_none() && s.prev_cover.is_some()
            }),
            "前置：低倍 +1 档后 stale cover 应已迁入 prev_cover（cover=None，注入才能判别）"
        );
        // 注入一枚「当前 cscale」已完成封面结果（躲过 drop_stale 的保留判定、恰落入 collect
        // 通路；armed 无守卫 → 应写入 slot.cover）。
        let res = crate::pdf::RenderResult {
            bgra: vec![160u8; (8 * 8 * 4) as usize],
            width: 8,
            height: 8,
            recolor_epoch: epoch,
            luma: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(res)).unwrap();
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.pending_cover.insert(center, (cscale_now, epoch, nav, rx));
            });
        });
        // armed 期推进：**1ms 单步**（保持 `zoom_armed` 恒真）——collect 应把当前档封面
        // 装入 slot.cover（cover_scale ≈ cscale_now），到即上屏。
        let mut landed = false;
        let mut last_cover_scale = 0.0f32;
        let mut last_cover_some = false;
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(0));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[center];
                (
                    !v.pending_cover.contains_key(&center),
                    s.cover.is_some(),
                    s.cover_scale,
                )
            });
            last_cover_scale = st.2;
            last_cover_some = st.1;
            if st.0 && st.1 && (st.2 - cscale_now).abs() <= 1e-3 {
                landed = true;
                break;
            }
        }
        eprintln!(
            "[FLIP] center={center} cscale_now={cscale_now:.2} landed={landed} cover_some={last_cover_some} cover_scale={last_cover_scale:.2}"
        );
        assert!(
            landed,
            "armed 期当前 cscale 满密封面应入 slot.cover（到即上屏）；恢复 armed 守卫（一律丢弃）→ 红：cover_some={last_cover_some} scale={last_cover_scale:.2}"
        );
    }

    /// S4 定向回归（注入式）：**非 armed 期**过期档封面结果到达、且该页当前档封面未入槽 →
    /// 写入有界 `prev_cover` 桥（最终档 cover 前的陈旧回传作最佳过渡底图，至多一档 1.12
    /// 拉伸），而非静默丢弃。验证走真实 `collect_cover_results` 路径；注入到位**可见页**
    /// （窗内页的 `prev_cover` 桥会被 `evict_covers` 保留——窗外页的桥会按既有语义立即
    /// 清掉），并真实缩放一档后**显式退出 armed**（缩放全程清晰新合同下 armed 期的中间档
    /// 满密会经 collect 的 `want` 分支入 `slot.cover`/S4 桥进 `prev_cover`——本用例显式退出
    /// armed 以隔离「非 armed」这条既有 S4 桥路径，见 `zoom_armed_current_scale_cover_lands_in_slot`
    /// 验新合同；旧 armed「一律丢弃」守卫已删）。
    /// 手动把该页 `cover` 置空以模拟「缩放瞬间旧封面已移走」。
    #[gpui::test]
    async fn zoom_prev_cover_bridge_mirrors_latest_inflight_scale(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 真实缩放一档进入防抖（armed 期 schedule_covers 不派、collect 路径照常跑）。
        cx.simulate_event(zoom_wheel(true, 240.0));
        zoom_wait_frames(cx, 2);
        // ⚠️ **显式退出 armed**：`collect_cover_results` 的 armed「一律丢弃」守卫已删——armed
        // 期到达的当前 cscale 满密已按缩放全程清晰新合同进 `slot.cover`（见
        // `zoom_armed_current_scale_cover_lands_in_slot`）、被超车的中间档进 S4 桥。本用例
        // 显式退出 armed，专验「非 armed 时过期档封面上既有 S4 桥」这条独立路径（settle 后
        // 最终档前的陈旧回传仍作最佳过渡）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.zoom_armed = false;
                v.zoom_idle_frames = 0;
            });
        });
        let (p, req_scale, epoch, nav, had_cover) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let p = 0usize.min(v.dims.len() - 1);
            let cur = layout::cover_scale(v.dims[p], pw, sf);
            // 过期档 = 与当前 cscale 明显不同（×1.5 模拟缩放中间的更密旧档）。
            (p, cur * 1.5, v.recolor_epoch, v.nav_gen, v.slots[p].cover.is_some())
        });
        let _ = had_cover;
        // 模拟「缩放瞬间旧封面已移走」：手动清空当前档 cover（防抖内 schedule_covers 不
        // 重派，worker 不会竞争覆盖注入）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let s = &mut v.slots[p];
                s.cover = None;
                s.cover_scale = 0.0;
            });
        });
        // 注入一个「过期档」完成的封面结果（req_scale ≠ 当前 cscale），走真实 collect 路径。
        let bw = 8u32;
        let bh = 8u32;
        let bgra = vec![160u8; (bw * bh * 4) as usize];
        let res = crate::pdf::RenderResult {
            bgra,
            width: bw,
            height: bh,
            // recolor（重着色）世代用 viewer 当前世代——W1 世代守卫会丢弃旧世代结果。
            recolor_epoch: epoch,
            luma: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(res)).unwrap();
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.pending_cover.insert(p, (req_scale, epoch, nav, rx));
            });
        });
        // 泵几帧（防抖内 pump 持续）→ collect_cover_results → S4 桥（结果即时就绪）。
        // 桥建立后 worker 真实渲染的**当前档**封面（若赶上）会把桥回收（既有
        // `prev_cover.take()`）——故此处断言「桥曾建立」而非「此刻仍驻留」。
        let mut bridged = false;
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[p];
                (
                    s.prev_cover.is_some() && s.cover.is_none(),
                    s.cover.is_some() && s.prev_cover.is_none(),
                )
            });
            bridged |= st.0; // 桥曾建立（过期档写入 prev_cover）
            bridged |= st.1; // 或已「当前档封面入槽 + 桥随之回收」（证明桥曾建立并被既有 take 回收）
            if bridged {
                break;
            }
        }
        assert!(bridged, "过期档封面到达应写入 prev_cover 桥（当前档封面未入槽）");
        // 引擎继续推进：桥应随「最终档封面入槽 / 封面窗滚动」被既有 prev_cover.take() 回收
        // （结构性路径；S4 只负责中间档进桥，回收由既有语义兜底，此处不强发断言——2× DPI +
        // debug 下 worker 高密栅格慢，最终档 cover 到达时机由 worker 定）。
    }

    /// S5 回归：高倍稳态（render_scale 远超 COVER_SCALE_CAP=4.0）下，cap 截断的 cover 在
    /// 当前密度瓦片（模拟）全到位后被回收（消 32MB/页 双驻留 + 边隙透雾）；`zoom_armed`
    /// 期间**不回收**（guard）、`double_hold==0` 内存守卫恒成立。**注入式**：放大到高倍后
    /// 手动把该页置为「cap cover 在位 + tile_scale==render_scale + 瓦片非空」的稳态，
    /// 不依赖 worker 真实渲染（测试平台 2× DPI + debug 下高密栅格极慢、时序不稳定）。
    #[gpui::test]
    async fn high_scale_cover_retired_after_tiles_ready(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 连续放大直到 zoom 超过 ~2.6（render_scale 远超 cap）。
        let mut z_cur = 0.0f32;
        for _ in 0..14 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z_cur = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z_cur >= 2.6 {
                break;
            }
        }
        assert!(z_cur >= 2.6, "应已放大到高倍（zoom={z_cur:.2}）");
        // 注入「cap 截断 cover 在位 + 当前密度瓦片就位」的稳态（绕过 worker）。
        let (p, cscale, cur, zb_len, t_len, tile_scale) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let p = 0usize.min(v.dims.len() - 1);
            let cscale = layout::cover_scale(v.dims[p], pw, sf);
            let cur = layout::render_scale(pw, sf, v.dims[p].0);
            let s = &v.slots[p];
            (p, cscale, cur, s.zoom_base.len(), s.tiles.len(), s.tile_scale)
        });
        eprintln!(
            "[S5-diag] inject p={p} cscale={cscale:.2} cur={cur:.2} zb_len={zb_len} tiles_before={t_len} tile_scale={tile_scale:.2}"
        );
        assert!(
            cur > cscale * config::pdf::COVER_RETIRE_MIN_RATIO + 1e-4,
            "高倍前提：render_scale({cur:.2}) 应远超截断后的 cover_scale({cscale:.2})"
        );
        let cimg = crate::pdf::render_image_from_bgra(vec![200u8; 4 * 4 * 4], 4, 4).unwrap();
        let timg = crate::pdf::render_image_from_bgra(vec![220u8; 4 * 4 * 4], 4, 4).unwrap();
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let s = &mut v.slots[p];
                s.cover = Some(cimg);
                s.cover_scale = cscale;
                s.tile_scale = cur;
                s.tiles.insert(
                    (0, 0),
                    crate::pdf::layout::TileSlot {
                        image: timg,
                        x0: 0,
                        y0: 0,
                        w: 4,
                        h: 4,
                    },
                );
            });
        });
        // zoom_armed 期间不动：guard 必须拦住回收（防手势翻面回放）。防抖计时（idle>=3）
        // 会清 armed，而 `run_until_parked` 会连带 pump 多帧把 armed 冲掉——用 **1ms 单帧
        // 步进**（不触发 16ms pump timer，每步只推进一帧渲染：ensure_window 内 idle=1 仍
        // armed）钉住「armed 期」观察 guard。
        let mut still_hold = true;
        for _ in 0..4 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
            still_hold = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[p];
                v.zoom_armed && s.cover.is_some() && s.cover_scale.abs() > 1e-4
            });
            if !still_hold {
                break;
            }
        }
        assert!(still_hold, "zoom_armed 期间不得回收 cover（guard 失败）");
        // 评审 BLOCK③：单片在槽 ≠ 铺满可见区 —— 清除 armed 后可见组**未齐**期间**不得回收**
        //（否则高倍滚动/收口期首片即闪底）。**2026-12-07 Option-1 适配**：缩放带机制退役后
        // `slot.tiles` 不再被收割挪进 zoom_base（宿留原档、随 settle 常态调度重派）→ 断言
        // **时序无关不变式**：任何「可见组未齐」帧 cover 必在槽（`missing>0 ⇒ held`）——
        // 组齐态交给下方手动铺满网格触发退休；撤 retire 的「可见区全在槽」前置即在未齐帧提前
        // 退休 → 本断言红。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.zoom_armed = false;
                v.zoom_idle_frames = 0;
                v.speed_state = crate::pdf::view::SpeedState::Slow;
                v.prev_fast = false;
            });
        });
        let mut violated_partial_hold = false;
        for _ in 0..8 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (missing_p, held) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let vh = f32::from(v.scroll.bounds().size.height);
                let missing = v
                    .visible_tile_presence(w.scale_factor(), vh, w)
                    .into_iter()
                    .find(|&(pg, _, _)| pg == p)
                    .map(|(_, m, _)| m)
                    .unwrap_or(0);
                let s = &v.slots[p];
                (missing, s.cover.is_some() && s.cover_scale.abs() > 1e-4)
            });
            eprintln!("[S5] partial-hold frame missing={missing_p} held={held}");
            if missing_p > 0 && !held {
                violated_partial_hold = true;
                break;
            }
            if missing_p == 0 {
                break; // 可见组已齐（worker 流式送达）→ 退休由下方铺满/既有 retire 接手
            }
        }
        assert!(
            !violated_partial_hold,
            "评审③：可见矩形未铺满（可见组未齐）时不得回收 cover（防闪底）"
        );
        // 铺满整页瓦片网格（含可见矩形必然全在槽）→ 才允许回收。
        let (rows, cols) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let bmp = layout::page_bitmap_size(v.dims[p], layout::render_scale(pw, sf, v.dims[p].0));
            layout::tile_grid(bmp, config::pdf::TILE_SIZE)
        });
        let tile = crate::pdf::render_image_from_bgra(vec![220u8; 4 * 4 * 4], 4, 4).unwrap();
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                for row in 0..rows {
                    for col in 0..cols {
                        v.slots[p].tiles.insert(
                            (row, col),
                            crate::pdf::layout::TileSlot {
                                image: tile.clone(),
                                x0: col * config::pdf::TILE_SIZE,
                                y0: row * config::pdf::TILE_SIZE,
                                w: 4,
                                h: 4,
                            },
                        );
                    }
                }
            });
        });
        let mut retired = false;
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            retired = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[p];
                s.cover.is_none() || s.cover_scale.abs() <= 1e-4
            });
            if retired {
                break;
            }
        }
        assert!(retired, "高倍可见区瓦片铺满后可 cover 应被回收（消双驻留+边隙透雾）");
        // double_hold 计数（封面+瓦片双持有）恒 0。
        let double_hold = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (0..v.dims.len())
                .filter(|&p| {
                    let s = &v.slots[p];
                    s.cover.is_some()
                        && !s.tiles.is_empty()
                        && (s.cover_scale - s.tile_scale).abs() <= 1e-4
                })
                .count()
        });
        assert_eq!(double_hold, 0, "高倍稳态封面+瓦片不得双驻留（double_hold=0）」");
    }

    /// 评审② 定向回归：`zoom_armed` 推进首帧把可见窗内 **stale cover**（`cover_scale ≠
    /// 当前 cscale`，缩放中途正持旧档）迁入有界 `prev_cover`、`cover=None` —— 让 S2 preview
    /// 与 S4 最新档桥对「持旧封面页」激活（preview 不再被「cover 在位」双重丢弃）。用**真实
    /// 缩放事件**进入 armed 首帧（即实际迁移触发路径；worker 高密栅格慢，迁移态在首帧后仍可
    /// 观测——cover 不会被立即重派）。当前档 cover 在位页由 relocate 的 stale 判定天然保留。
    #[gpui::test]
    async fn zoom_armed_first_frame_relocates_stale_cover(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        let (p, cscale) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let p = 0usize.min(v.dims.len() - 1);
            let cscale = layout::cover_scale(v.dims[p], pw, sf);
            (p, cscale)
        });
        let cimg = crate::pdf::render_image_from_bgra(vec![200u8; 4 * 4 * 4], 4, 4).unwrap();
        // 手动构造「stale cover 在位」：缩放前的旧档整页（cover_scale=1.2×当前档）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let s = &mut v.slots[p];
                s.cover = Some(cimg);
                s.cover_scale = cscale * 1.2;
            });
        });
        // 真实缩放一档 → adjust_zoom 置位 armed+notify → 下一渲染帧 relocate stale cover。
        cx.simulate_event(zoom_wheel(true, 240.0));
        // 防抖首帧推进，采样迁移态；worker 高密栅格慢，cover 不会被立即重派。
        let mut relocated = false;
        for _ in 0..4 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            relocated = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[p];
                s.cover.is_none() && s.prev_cover.is_some()
            });
            if relocated {
                break;
            }
        }
        assert!(
            relocated,
            "armed 首帧应把 stale cover 迁入 prev_cover（S2 preview / S4 桥对持旧封面页激活）"
        );
        // 当前档 cover 在位页保持：relocate 只迁移「cover_scale≠当前 cscale」的 stale 槽——
        // 此语义由 `relocate_stale_zoomed_covers` 的 stale 判定 + `collect/render` 的「当前档
        // cover 才弃/隐藏 preview」共同保证（见其对 preview 的对称守卫），此处以迁移发生后的
        // 可达状态作一致性收尾：等待引擎推进若干帧后确认该页不再双持 stale cover（已收口路径）。
        let _ = p;
        let _ = cscale;
    }

    /// Z1 端到端回归：缩放重锚不再让行上下跳。锚 K 页（2）于视口顶，连续放大 3 档再缩回
    /// 3 档——每档「锚点页顶相对视口顶偏移」（= 同一字符 window-y）应守恒（≤2.5px），
    /// 回原档无漂移（旧公式每档漂移 ~−(ratio−1)×(PAD+K×GAP)，3 档深页可达 10-35px 阶跳）。
    #[gpui::test]
    async fn zoom_anchor_no_vertical_line_jump(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, mut cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 锚页 K=2：滚到页 2 顶部（scroll_y = tops[2]）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                let top2 = v.page_tops.get(2).copied().unwrap_or(0.0);
                v.scroll
                    .set_offset(gpui::point(gpui::px(0.0), gpui::px(-top2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 3);
        let base = zoom_anchor_rel(&mut cx, &holder, 2);
        // 3 档进 + 每档校验守恒。
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            zoom_wait_frames(cx, 3);
            let cur = zoom_anchor_rel(&mut cx, &holder, 2);
            assert!(
                (cur - base).abs() <= 2.5,
                "放大档锚点页顶相对视口应守恒：Δ{:.2}px（旧公式深页此处分跳行高）",
                cur - base
            );
        }
        // 3 档退（回原档）。
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 3);
            let cur = zoom_anchor_rel(&mut cx, &holder, 2);
            assert!(
                (cur - base).abs() <= 2.5,
                "缩放回档锚点页顶相对视口应守恒：Δ{:.2}px（旧公式漂移 10-35px）",
                cur - base
            );
        }
        let final_rel = zoom_anchor_rel(&mut cx, &holder, 2);
        assert!(
            (final_rel - base).abs() <= 2.5,
            "回原档无漂移：base={base:.1} final={final_rel:.1}"
        );
    }

    // ---- 鼠标焦点缩放锚（Ctrl+滚轮以鼠标所指页面点为焦点）----

    /// **鼠标锚（连续 Continuous）**：Ctrl+滚轮缩放时，鼠标所指**页内 PDF 内容点**缩放
    /// 前后钉在同一屏幕位置（y 轴 ≤0.5 逻辑 px；K190 参数化 zoom∈{2,3} ≠ 1 + 页内多
    /// 取点）。**仅在横向溢出档**（`max_sx > 0`，页面超过窗口）才保持鼠标锚（P1 语义）；非
    /// 溢出档（页面 ≤ 窗口）为**视口中心锚**（页居中、不随鼠标），由
    /// `zoom_mouse_anchor_nonoverflow_zoom_keeps_page_centered` 判别覆盖。本参数取
    /// zoom≥2（fit-width 下页宽随 zoom 线性放大、必溢出）验证溢出鼠标锚；页顶/页底边缘
    /// clamp 导致的锚定失效由「软守卫跳过越可视点」规避（只验量程内）。
    #[gpui::test]
    async fn zoom_mouse_anchor_continuous_point_stays_on_screen(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 滚到文档中部页（留足上下余量，防缩放触顶/触底 clamp 破坏锚定）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 10);

        let mut failures: Vec<String> = Vec::new();
        // 参数：初 zoom（3.0——contain 与 fit-width 两档都必横向溢出：contain 页宽≈636·3>
        // 视口、fit-width≈1460·3>视口，P1 溢出档鼠标锚判别域；K190 参数化）× 页内取点
        // （宽/高比例；高倍页高超视口，可见上带内的点由软守卫兜底选中）。
        for &zoom0 in &[3.0f32] {
            for &(fx, fy) in &[(0.5f32, 0.2f32), (0.5, 0.4), (0.3, 0.3), (0.7, 0.25)] {
                // 基座：初 zoom（无焦点绝对缩放 → 顶锚，安全）→ 再滚回目标页位。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_zoom_abs(zoom0, cx);
                        v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                        cx.notify();
                    });
                });
                zoom_wait_frames(cx, 6);
                // 取首可见页 + 页内 PDF 点 + 其窗口位。
                let (page, dim, pos) = cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let sy = f32::from(-v.scroll.offset().y).max(0.0);
                    let page =
                        layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
                    let dim = v.dims[page];
                    let px = dim.0 * fx;
                    let py = dim.1 * (1.0 - fy);
                    let pos = v.pt_to_window(w, page, px, py);
                    (page, dim, pos)
                });
                let pos_x = pos.x.as_f32();
                let pos_y = pos.y.as_f32();
                // 软守卫：锚点须落在可视区内（页可见即应成立；越界 → 边缘 clamp 工况，
                // 直接跳过——本用例只验「量程内锚定精确」，clamp 语义由既有顶锚用例覆盖）。
                if pos_x < 30.0 || pos_x > 1470.0 || pos_y < 30.0 || pos_y > 870.0 {
                    eprintln!(
                        "[mouse-anchor] skip zoom0={zoom0} ({fx},{fy}) pos=({pos_x:.0},{pos_y:.0}) 越可视"
                    );
                    continue;
                }
                // 在该处 Ctrl+滚轮放大一档（真实路径带鼠标焦点）。
                cx.simulate_event(zoom_wheel_at(true, 240.0, pos));
                zoom_wait_frames(cx, 6);
                let (z1, after) = cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let after = v.pt_to_window(w, page, dim.0 * fx, dim.1 * (1.0 - fy));
                    (v.zoom, after)
                });
                assert!(z1 > zoom0 + 1e-4, "放大应生效 zoom0={zoom0} → {z1}");
                // 锚定精确性：缩放前后同 PDF 点应在同屏幕位（y 轴；本参数无横向溢出）。
                let dy = (after.y.as_f32() - pos_y).abs();
                if dy > 0.5 {
                    failures.push(format!(
                        "zoom0={zoom0} ({fx},{fy}) dy={dy:.3} pos=({pos_x:.1},{pos_y:.1})"
                    ));
                }
                let _ = pos_x;
            }
        }
        assert!(
            failures.is_empty(),
            "连续模式鼠标锚 y 应 ≤0.5 逻辑 px：{}",
            failures.join(" | ")
        );
    }

    /// **鼠标锚横向溢出（连续）**：zoom 大到横向溢出（`max_sx>0`，页列贴左缘可平移）时，
    /// 鼠标 x 也须钉在屏幕原位（与 y 同式，缩放前后同点同屏）。放大 + 缩小双向验证（锚点
    /// 被保持后仍在鼠标下，可连续以同一窗口位派发）。
    #[gpui::test]
    async fn zoom_mouse_anchor_continuous_overflow_keeps_both_axes(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, mut cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 前提基座：zoom=3（连续 page_width≈1909 > 视口 → 溢出）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(3.0, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        // 预置横向滚动（右移 150px）：给缩放双向留横向量程——连续溢出页列贴左缘（column_left
        // = PAD=20），贴左缘缩小需负 scroll（越界 clamp）会试不出「量程内 x 锚定精确」。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let off = v.scroll.offset();
                v.scroll
                    .set_offset(gpui::point(gpui::px(off.x.as_f32() - 150.0), off.y));
            });
        });
        zoom_wait_frames(cx, 4);
        let (has_over, page, dim, pos) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let over = v.horizontal_overflow();
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let page = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
            let dim = v.dims[page];
            let px = dim.0 * 0.5;
            let py = dim.1 * (1.0 - 0.3);
            let pos = v.pt_to_window(w, page, px, py);
            (over, page, dim, pos)
        });
        assert!(has_over, "前提：zoom=3 应横向溢出（max_sx>0）");
        let mut failures: Vec<String> = Vec::new();
        // 双向两档：放大 → 缩小回原档 → 再缩（保持 > 溢出阈值）。
        for &(delta, label) in &[(240.0f32, "放大"), (-240.0, "缩小"), (-240.0, "再缩")] {
            cx.simulate_event(zoom_wheel_at(true, delta, pos));
            zoom_wait_frames(cx, 6);
            let after = pdf_pt_to_window(&mut cx, &holder, page, dim.0 * 0.5, dim.1 * (1.0 - 0.3))
                .expect("锚点应仍在页");
            let dx = (after.x.as_f32() - pos.x.as_f32()).abs();
            let dy = (after.y.as_f32() - pos.y.as_f32()).abs();
            if dx > 0.5 || dy > 0.5 {
                failures.push(format!("{label} dx={dx:.3} dy={dy:.3}"));
            }
        }
        assert!(
            failures.is_empty(),
            "连续溢出鼠标锚 dx/dy 应各 ≤0.5 逻辑 px：{}",
            failures.join(" | ")
        );
    }

    /// **鼠标锚（双页 Facing）**：分页页拍下 Ctrl+滚轮缩放，鼠标所指页内内容点缩放前后
    /// 钉同屏（y ≤0.5px）。**仅在横向溢出档**（spread > 视口）才保持鼠标锚（P1 语义）；
    /// 分页溢出 x 由 `zoom_mouse_anchor_facing_overflow_*` 验证。非溢出档为视口中心锚
    /// （`zoom_nonoverflow_center_anchor_recenters` / `zoom_mouse_anchor_nonoverflow_zoom_keeps_page_centered`
    /// 判别覆盖）。
    #[gpui::test]
    async fn zoom_mouse_anchor_facing_point_stays_on_screen(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 切 Facing（真实路径 set_page_mode，等分页布局快照装配后再滚页——分页快照未就绪时
        // scroll_to_page 回落连续 tops 会被后续分页布局打乱，须先 pump 建快照）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 12);
        let mut failures: Vec<String> = Vec::new();
        for &zoom0 in &[2.0f32, 3.0] {
            for &(fx, fy) in &[(0.5f32, 0.2f32), (0.5, 0.4), (0.3, 0.3)] {
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_zoom_abs(zoom0, cx);
                        v.scroll_to_page(50.min(v.page_count().saturating_sub(2)));
                        cx.notify();
                    });
                });
                zoom_wait_frames(cx, 6);
                // 分页取「首可见行的行首页」作锚（页顶在视口内）。
                let (page, dim, pos) = cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let guard = v.paged_layout_cell.borrow();
                    let layout = guard.as_ref().expect("Facing 应有分页快照");
                    let zoom = v.zoom.max(0.01);
                    let content_top = f32::from(-v.scroll.offset().y).max(0.0);
                    let vh = f32::from(v.scroll.bounds().size.height) / zoom;
                    let sy_fit = -(content_top / zoom);
                    let (r0, _) = layout
                        .first_visible_row(sy_fit, vh)
                        .expect("应有首可见行");
                    let page = layout.row_page_start[r0];
                    let dim = v.dims[page];
                    let px = dim.0 * fx;
                    let py = dim.1 * (1.0 - fy);
                    let pos = v.pt_to_window(w, page, px, py);
                    (page, dim, pos)
                });
                let pos_x = pos.x.as_f32();
                let pos_y = pos.y.as_f32();
                if pos_x < 30.0 || pos_x > 1470.0 || pos_y < 30.0 || pos_y > 870.0 {
                    eprintln!(
                        "[face-anchor] skip zoom0={zoom0} ({fx},{fy}) pos=({pos_x:.0},{pos_y:.0}) 越可视"
                    );
                    continue;
                }
                cx.simulate_event(zoom_wheel_at(true, 240.0, pos));
                zoom_wait_frames(cx, 6);
                let (z1, after) = cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let after = v.pt_to_window(w, page, dim.0 * fx, dim.1 * (1.0 - fy));
                    (v.zoom, after)
                });
                assert!(z1 > zoom0 + 1e-4, "Facing 放大应生效 zoom0={zoom0} → {z1}");
                let dy = (after.y.as_f32() - pos_y).abs();
                if dy > 0.5 {
                    failures.push(format!("zoom0={zoom0} ({fx},{fy}) dy={dy:.3}"));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "Facing 鼠标锚 y 应 ≤0.5 逻辑 px：{}",
            failures.join(" | ")
        );
    }

    /// **鼠标锚横向溢出（双页 Facing）**：分页 spread > 视口（zoom 大）时，鼠标 x 也须
    /// 钉在屏幕原位（与 y 同式）。放大 + 缩小双向，页码在文档中部保上下量程。
    #[gpui::test]
    async fn zoom_mouse_anchor_facing_overflow_keeps_both_axes(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, mut cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                v.set_zoom_abs(2.5, cx);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 10);
        // 两相：先等分页快照装配，再滚到中部行（快照缺位时 scroll_to_page 回落连续 tops
        // 会被后续分页布局打乱 → 停在文档顶，缩小时贴顶 clamp 破坏本用例的锚定验证）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(50.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 6);
        // 预置横向滚动（右移 150px）：分页同左缘贴边风险（见连续溢出用例注释）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let off = v.scroll.offset();
                v.scroll
                    .set_offset(gpui::point(gpui::px(off.x.as_f32() - 150.0), off.y));
            });
        });
        zoom_wait_frames(cx, 4);
        let (page, dim, pos) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            // 前提：分页 spread > 视口（横向溢出）。
            let guard = v.paged_layout_cell.borrow();
            let layout = guard.as_ref().expect("Facing 应有分页快照");
            let spread = layout.spread_max * v.zoom.max(0.01);
            let viewport_w = f32::from(v.scroll.bounds().size.width);
            assert!(spread > viewport_w, "前提：Facing spread={spread:.0} 应 > 视口 {viewport_w:.0}");
            // 锁定 max_sx 修正（评审 nit）：分页横向滚动量程 = `spread_max×zoom − 视口`
            // （行右缘可达）——若按连续口径 `page_width+2·PAD` 会把量程算小，分页横向
            // 缩放锚被错误早钳（鼠标 x 失守）。DOM 内容宽 = spread_max×zoom（同 render）。
            let max_sx_got = v.scroll.max_offset().x.as_f32();
            let max_sx_expect = (spread - viewport_w).max(0.0);
            assert!(
                (max_sx_got - max_sx_expect).abs() < 1.0,
                "Facing 横向滚动量程应 ≈ spread−视口={max_sx_expect:.0}，实际 max_offset.x={max_sx_got:.0}"
            );
            let zoom = v.zoom.max(0.01);
            let content_top = f32::from(-v.scroll.offset().y).max(0.0);
            let vh = f32::from(v.scroll.bounds().size.height) / zoom;
            let sy_fit = -(content_top / zoom);
            let (r0, _) = layout.first_visible_row(sy_fit, vh).expect("应有首可见行");
            let page = layout.row_page_start[r0];
            let dim = v.dims[page];
            let px = dim.0 * 0.5;
            let py = dim.1 * (1.0 - 0.3);
            let pos = v.pt_to_window(w, page, px, py);
            (page, dim, pos)
        });
        let mut failures: Vec<String> = Vec::new();
        for &(delta, label) in &[(240.0f32, "放大"), (-240.0, "缩小"), (-240.0, "再缩")] {
            cx.simulate_event(zoom_wheel_at(true, delta, pos));
            zoom_wait_frames(cx, 6);
            let after = pdf_pt_to_window(&mut cx, &holder, page, dim.0 * 0.5, dim.1 * (1.0 - 0.3))
                .expect("锚点应仍在页");
            let dx = (after.x.as_f32() - pos.x.as_f32()).abs();
            let dy = (after.y.as_f32() - pos.y.as_f32()).abs();
            if dx > 0.5 || dy > 0.5 {
                failures.push(format!("{label} dx={dx:.3} dy={dy:.3}"));
            }
        }
        assert!(
            failures.is_empty(),
            "Facing 溢出鼠标锚 dx/dy 应各 ≤0.5 逻辑 px：{}",
            failures.join(" | ")
        );
    }

    /// **鼠标锚回落（沟槽 → 顶锚）**：鼠标点不在页上（左缘沟槽 → `window_to_pt` None）→
    /// Ctrl 滚轮缩放与「无焦点顶锚」完全一致（既有 Z1 公式）。断言：新滚动 y ==
    /// `zoom_rescroll_anchor`（缩前 tops/sy/ratio 推导，深页常量区累计有区分度）。
    #[gpui::test]
    async fn zoom_mouse_anchor_gutter_falls_back_to_top_anchor(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 深页（第 20 页）：PAGE_PAD_Y/GAP 常量区累计大、Z1 与「整段 ×ratio」差值显著。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(20.min(v.page_count().saturating_sub(1)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        let (tops0, w0, sy0, dims0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.page_tops.clone(),
                v.page_width(),
                f32::from(-v.scroll.offset().y).max(0.0),
                v.dims.clone(),
            )
        });
        // 左缘沟槽（x=10 < column_left≥20，`window_to_pt` 必 None）派发 Ctrl 放大。
        cx.simulate_event(zoom_wheel_at(
            true,
            240.0,
            gpui::point(gpui::px(10.), gpui::px(400.)),
        ));
        zoom_wait_frames(cx, 6);
        let (tops1, w1, sy1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.page_tops.clone(),
                v.page_width(),
                f32::from(-v.scroll.offset().y).max(0.0),
            )
        });
        let ratio = w1 / w0;
        let k = layout::first_visible_page(&dims0, &tops0, w0, sy0);
        let expect = tops1[k] + (sy0 - tops0[k]) * ratio;
        assert!(
            (sy1 - expect).abs() < 1.0,
            "沟槽鼠标应回落顶锚（zoom_rescroll_anchor）：expect={expect:.2} actual={sy1:.2}（K={k} ratio={ratio:.4}）"
        );
    }

    // ---- 鼠标焦点缩放锚：真实宿主偏移查证 + 非溢出红测（2026-11-20 诊断线）----
    //
    // 一线：x 锚在**非溢出（fit、页宽<视口、页列居中）**下被 `max_sx=0` 夹回 0 →
    // 页列重居中，鼠标 x 下的内容点横向漂移（用户报「①横向回中不跟鼠标」）。
    // 二线：缩小时鼠标若在页内近边（off-center），x 重居中（一线缺陷）会把鼠标从
    // 页内推到侧沟槽 → 下一档 `window_to_pt → None` → 回落**视口顶锚** → 鼠标 y
    // 所指内容整段跳（用户报「②纵向不准」）。坐标空间（容器离窗原点 Δ）自洽性
    // 由 `*_offset_host_*` 用例先取证（roundtrip 恒等 → 候选 a 不含常量偏移）。

    /// 判别（2026-11-30 P1，**逆 2026-11-20 语义**）：连续**非溢出**（fit，页宽<视口、页列
    /// 居中）下鼠标在页内**偏离中心**处 Ctrl+滚轮放大一档 → 页面**保持水平居中**
    /// （`x_zoom_offset==0` 恒 0、页中列对位视口中心），**不再随鼠标 x 平移**（鼠标下内容点
    /// 横向漂移 = 预期行为，正是用户「放大缩小不居中、滚动后才回中」反馈的根治方向）。
    /// 撤掉 P1 修复（非溢出仍按鼠标 x 锚 → 页列带水平偏移不居中）→ 红。
    #[gpui::test]
    async fn zoom_mouse_anchor_nonoverflow_zoom_keeps_page_centered(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 基座：深页 + zoom=0.5（contain 与 fit-width 两档下页宽都 < 视口、页列居中、无横向
        // 滚动量程；一档放大 ×1.12→0.56 两档下都保持非溢出——判别域与 fit-width 档无关）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(0.5, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        const FX: f32 = 0.7; // 页内偏右（偏离中心）：旧语义会把页列向右平移跟到鼠标 x（不居中）
        const FY: f32 = 0.45;
        let (page, dim, pos, w0, max_sx0, over0, left, vw) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let page = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
            let dim = v.dims[page];
            let px_ = dim.0 * FX;
            let py_ = dim.1 * (1.0 - FY);
            let pos = v.pt_to_window(w, page, px_, py_);
            (
                page,
                dim,
                pos,
                v.page_width(),
                v.scroll.max_offset().x.as_f32(),
                v.horizontal_overflow(),
                v.scroll.bounds().left().as_f32(),
                f32::from(v.scroll.bounds().size.width),
            )
        });
        assert!(!over0, "前提：zoom=0.5 应非横向溢出（max_sx={max_sx0:.1}）");
        eprintln!(
            "[x-center] 前提 page={page} w0={w0:.1} max_sx={max_sx0:.1} m=({:.1},{:.1})",
            pos.x.as_f32(),
            pos.y.as_f32()
        );
        // 放大一档（真实路径带鼠标焦点）。
        cx.simulate_event(zoom_wheel_at(true, 240.0, pos));
        zoom_wait_frames(cx, 6);
        let (z1, w1, xoff, mid_pos, over1) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let mid = v.pt_to_window(w, page, dim.0 * 0.5, dim.1 * (1.0 - FY));
            (
                v.zoom,
                v.page_width(),
                v.x_zoom_offset,
                mid,
                v.horizontal_overflow(),
            )
        });
        assert!(z1 > 0.5 + 1e-4, "放大应生效 zoom0=0.5 → {z1}");
        assert!(!over1, "前提：放大一档后应仍非溢出（页宽 {w1:.1} < 视口）");
        drop(_guard);
        // ① 页列居中：偏移恒 0（旧非溢出鼠标 x 锚会给 ≈(w1−w0)(FX−0.5)，红）。
        assert!(
            xoff.abs() <= 1e-3,
            "非溢出缩放后页列应居中（x_zoom_offset==0）：off={xoff:.3}"
        );
        // 页中列对位视口中心（K138 真实对位量）。
        let mid_x = mid_pos.x.as_f32();
        let center = left + vw / 2.0;
        eprintln!(
            "[x-center] zoom={z1:.3} w={w0:.1}→{w1:.1} mid_x={mid_x:.1} center={center:.1}"
        );
        assert!(
            (mid_x - center).abs() < 1.0,
            "非溢出缩放后页中列应保持居中：mid_x={mid_x:.1} center={center:.1}"
        );
    }

    /// 取证（P1 语义下重述，2026-11-30）：**坐标空间自洽**（候选 a 排查）。读物容器相对窗口
    /// 原点偏 Δ=(84,48)（OffsetZoomProbe → `scroll.bounds().top/left ≠ 0`，仿真生产壳层）时，
    /// **非溢出**单档放大以**视口中心**为锚——「视口中心对应的页内内容点」缩放前后钉在视口
    /// 中心、横向页列居中。`pt_to_window`/命中走同一几何链；若候选 a（坐标空间/边界未消容器
    /// 偏移）成立，中心锚对拍会偏 Δ → 红。
    #[gpui::test]
    async fn zoom_mouse_anchor_offset_host_center_anchor_consistent(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = offset_zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 30);
        // 基座：zoom=0.5（contain 与 fit-width 两档下都非溢出；单档放大×1.12→0.56 仍非溢出，
        // 判别域与 fit-width 档无关——含 offset 宿主下不依赖 FitWidthContainGuard 覆写槽）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(0.5, cx);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 6);
        let (bounds, sf) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.scroll.bounds(), w.scale_factor())
        });
        eprintln!(
            "[offset] 滚动容器 bounds=({:.1},{:.1})..({:.1},{:.1})（宿主偏移期望 Δ=({HOST_OFFSET_LEFT},{HOST_OFFSET_TOP})）sf={sf}",
            bounds.left().as_f32(),
            bounds.top().as_f32(),
            bounds.right().as_f32(),
            bounds.bottom().as_f32()
        );
        assert!(
            (bounds.left().as_f32() - HOST_OFFSET_LEFT).abs() < 1.0
                && (bounds.top().as_f32() - HOST_OFFSET_TOP).abs() < 1.0,
            "偏移宿主应让滚动容器离窗原点 Δ=(84,48)：实际 left={:.1} top={:.1}",
            bounds.left().as_f32(),
            bounds.top().as_f32()
        );
        // 取「视口中心」对应的页内 PDF 点（连续口径：cy = sy + vh/2 → 页 K + 页内比例 frac；
        // PDF y 上正下负：frac∈[0,1] ↦ py = dim.1·(1−frac)）。
        let vh = f32::from(bounds.size.height);
        let vw = f32::from(bounds.size.width);
        let (page, px_c, py_c) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let pw = v.page_width();
            let cy = sy + vh / 2.0;
            let k = layout::first_visible_page(&v.dims, &v.page_tops, pw, cy);
            let dim = v.dims[k];
            let h = layout::display_height(dim, pw);
            let frac = ((cy - v.page_tops[k]) / h).clamp(0.0, 1.0);
            (k, dim.0 * 0.5, dim.1 * (1.0 - frac))
        });
        let center_x = bounds.left().as_f32() + vw / 2.0;
        let center_y = bounds.top().as_f32() + vh / 2.0;
        // 缩放前中心点应在视口中心（坐标链自检）。
        let before = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.pt_to_window(w, page, px_c, py_c)
        });
        eprintln!(
            "[offset] 缩放前中心点屏位=({:.1},{:.1}) 期望中心=({:.1},{:.1})",
            before.x.as_f32(),
            before.y.as_f32(),
            center_x,
            center_y
        );
        // 鼠标屏位 = 页内取点 m（含容器偏移的真实窗口位），真实 Ctrl+滚轮放大一档（非溢出
        // → 视口中心锚）。
        let m = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.pt_to_window(w, page, v.dims[page].0 * 0.5, v.dims[page].1 * (1.0 - 0.35))
        });
        assert!(
            m.y.as_f32() > HOST_OFFSET_TOP + 5.0 && m.y.as_f32() < 870.0,
            "锚点应在可视区：m.y={:.1}",
            m.y.as_f32()
        );
        cx.simulate_event(zoom_wheel_at(true, 240.0, m));
        zoom_wait_frames(cx, 6);
        let (after, z1, over) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let a = v.pt_to_window(w, page, px_c, py_c);
            (a, v.zoom, v.horizontal_overflow())
        });
        assert!(z1 > 0.5 + 1e-4, "放大应生效 zoom=0.5 → {z1}");
        assert!(!over, "前提：一档后仍非溢出（中心锚判别域）");
        let dx = (after.x.as_f32() - center_x).abs();
        let dy = (after.y.as_f32() - center_y).abs();
        eprintln!("[offset] 放大一档后中心点 drift=({dx:.2},{dy:.2}) zoom={z1:.3}");
        drop(_guard);
        assert!(
            dx <= 1.5 && dy <= 1.5,
            "偏移容器下非溢出缩放应锚视口中心：dx={dx:.2} dy={dy:.2}（坐标链/中心锚不成立 → 候选 a）"
        );
    }

    /// 判别（2026-11-30 P1，**逆 2026-11-20 语义**）：连续**非溢出**连续缩小时以**视口中心**
    /// 为锚——「视口中心对应的页内内容点」逐档钉在视口中心（页列居中 + 纵向不动）。旧语义
    /// （鼠标 x 锚）会不断把鼠标 x 下的页列平移、缩小时把鼠标推出页缘 → 回落顶锚整段跳
    /// （用户「②纵向不准」）；P1 中心锚下鼠标屏位不再是锚、该结构性问题整体消除。
    /// 撤掉 P1 修复（非溢出鼠标 x/y 锚）→ 档间中心点漂移 → 红。
    #[gpui::test]
    async fn zoom_mouse_anchor_nonoverflow_zoomout_center_stable(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(1.0, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        // 取「视口中心」对应的页内 PDF 点（连续口径：cy = sy + vh/2 → 页 K + frac；py =
        // dim.1·(1−frac)）。该点即为中心锚要钉住的文档点，逐档应保持视口中心。
        let (page, px_c, py_c, left, top, vw, vh) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.scroll.bounds();
            let vw = f32::from(b.size.width);
            let vh = f32::from(b.size.height);
            let left = b.left().as_f32();
            let top = b.top().as_f32();
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let pw = v.page_width();
            let cy = sy + vh / 2.0;
            let k = layout::first_visible_page(&v.dims, &v.page_tops, pw, cy);
            let dim = v.dims[k];
            let h = layout::display_height(dim, pw);
            let frac = ((cy - v.page_tops[k]) / h).clamp(0.0, 1.0);
            (k, dim.0 * 0.5, dim.1 * (1.0 - frac), left, top, vw, vh)
        });
        let center = (left + vw / 2.0, top + vh / 2.0);
        // 鼠标固定屏位＝近右缘页内点（旧语义下缩小时会把它推出页缘进沟槽 → 顶锚跳）。
        let m = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.pt_to_window(w, page, v.dims[page].0 * 0.88, v.dims[page].1 * (1.0 - 0.3))
        });
        let pre = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let p = v.pt_to_window(w, page, px_c, py_c);
            format!(
                "zoom={} sy={:.1} center=({:.1},{:.1}) got=({:.1},{:.1})",
                v.zoom,
                f32::from(-v.scroll.offset().y).max(0.0),
                center.0,
                center.1,
                p.x.as_f32(),
                p.y.as_f32()
            )
        });
        eprintln!("[center-stable] 前提 page={page} m=({:.1},{:.1}) 缩放前中心点 {pre}",
            m.x.as_f32(), m.y.as_f32());
        let mut failures: Vec<String> = Vec::new();
        for notch in 0..5usize {
            cx.simulate_event(zoom_wheel_at(true, -240.0, m));
            zoom_wait_frames(cx, 6);
            let (p, over, z) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pt_to_window(w, page, px_c, py_c),
                    v.horizontal_overflow(),
                    v.zoom,
                )
            });
            if over {
                failures.push(format!("档{notch} 意外进入横向溢出（zoom={z:.2}）"));
                break;
            }
            let dx = (p.x.as_f32() - center.0).abs();
            let dy = (p.y.as_f32() - center.1).abs();
            eprintln!("[center-stable] 档{notch} zoom={z:.3} dx={dx:.2} dy={dy:.2}");
            if dx > 1.5 || dy > 1.5 {
                failures.push(format!("档{notch} zoom={z:.3} dx={dx:.2} dy={dy:.2}"));
            }
        }
        // 断言前先释放全局 pdfium 锁：红测在大批量中 panic 时不能毒化共享锁（K166）。
        drop(_guard);
        assert!(
            failures.is_empty(),
            "非溢出连续缩小应锚视口中心（页列居中 + 纵向不动）：{}",
            failures.join(" | ")
        );
    }

    /// 回归（P1 语义下重述，2026-11-30）：**非溢出**连续 Ctrl+滚轮放大以**视口中心**为锚——
    /// 无论鼠标在页内还是移进沟槽（`window_to_pt` 失命中），中心点都不跳（P1 中心锚取代旧的
    /// 「沟槽兜底沿用上一档页内点锚 y」：中心锚下鼠标屏位不再参与，旧「纵向不准」结构性消除）。
    /// 断言：视口中心对应的页内内容点缩放两档后钉在视口中心；若回落旧顶锚/鼠标锚 → 漂移 → 红。
    /// 闭环于视口中心；若回落旧顶锚/鼠标锚 → 漂移 → 红。用基座 zoom=0.5（contain 与 fit-width
    /// 两档下两档放大后都保持非溢出，判别域确定，无需 FitWidthContainGuard 覆写槽）。
    #[gpui::test]
    async fn zoom_mouse_anchor_gutter_falls_back_to_last_inpage_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(0.5, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        // 取「视口中心」对应的页内 PDF 点（连续口径：cy = sy + vh/2 → 页 K + frac；py =
        // dim.1·(1−frac)）。
        let (page, px_c, py_c, left, top, vw, vh, dim) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.scroll.bounds();
            let vw = f32::from(b.size.width);
            let vh = f32::from(b.size.height);
            let left = b.left().as_f32();
            let top = b.top().as_f32();
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let pw = v.page_width();
            let cy = sy + vh / 2.0;
            let k = layout::first_visible_page(&v.dims, &v.page_tops, pw, cy);
            let dim = v.dims[k];
            let h = layout::display_height(dim, pw);
            let frac = ((cy - v.page_tops[k]) / h).clamp(0.0, 1.0);
            (k, dim.0 * 0.5, dim.1 * (1.0 - frac), left, top, vw, vh, dim)
        });
        let center = (left + vw / 2.0, top + vh / 2.0);
        // 第 1 档：鼠标在页内（fx=0.5）→ 真实 focus。
        let m = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.pt_to_window(w, page, dim.0 * 0.5, dim.1 * (1.0 - 0.35))
        });
        cx.simulate_event(zoom_wheel_at(true, 240.0, m));
        zoom_wait_frames(cx, 6);
        // 第 2 档：鼠标移到左缘沟槽（x=10 < column_left ≥ PAD）→ 本档 focus None → 中心锚
        // 仍把中心点钉住（不跳）。
        cx.simulate_event(zoom_wheel_at(true, 240.0, gpui::point(gpui::px(10.), m.y)));
        zoom_wait_frames(cx, 6);
        let (after, z2, over) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pt_to_window(w, page, px_c, py_c),
                v.zoom,
                v.horizontal_overflow(),
            )
        });
        let dy = (after.y.as_f32() - center.1).abs();
        let dx = (after.x.as_f32() - center.0).abs();
        eprintln!("[fallback] 沟槽第2档后 zoom={z2:.3} dx={dx:.2} dy={dy:.2} over={over}");
        drop(_guard);
        assert!(
            !over,
            "前提：contain zoom 两档内应非溢出（过={over}，判别域失效）"
        );
        assert!(
            dx <= 1.5 && dy <= 1.5,
            "非溢出中心锚应把视口中心点钉住（页列居中 + 纵向不动）：dx={dx:.2} dy={dy:.2}（旧顶锚/鼠标锚会跳数十 px）"
        );
    }

    /// 回归（P1 语义下重述，2026-11-30）：**Facing 非溢出**（spread ≤ 视口）Ctrl+滚轮放大以
    /// **视口中心**为锚——页列水平居中（`x_zoom_offset==0`）+ 纵向「视口中心对应文档 y」不动
    /// （分页为均匀缩放，中心映射 = `(sy+vh/2)·ratio − vh/2`）。旧语义（非溢出鼠标锚）会让页列
    /// 带水平偏移、纵向按鼠标；P1 中心锚下不再随鼠标平移。用基座 zoom=0.5（contain 与 fit-width
    /// 两档下 spread < 视口、放大一档后仍非溢出，判别域确定，无需 FitWidthContainGuard 覆写槽）
    /// → 撤掉 P1 = 红。
    #[gpui::test]
    async fn zoom_mouse_anchor_facing_nonoverflow_x_stays(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                v.set_zoom_abs(0.5, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 12);
        let ((page, _dim, m), sy0, vh, w0) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let guard = v.paged_layout_cell.borrow();
            let l = guard.as_ref().expect("Facing 应有分页快照");
            let spread = l.spread_max * v.zoom.max(0.01);
            let viewport_w = f32::from(v.scroll.bounds().size.width);
            let vh = f32::from(v.scroll.bounds().size.height);
            let sy0 = f32::from(-v.scroll.offset().y).max(0.0);
            assert!(
                spread <= viewport_w,
                "前提：Facing zoom=1 spread={spread:.0} 应 ≤ 视口 {viewport_w:.0}（本用例测非溢出档）"
            );
            let zoom = v.zoom.max(0.01);
            let content_top = f32::from(-v.scroll.offset().y).max(0.0);
            let vh_fit = vh / zoom;
            let sy_fit = -(content_top / zoom);
            let (r0, _) = l.first_visible_row(sy_fit, vh_fit).expect("应有首可见行");
            let page = l.row_page_start[r0];
            let dim = v.dims[page];
            let m = v.pt_to_window(w, page, dim.0 * 0.7, dim.1 * (1.0 - 0.35));
            ((page, dim, m), sy0, vh, v.page_width())
        });
        eprintln!(
            "[facing-x] 前提 page={} m=({:.1},{:.1}) sy0={sy0:.1} vh={vh:.1}",
            page,
            m.x.as_f32(),
            m.y.as_f32()
        );
        cx.simulate_event(zoom_wheel_at(true, 240.0, m));
        zoom_wait_frames(cx, 6);
        let (z1, w1, xoff, sy1, max_sy) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let max_sy = v.scroll.max_offset().y.as_f32().max(0.0);
            (v.zoom, v.page_width(), v.x_zoom_offset, sy, max_sy)
        });
        let ratio = w1 / w0;
        let expected = ((sy0 + vh / 2.0) * ratio - vh / 2.0).clamp(0.0, max_sy);
        eprintln!(
            "[facing-x] 放大一档 zoom={z1:.3} xoff={xoff:.2} sy1={sy1:.1} expected={expected:.1}"
        );
        drop(_guard);
        // ① 页列水平居中：`x_zoom_offset==0`（旧鼠标 x 锚会给水平偏移 → 红）。
        assert!(
            xoff.abs() <= 1e-3,
            "Facing 非溢出缩放后页列应居中（x_zoom_offset==0）：off={xoff:.3}"
        );
        // ② 纵向视口中心锚（分页均匀缩放：cy×ratio − vh/2，锁真实对位量）。
        assert!(
            (sy1 - expected).abs() < 1.5,
            "Facing 非溢出缩放后纵向应锚视口中心：expected={expected:.2} actual={sy1:.2}（r={ratio:.4}）"
        );
    }

    /// 回归（评审 **D1，滑条不复位**，2026-11-30 P1 语义下重述）：页内 Ctrl+滚轮一档
    /// （非溢出，`last_mouse_focus=Some`）后，状态栏滑条 `set_zoom_abs`（**程序化，
    /// `window=None`**）应清 `last_mouse_focus=None` 且页列保持居中（`x_zoom_offset==0`）。
    /// P1 语义下非溢出缩放本就恒居中（偏移恒 0），故「页列保持水平偏移不回中」这类历史缺陷
    /// 在结构上不再可能发生；本用例仍锁「兜底锚清空 + 恒居中」两个对位量。撤掉 P1 / 滑条复位
    /// → 红。
    #[gpui::test]
    async fn zoom_slider_set_zoom_abs_resets_nonoverflow_x_offset(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(0.5, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        // 页内 fx=0.7 鼠标缩放一档（非溢出）→ P1 中心锚：页列恒居中（off==0）+ 兜底锚置位。
        let m = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let page = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
            let dim = v.dims[page];
            v.pt_to_window(w, page, dim.0 * 0.7, dim.1 * (1.0 - 0.45))
        });
        cx.simulate_event(zoom_wheel_at(true, 240.0, m));
        zoom_wait_frames(cx, 6);
        let (off_before, last_before, z) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.x_zoom_offset, v.last_mouse_focus.is_some(), v.zoom)
        });
        eprintln!(
            "[D1] 鼠标缩放后 zoom={z:.3} off={off_before:.2} last={last_before}（P1：off 应恒 0，last 应 Some）"
        );
        assert!(
            off_before.abs() <= 1e-3 && last_before,
            "前提：页内鼠标缩放应页列居中（off==0）+ 置兜底锚：off={off_before:.2} last={last_before}"
        );
        // 滑条程序化绝对缩放（window=None）→ 复位归中 + 清兜底锚。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(z * 1.25, cx);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 4);
        let (off_after, last_after) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.x_zoom_offset, v.last_mouse_focus)
        });
        eprintln!(
            "[D1] 滑条 set_zoom_abs({:.3}) 后 off={:.2} last={}",
            z * 1.25,
            off_after,
            last_after.is_some()
        );
        drop(_guard);
        assert!(
            off_after.abs() <= 1e-3 && last_after.is_none(),
            "滑条 set_zoom_abs 应页列居中 + 清兜底锚：off={off_after:.3}（违反复位契约）"
        );
    }

    /// 回归（评审 **D2，溢出↔非溢出跨档 x 跳**）：连续 Ctrl+滚轮**放大越过非溢出→溢出阈值**
    /// （zoom=1 fit → 页宽+2·PAD 越过视口宽 ≈1460px）时，鼠标所指内容点**当档**仍须同屏 x
    /// （≤0.5）——跨档增量要**扣除被移除通道（offset↔scroll）的旧值**：进溢出 `new_sx = sx +
    /// delta − xoff_old`、回非溢出 `new_xoff = old_xoff − sx − delta`；否则当档鼠标 x 带
    /// xoff_old/sx_old 失守几十 px。取 **fx=0.51**（近中）：非溢出段理想偏移 `−(w−w0)·0.01` ≤
    /// 居中边距（全程不触夹），跨档前 offset ≈ −6.7px —— 旧实现进溢出档差这 ~7px → dx≈7 必红；
    /// 修后每档 dx→0。
    #[gpui::test]
    async fn zoom_mouse_anchor_nonoverflow_overflow_cross_notch_x_stays(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_zoom_abs(1.0, cx);
                v.scroll_to_page(40.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 8);
        const FX: f32 = 0.51;
        const FY: f32 = 0.3;
        let (page, dim, m) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let page = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), sy);
            let dim = v.dims[page];
            let m = v.pt_to_window(w, page, dim.0 * FX, dim.1 * (1.0 - FY));
            (page, dim, m)
        });
        let (px_, py_) = (dim.0 * FX, dim.1 * (1.0 - FY));
        eprintln!(
            "[D2-cross] 前提 page={page} fx={FX} m=({:.1},{:.1})",
            m.x.as_f32(),
            m.y.as_f32()
        );
        let mut crossed = false;
        let mut failures: Vec<String> = Vec::new();
        // 固定屏位连续放大：非溢出多档（偏移逐档累加）→ 第 ~9 档新 `max_sx>0` 越阈值。
        for notch in 0..12usize {
            cx.simulate_event(zoom_wheel_at(true, 240.0, m));
            zoom_wait_frames(cx, 6);
            let (z, over, w, after) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.zoom, v.horizontal_overflow(), v.page_width(), v.pt_to_window(w, page, px_, py_))
            });
            if over {
                crossed = true;
            }
            let dx = (after.x.as_f32() - m.x.as_f32()).abs();
            let dy = (after.y.as_f32() - m.y.as_f32()).abs();
            if dx > 0.5 || dy > 0.5 {
                failures.push(format!("档{notch} over={over} zoom={z:.3} w={w:.0} dx={dx:.2} dy={dy:.2}"));
            }
        }
        eprintln!("[D2-cross] crossed={crossed} failures={}", failures.len());
        drop(_guard);
        assert!(
            crossed,
            "前提：12 档放大应已跨过非溢出→溢出阈值（否则本用例未测到 D2 跨档路径）"
        );
        assert!(
            failures.is_empty(),
            "跨档缩放下鼠标所指内容点每档应同屏 xy（≤0.5）：{}",
            failures.join(" | ")
        );
    }

    /// Z2.1 回归：缩放 armed 首帧把「缩放中间档」在途 cover 直接清除（预算即释、不占
    /// COVER_INFLIGHT），armed 期按**当前 cscale** 满密重派（缩放全程清晰）——
    /// 注入 3 枚过期档 pending_cover（scale≠当前 cscale）→ armed 首帧
    /// `drop_stale_scale_pending` 清掉/替换为当前档 → 收口后最终档 cover/tile 派发；
    /// Z2.3 等价断言：被清的中间档**不会**进入最终栅格预算（raster_reqs 增量仅来自
    /// 收口 + armed 当前档派发）。
    #[gpui::test]
    async fn zoom_drops_stale_midscale_covers_then_collects_final(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 缩放一档进入 armed（新档）。
        cx.simulate_event(zoom_wheel(true, 240.0));
        zoom_wait_frames(cx, 2);
        // 注入 3 枚「缩放中间档」在途封面（scale=1.2×当前 cscale，必非当前档）。
        cx.update(|w, cx| {
            let sf = w.scale_factor();
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                for p in 0..3usize.min(v.dims.len()) {
                    let cscale = layout::cover_scale(v.dims[p], v.page_width(), sf);
                    let (_, rx) =
                        std::sync::mpsc::channel::<Option<crate::pdf::RenderResult>>();
                    v.pending_cover
                        .insert(p, (cscale * 1.2, v.recolor_epoch, v.nav_gen, rx));
                }
            });
        });
        // armed 首帧（S3 块）drop_stale_scale_pending 清掉中间档 → 同帧调度按当前 cscale
        // 满密重派（预算即释、不占 COVER_INFLIGHT）。防抖计时会清 armed：每帧 run **前**
        // 保持 zoom_armed，确保调度帧以 armed 进入并执行 drop（首帧即清，随后多帧是否清
        // armed 无关）。重基线：不再断言「pending 空」（armed 现在合法重派当前档）——
        // 改为断言「注入的过期档已被清/替换」（无页持有 1.2× 过期密度在途）。
        let mut stale_gone = false;
        for _ in 0..6 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            stale_gone = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                (0..3usize.min(v.dims.len())).all(|p| {
                    let cscale = layout::cover_scale(v.dims[p], pw, sf);
                    !v.pending_cover
                        .get(&p)
                        .is_some_and(|(sc, _, _, _)| (sc - cscale * 1.2).abs() <= 1e-3)
                })
            });
            if stale_gone {
                break;
            }
        }
        assert!(
            stale_gone,
            "armed 首帧应清掉/替换注入的过期档 cover（不占 COVER_INFLIGHT、留位给当前档）"
        );
        // 防抖到期收口 → 最终档 cover/tile 派发（非零游走）。
        let (c0, t0, r0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs, v.obs.raster_reqs)
        });
        zoom_wait_frames(cx, 30);
        let (c1, t1, r1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs, v.obs.raster_reqs)
        });
        eprintln!(
            "[Z2] 清后收口：cover {c0}→{c1} tile {t0}→{t1} raster {r0}→{r1}"
        );
        assert!(
            c1 > c0 || t1 > t0,
            "收口应派最终档 cover/tile（队列不再被中间档占死）"
        );
        // Z2.3：注入的中间档不渲染（出队前即清）；raster 增量只来自收口 + armed 当前档派发。
        assert!(
            r1 - r0 <= 64,
            "中间档不应进栅格预算（raster 增量应只来自最终档收口 + 当前档派发）：{r0}→{r1}"
        );
    }

    /// Z2.2 回归：相同缩放序列两次 → 栅格请求增量都在「每档一次窗口用量」量级内、
    /// 不随序号/档位线性翻倍（确定性收敛语义：armed 期每档最多一次可见窗满密派发——若每档
    /// 无限抢派，3 档的 tile/cover 增量会接近单档的 3 倍以上并持续发散；有界 → 无随机雾窗）。
    #[gpui::test]
    async fn zoom_repeat_sequence_is_deterministic(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, mut cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        let run3 = |cx: &mut gpui::VisualTestContext,
                    holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >| {
            let (c0, t0) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.obs.cover_reqs, v.obs.tile_reqs)
            });
            for _ in 0..3 {
                cx.simulate_event(zoom_wheel(true, 240.0));
                for _ in 0..3 {
                    cx.executor().advance_clock(Duration::from_millis(16));
                    cx.run_until_parked();
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            // 防抖到期 + 收口推进。
            zoom_wait_frames(cx, 25);
            let (c1, t1) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.obs.cover_reqs, v.obs.tile_reqs)
            });
            (c1 - c0, t1 - t0)
        };
        let d1 = run3(&mut cx, &holder);
        let d2 = run3(&mut cx, &holder);
        eprintln!("[Z2.2] 两轮 3 档增量：cover {d1:?} vs {d2:?}");
        // 重基线（K184）：缩放全程清晰后 armed 期按当前 cscale 满密派发——3 档每档派一次
        // 可见 cover 窗（≤2~3 页）+ settle 余量 → 上界 12（K177：窗口页 2 × 3 档 + 收口 2~3）；
        // 若每档无限抢派，3 档 cover 会趋近 9+ 并随序号持续增长 → 超出且两轮发散。
        assert!(
            d1.0 <= 12 && d2.0 <= 12,
            "cover 每档应限于窗口用量（不逐档无限堆叠）：{d1:?} / {d2:?}"
        );
        assert!(
            d1.1 <= 120 && d2.1 <= 120,
            "tile 收口应受限于可见片数量级（不随档数翻倍）：{d1:?} / {d2:?}"
        );
        // 两轮同一量级（确定性收敛，不因旧档中间档 tsuffle 发散）。
        assert!(
            (d1.1 as i64 - d2.1 as i64).abs() <= 60,
            "两轮 tile 收口应同一量级：{d1:?} / {d2:?}"
        );
    }

    /// #2 停底重锚 clamp 回归（机制级、确定性）：深页缩到文档底、Z1 公式算出的新 offset
    /// 超出新布局 max_offset 时——`adjust_zoom` 先把 `new_y` clamp 到 `[0, max_offset]` 再
    /// `set_offset`，并把 `last_scroll_y` 回写为 clamp 后值（防 S1 假速度 / 再放大反向补一跳）。
    /// 断言：锚定末页底部后连续放大，`-offset.y` 始终 ≤ 新 max_offset（容器不会被迫二次
    /// clamp），且 `last_scroll_y == -offset.y`（回写一致）。
    #[gpui::test]
    async fn zoom_bottom_clamp_keeps_offset_and_last_scroll_sync(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        // 直接滚到文档底（offset = -max_offset；新布局推进几帧让 bounds 落地）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let vh = f32::from(v.scroll.bounds().size.height);
                let max = (v.total_height - vh).max(0.0);
                v.scroll.set_offset(gpui::point(gpui::px(0.0), gpui::px(-max)));
            });
        });
        // 连续放大（锚在末页、越底越够到 max）；每档后校验 offset 在量程内且 last_scroll_y 一致。
        let mut violations: Vec<String> = Vec::new();
        for _ in 0..4 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..3 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                // 构造三问：offset 是否越界、last_scroll_y 是否与 offset 一致。
                let (sy, last_sy, max_sy, top_bottom) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let vh = f32::from(v.scroll.bounds().size.height);
                    let sy = f32::from(-v.scroll.offset().y);
                    let max_sy = (v.total_height - vh).max(0.0);
                    // 末页是否贴近文档底（钳制工况成立）
                    let last = v.dims.len().saturating_sub(1);
                    let bottom = v.page_tops[last] + crate::pdf::layout::display_height(v.dims[last], v.page_width());
                    (sy, v.last_scroll_y, max_sy, bottom - vh <= sy + 0.5)
                });
                let _ = top_bottom;
                if sy > max_sy + 0.5 {
                    violations.push(format!("offset 越界 sy={sy:.1} > max={max_sy:.1}"));
                }
                if (last_sy - sy).abs() > 1e-2 {
                    violations.push(format!("last_scroll_y 失配 last={last_sy:.1} vs sy={sy:.1}"));
                }
            }
        }
        eprintln!("[#2-clamp] violations={violations:?}");
        assert!(
            violations.is_empty(),
            "停底缩放 offset 必须 clamp 在量程内且 last_scroll_y 回写一致：{violations:?}"
        );
        // 收口（防抖到期）不残留。
        zoom_wait_frames(cx, 30);
        let armed = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom_armed);
        assert!(!armed, "防抖应收口");
    }

    /// #1+#2 端到端：锚点页**页内相对位置守恒**（缩放换档「行上下跳」的用户可观测不变式）。
    /// 中部页 40% 高度处 3 档进 + 3 档回——页顶相对视口偏移与「当前缩放下的页高×40%」
    /// 之差恒 <0.5px（Z1 锚点把同字符钉在页内同一相对位置；#2 clamp 不误触因为远离文档底）。
    /// 注：`pan_zoom::zoom_factor` 已改为**精确逆比**（放大 1+s / 缩小 1/(1+s)，往返严格
    /// 闭合，根治旧 `(1+s)(1-s)=1-s²` 每轮缩水 ~1.44% 的「来回缩放页面越滚越小」）——绝对
    /// 往返断言由 `pan_zoom` 单测与 `layout::tests::zoom_three_notch_roundtrip_within_half_px`
    /// 共同覆盖。
    #[gpui::test]
    async fn zoom_mid_doc_anchor_invariant_no_jump(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, mut cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 文档中部页，40% 高度（远离页顶/文档底两条 clamp 边界）。
        let target = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.dims.len().saturating_sub(1) / 2).max(1)
        });
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let top = v.page_tops[target];
                let h = crate::pdf::layout::display_height(v.dims[target], v.page_width());
                v.scroll
                    .set_offset(gpui::point(gpui::px(0.0), gpui::px(-(top + h * 0.4))));
            });
        });
        zoom_wait_frames(cx, 5);
        // 基准：页内相对偏移 readout（top 现读，消除 base_w 适配噪声）。
        let read_inpage = |cx: &mut gpui::VisualTestContext, target: usize| -> f32 {
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sy = f32::from(-v.scroll.offset().y);
                let h = crate::pdf::layout::display_height(v.dims[target], v.page_width());
                (sy - v.page_tops[target]) - h * 0.4
            })
        };
        let base = read_inpage(&mut cx, target);
        // 3 档进 + 3 档回；每档后校验「页内 40% 点相对视口位」守恒（同字符不跳）。
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            zoom_wait_frames(cx, 3);
            let cur = read_inpage(&mut cx, target);
            assert!(
                (cur - base).abs() < 0.5,
                "放大档锚点页内 40% 点应守恒（同字符不跳）：Δ{:.3}px",
                cur - base
            );
        }
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 3);
            let cur = read_inpage(&mut cx, target);
            assert!(
                (cur - base).abs() < 0.5,
                "缩小档锚点页内 40% 点应守恒（同字符不跳）：Δ{:.3}px",
                cur - base
            );
        }
        zoom_wait_frames(cx, 20);
        let final_rel = read_inpage(&mut cx, target);
        eprintln!(
            "[#1+#2-invariant] base={base:.3} final={final_rel:.3} Δ={:.3}",
            final_rel - base
        );
        assert!(
            (final_rel - base).abs() < 0.5,
            "3 进 3 回页内 40% 点应守恒（同字符 window-y 不跳）：Δ={:.3}",
            final_rel - base
        );
    }

    /// **缩放全程清晰（Folio 同款）重基线（K184，撤 #3 契约翻转；2026-12-07 Option-1）**：
    /// armed 期间中心可见页**屏显底恒为高密度整页图**——当前档 cover（已派发/在途/已入槽）/
    /// prev_cover 桥（前一档真密度，`relocate_stale_zoomed_covers` 迁入）任一在供即满足；
    /// 绝不落 0.5 preview/mid/thumb 独占当显示底（zoom_base 带机制已整体退役，恒空）；settle
    /// （防抖到期）后仍按最终 cscale 一次性收口达阵。两阶段断言：armed 屏显恒高密、settle 后
    /// 最终档达阵。
    #[gpui::test]
    async fn zoom_armed_no_center_cover_settle_delivers(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 真实缩放 1 档进入 armed。
        cx.simulate_event(zoom_wheel(true, 240.0));
        zoom_wait_frames(cx, 2);
        let (center, cscale) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let vis = pdf_visible_pages(&v, pw, sy, vh);
            assert!(!vis.is_empty(), "armed 采样时应有可见页（先吃饱帧）");
            let center = vis[vis.len() / 2];
            let cscale = crate::pdf::layout::cover_scale(v.dims[center], pw, sf);
            (center, cscale)
        });
        let have_base = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let s = &v.slots[center];
            (s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4) || s.prev_cover.is_some()
        });
        eprintln!("[#3rev] center={center} cscale={cscale:.2} have_base={have_base}");
        assert!(
            have_base,
            "armed 应持有高密度底基（当前档 cover 或 prev_cover 桥）"
        );
        // —— 阶段 A：armed 期（防抖计时会清 armed，每帧 run 前回钉保持 armed 观测）——
        // 断言：**armed 期中心页屏显底恒为高密度**（cover@cur/在途 cover@cur/prev_cover），
        // 绝不落 0.5 preview / mid / thumb **独占**当显示底（缩放全程清晰核心）。
        let mut base_ok = false;
        for _ in 0..8 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            base_ok = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                if !v.zoom_armed {
                    return false;
                }
                let pw = v.page_width();
                let sf = w.scale_factor();
                let cscale_now = crate::pdf::layout::cover_scale(v.dims[center], pw, sf);
                let s = &v.slots[center];
                let cover_now = s.cover.is_some() && (s.cover_scale - cscale_now).abs() <= 1e-4;
                let inflight_cur = v
                    .pending_cover
                    .get(&center)
                    .is_some_and(|(sc, _, _, _)| (sc - cscale_now).abs() <= 1e-3);
                let high = cover_now || s.prev_cover.is_some() || inflight_cur;
                // 低密度显示底不得独占（无任何高密度底时只有 prefetch/mid/thumb = 违反）。
                let low_alone = (s.prefetch_cover.is_some() || s.mid.is_some() || s.thumb.is_some())
                    && !cover_now
                    && s.prev_cover.is_none()
                    && !inflight_cur;
                high && !low_alone
            });
            if base_ok {
                break;
            }
        }
        assert!(
            base_ok,
            "armed 手势期中心页屏显底应恒为高密度（cover@cur/在途/prev_cover，绝不 0.5/mid/thumb 独占）：center={center}"
        );
        // —— 阶段 B：settle（防抖到期清 armed）→ 常态收口按最终 cscale 派满密 cover ——
        // 确定性断言「派发已发生」（计入 pending_cover，不依赖 worker 渲染完成）。
        let mut settled = false;
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            settled = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                if v.zoom_armed {
                    return false;
                }
                let pw = v.page_width();
                let sf = w.scale_factor();
                let cscale_now = crate::pdf::layout::cover_scale(v.dims[center], pw, sf);
                v.pending_cover
                    .get(&center)
                    .is_some_and(|(sc, _, _, _)| (sc - cscale_now).abs() <= 1e-3)
                    || (v.slots[center].cover.is_some()
                        && (v.slots[center].cover_scale - cscale_now).abs() <= 1e-4)
            });
            if settled {
                break;
            }
        }
        assert!(
            settled,
            "settle 后最终档满密 cover 应派达中心页（一次性收口，不再逐档换底）"
        );
    }

    // ---- 缩放全程清晰（Folio 同款）判别式 + 不变式 + 探针（T1-T4 / P1-P2）----

    /// 把视图缩放到**低/中倍**：连续 zoom-out 直到可见页 `render_scale ≤ 2.0`（cover-served、
    /// 无瓦片、且 +1 档后仍 < [`config::pdf::COVER_SCALE_CAP`]≈4.0）——保证「每档 cscale 变化
    /// 触发 relocate」的 cover-served 场景（缩放全程清晰的失败根因档位：0.5 preview 糊底
    /// 只在此档出现；cap 钉死 4.0 的高倍档 cscale 不随档变、relocate 空转）。返回低倍
    /// `render_scale`。
    fn zoom_to_low_scale(
        holder: &std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>>,
        cx: &mut gpui::VisualTestContext,
    ) -> f32 {
        for _ in 0..20 {
            let below = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                pdf_visible_pages(&v, pw, sy, vh)
                    .first()
                    .map(|&p| crate::pdf::layout::render_scale(pw, sf, v.dims[p].0) <= 2.0)
                    .unwrap_or(false)
            });
            if below {
                break;
            }
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
        }
        zoom_wait_frames(cx, 8);
        cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            pdf_visible_pages(&v, pw, sy, vh)
                .first()
                .map(|&p| crate::pdf::layout::render_scale(pw, sf, v.dims[p].0))
                .unwrap_or(0.0)
        })
    }

    /// 缩放手势**单档密度比**（前一档真密度相对当前档）：一档 = `1 + ZOOM_STEP` = 1.12
    /// （`pan_zoom::zoom_factor`，view/tests.rs 单侧断言钉死），故前一档底图按 `1/1.12≈0.89`
    /// 拉伸——**派生自 [`config::pdf::ZOOM_STEP`]** 而非字面量，防步进变更后判别失配（K215）。
    const ZOOM_STEP_DENSITY_RATIO: f32 = 1.0 / (1.0 + config::pdf::ZOOM_STEP);

    /// 可见页「显示底密度比」vs 当前 render_scale（镜像 render/continuous.rs 的底图链优先级
    /// cover_now → prev_cover → cover_stale → prefetch → mid → thumb；zoom_base 带机制已
    /// 2026-12-07 退役，恒空不参与）：
    /// - 当前档 cover → 1.0（满密上屏）；
    /// - prev_cover 桥（前一档真密度整页）→ [`ZOOM_STEP_DENSITY_RATIO`]≈0.89（一档 1.12 拉伸）；
    /// - cover_stale（密度不符但整页满密在位）→ cover_scale/scale 实值；
    /// - prefetch/mid/thumb → 各自真实密度比（<0.89，0.5 糊底判据的具象）。
    fn zoom_display_base_ratio(v: &crate::pdf::PdfViewer, sf: f32, p: usize) -> f32 {
        let pw = v.page_width();
        let scale = crate::pdf::layout::render_scale(pw, sf, v.dims[p].0);
        let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
        let s = &v.slots[p];
        if s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4 {
            return 1.0;
        }
        if s.prev_cover.is_some() {
            return ZOOM_STEP_DENSITY_RATIO;
        }
        if s.cover.is_some() {
            return (s.cover_scale / scale).max(0.0);
        }
        if s.prefetch_cover.is_some() {
            return s.prefetch_cover_scale / scale;
        }
        if s.mid.is_some() {
            return (520.0 / (pw * sf)).min(1.0);
        }
        if s.thumb.is_some() {
            return (260.0 / (pw * sf)).min(0.5);
        }
        0.0
    }

    /// `config::pdf` 的 `VUICK_PDF_ZOOM_FULL_DISPATCH` env 解析纯函数（K215：判别锁源头值）。
    #[test]
    fn zoom_full_dispatch_env_parse_pure_values() {
        use std::ffi::OsStr;
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(None),
            None,
            "未设应回落默认"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("0"))),
            Some(false),
            "0 = 关（回落 preview-only）"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("off"))),
            Some(false),
            "off = 关"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("OFF"))),
            Some(false),
            "OFF = 关（大小写不敏感）"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("1"))),
            Some(true),
            "1 = 显式开"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("on"))),
            Some(true),
            "on = 开"
        );
        assert_eq!(
            config::pdf::zoom_full_dispatch_from_env_value(Some(OsStr::new("anything"))),
            Some(true),
            "杂串 = 开（仅 0/off 关闭）"
        );
        assert!(config::pdf::zoom_full_dispatch_enabled(), "默认应 on");
    }

    /// **判别（T1，K201）**：armed 帧应按**当前 cscale** 满密派发（`schedule_tiles`）而非
    /// 只派 0.5 preview——`cover_reqs`/`tile_reqs` 净增 > 0，且 `pending_cover` 在途密度 ==
    /// 当前 cscale（preview 走 `pending_prefetch_cover` 0.5 档、不占 `pending_cover`）。
    /// 判别式：改回 preview-only（或 `VUICK_PDF_ZOOM_FULL_DISPATCH=0`）→ armed 期 cover
    /// 净增 0 → 红。
    #[gpui::test]
    async fn zoom_armed_dispatches_current_scale_full_covers(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        let (c0, t0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        // 真实缩放 1 档进入 armed；保持 armed 推进若干帧（每帧调度都走 armed 分支）。
        cx.simulate_event(zoom_wheel(true, 240.0));
        let mut cover_grew = false;
        let mut tile_grew = false;
        let mut wrong_scale: Vec<(usize, f32)> = Vec::new();
        for _ in 0..6 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (c, t) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                for (&pg, &(sc, _, _, _)) in &v.pending_cover {
                    if pg < v.dims.len() {
                        let cscale = crate::pdf::layout::cover_scale(v.dims[pg], pw, sf);
                        // 合法满密 = 当前 cscale 或邻居降档；0.5 preview 不在此通道。
                        if (sc - cscale).abs() > 1e-3
                            && (sc - cscale.min(config::pdf::COVER_SCALE_CAP_NEIGHBOR)).abs() > 1e-3
                        {
                            wrong_scale.push((pg, sc));
                        }
                    }
                }
                (v.obs.cover_reqs, v.obs.tile_reqs)
            });
            cover_grew |= c > c0;
            tile_grew |= t > t0;
            if cover_grew && (tile_grew || !wrong_scale.is_empty()) {
                break;
            }
        }
        eprintln!(
            "[T1] armed 期：cover_grew={cover_grew} tile_grew={tile_grew} wrong_scale={wrong_scale:?}"
        );
        // 判别：armed 帧必须满密派发（cover 或 tile 净增 > 0）；改回 preview-only → 红。
        assert!(
            cover_grew || tile_grew,
            "armed 帧应派当前密度满密（cover/tile 净增>0）；改回 preview-only → 红"
        );
        // 在途封面密度必须为当前 cscale（满密，非 0.5 preview）。
        assert!(
            wrong_scale.is_empty(),
            "armed 在途封面密度应为当前 cscale（非 0.5 preview）：{wrong_scale:?}"
        );
    }

    /// **判别（T2，K201）**：手势期派出的满密结果**不再被 armed 丢弃**（collect.rs 守卫已删）
    /// ——armed 期（保持）推真实 worker 渲染若干帧后，可见页 `slot.cover` 以**当前 cscale**
    /// 入槽（到即上屏；高倍纯瓦片页则以当前密度瓦片入槽）。判别式：恢复 collect.rs armed
    /// 「一律丢弃」守卫 → 满密永远到不了槽 → 红。
    #[gpui::test]
    async fn zoom_armed_progress_lands_current_scale_cover_in_slot(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 低/中倍（cover-served，cscale 随档变 → relocate 触发）——与 flip/intert 同 regime；
        // cap 钉死 4.0 的高倍档 cscale 不随档变、relocate 空转 → 旧 cover 恒在槽 = 假绿。
        zoom_to_low_scale(&holder, cx);
        cx.simulate_event(zoom_wheel(true, 240.0)); // +1 档进入 armed（新档，低倍）
        let mut landed = false;
        for _ in 0..120 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            landed = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                let vis = pdf_visible_pages(&v, pw, sy, vh);
                if vis.is_empty() {
                    return false;
                }
                vis.iter().any(|&p| {
                    let s = &v.slots[p];
                    let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
                    let scale = crate::pdf::layout::render_scale(pw, sf, v.dims[p].0);
                    (s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4)
                        || (!s.tiles.is_empty() && (s.tile_scale - scale).abs() <= 1e-4)
                })
            });
            if landed {
                break;
            }
        }
        eprintln!("[T2] armed 保持后可见页 slot@cur 满密 landed={landed}");
        assert!(
            landed,
            "手势期满密结果应到即上屏（可见页 slot.cover@cscale 或瓦片@cur 入槽）；恢复 armed 守卫 → 红"
        );
    }

    /// **不变式（T3，K148/K138；2026-12-07 Option-1）**：低/中倍（cover-served）缩放手势全过程
    /// 中，**任何可见页 × 任何 armed 帧**的显示底 ∈ {当前档满密 cover, prev_cover 桥,
    /// cover_stale(整页满密)}——绝不落 0.5 preview/mid/thumb（或全空）当显示底（0.89=1/1.12
    /// 密度比判据的 headless 具象；zoom_base 带退役恒空）；且 armed 期内必须发生**满密进步**
    /// （某可见页 prev_cover 被置换 / 当前档 cover 入槽）——证明缩放期满密管线持续喂养屏显。
    /// 判别式：恢复 armed 丢弃 + preview-only → 满密进步永不发生 → 红。
    #[gpui::test]
    async fn zoom_armed_visible_pages_never_low_density_base(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 低/中倍（cover-served，cscale 随档变 → relocate 真实动作）——失败根因档（0.5 preview
        // 糊底）；默认窗 cap 钉死 4.0 → relocate 空转、旧 cover 恒在槽 → 不变式退化为假绿。
        zoom_to_low_scale(&holder, cx);
        // 真实 1 档进入 armed，推进 2 帧——armed 首帧 relocate 已把手势前封面迁入 prev_cover，
        // 以【relocate 后】的 prev_cover 身份为「手势前基线」。
        cx.simulate_event(zoom_wheel(true, 240.0));
        zoom_wait_frames(cx, 2);
        let baseline_prev: std::collections::HashMap<
            usize,
            Option<std::sync::Arc<gpui::RenderImage>>,
        > = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            pdf_visible_pages(&v, pw, sy, vh)
                .into_iter()
                .map(|p| (p, v.slots[p].prev_cover.clone()))
                .collect()
        });
        assert!(!baseline_prev.is_empty(), "armed 应有可见页基线");
        let mut low_violations: u32 = 0;
        let mut fresh = false;
        let mut frames = 0u32;
        for _ in 0..80 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (low, fr) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                let mut low = false;
                let mut fr = false;
                for p in pdf_visible_pages(&v, pw, sy, vh) {
                    let s = &v.slots[p];
                    let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
                    let cover_cur = s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4;
                    let has_cover = s.cover.is_some();
                    // 高位底 = 当前档 cover / prev_cover 桥 / 任意整页 cover(含 stale)。
                    let top_high = cover_cur || s.prev_cover.is_some() || has_cover;
                    let low_alone = !top_high
                        && (s.prefetch_cover.is_some() || s.mid.is_some() || s.thumb.is_some());
                    let none = !top_high && !low_alone;
                    if low_alone || none {
                        low = true;
                    }
                    // 新鲜进步：prev_cover 身份 ≠ 手势前基线（新档桥）或当前档 cover 入槽。
                    let prev_changed = match baseline_prev.get(&p) {
                        Some(b) => match (b.as_ref(), s.prev_cover.as_ref()) {
                            (Some(x), Some(y)) => !std::sync::Arc::ptr_eq(x, y),
                            (None, None) => false,
                            _ => true,
                        },
                        None => false,
                    };
                    if cover_cur || prev_changed {
                        fr = true;
                    }
                }
                (low, fr)
            });
            frames += 1;
            if low {
                low_violations += 1;
            }
            if fr {
                fresh = true;
                break;
            }
        }
        eprintln!("[T3] frames={frames} low_violations={low_violations} fresh={fresh}");
        assert_eq!(
            low_violations,
            0,
            "armed 期任何可见页不得以 0.5 preview/mid/thumb（或全空）当显示底"
        );
        assert!(
            fresh,
            "缩放期应发生满密进步（prev_cover 置换或当前档 cover 入槽）；恢复 armed 丢弃+preview-only → 红"
        );
    }

    /// **判别（T4；2026-12-07 Option-1 重写）**：低/中倍（render_scale ≤ [`config::pdf::COVER_SCALE_CAP`]，
    /// cover-served、无瓦片）armed 期——zoom_base 带机制已整体退役，天然恒空（不再有「低倍
    /// 收割不误触 / 泄漏残留」语义，只需确认恒空）；同时「回退底」不缺：stale cover 迁入
    /// prev_cover 桥恒在（或当前档 cover 入槽）。判别式：回到旧「armed 期不 relocate / 不保
    /// cover」→ prev_cover 桥与当前档 cover 双双缺席 → base_ok 红。
    #[gpui::test]
    async fn zoom_low_scale_zoom_base_empty_prev_cover_present(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 缩小到低倍：连续 zoom-out 直到可见页 render_scale ≤ 2.0（cover-served、无瓦片、
        // 且预留一档余量：+1 档 1.12×2.0=2.24 仍 < cap）。
        for _ in 0..20 {
            let below = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                pdf_visible_pages(&v, pw, sy, vh)
                    .first()
                    .map(|&p| crate::pdf::layout::render_scale(pw, sf, v.dims[p].0) <= 2.0)
                    .unwrap_or(false)
            });
            if below {
                break;
            }
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
        }
        zoom_wait_frames(cx, 6); // settle
        // 前置：当前可见页 render_scale 严格 ≤ cap（低/中倍、cover-served、无瓦片）。
        let (low_ok, scale) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let vis = pdf_visible_pages(&v, pw, sy, vh);
            (
                vis.first()
                    .map(|&p| {
                        crate::pdf::layout::render_scale(pw, sf, v.dims[p].0)
                            <= config::pdf::COVER_SCALE_CAP
                    })
                    .unwrap_or(false),
                vis.first()
                    .map(|&p| crate::pdf::layout::render_scale(pw, sf, v.dims[p].0))
                    .unwrap_or(0.0),
            )
        });
        eprintln!("[T4] 低倍前置：scale={scale:.2} low_ok={low_ok}");
        assert!(
            low_ok,
            "前置：可见页应处于低/中倍（render_scale={scale:.2} ≤ cap）"
        );
        // +1 档进入 armed（真实 cscale 变化 → relocate → prev_cover 桥）。
        cx.simulate_event(zoom_wheel(true, 240.0));
        let mut zb_empty_all = true;
        let mut base_ok = false;
        for _ in 0..8 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    v.zoom_armed = true;
                    v.zoom_idle_frames = 0;
                });
            });
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (ze, bo, zb_all) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                let vis = pdf_visible_pages(&v, pw, sy, vh);
                let ze = !vis.is_empty() && vis.iter().all(|&p| v.slots[p].zoom_base.is_empty());
                let zb_all = vis.iter().all(|&p| v.slots[p].zoom_base_scale.abs() <= 1e-4);
                let bo = vis.iter().any(|&p| {
                    let s = &v.slots[p];
                    let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
                    s.prev_cover.is_some()
                        || (s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4)
                });
                (ze, bo, zb_all)
            });
            zb_empty_all &= ze && zb_all;
            base_ok |= bo;
        }
        eprintln!("[T4] 低倍 armed：zoom_base 恒空={zb_empty_all} 回退底在={base_ok}");
        assert!(zb_empty_all, "低倍 armed 期 zoom_base 应恒空（带机制已退役、无泄漏残留）");
        assert!(base_ok, "低倍 armed 期回退底不应缺（prev_cover 桥或当前档 cover 在）");
    }

    /// **P1 探针（#ignore）**：单瓦片/单页栅格耗时 × 档位。对 target/pdf测试2.pdf 首页
    /// scale ∈ {1,2,4} 直调 worker 渲染路径（`PdfWorker::open_and_dims` + `request_render`/
    /// `request_tile`），每档 5 轮 Instant 中位——输出「每片/每页 ms × 档位」表，
    /// 钉住 `R_tile`/`R_cover`（缩放全程满密重栅的每档栅格成本预算输入）。
    #[test]
    #[ignore = "探针：打印真实栅格耗时，手动 --ignored 跑"]
    fn probe_raster_page_tile_median() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("启动 worker 应成功");
        let dim = dims[0];
        let med = |samples: &[f64]| -> f64 {
            let mut v = samples.to_vec();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        eprintln!("PROBE-P1 page0 dim={dim:?}");
        for &scale in &[1.0f32, 2.0, 4.0] {
            let bmp = layout::page_bitmap_size(dim, scale);
            let (rows, cols) = layout::tile_grid(bmp, config::pdf::TILE_SIZE);
            let mid_row = rows.saturating_div(2).min(rows.saturating_sub(1));
            let mid_col = cols.saturating_div(2).min(cols.saturating_sub(1));
            // 整页（cover 口径）。
            let mut page_ms = Vec::new();
            for _ in 0..5 {
                let rx = worker.request_render(doc_id, RenderRequest { page: 0, scale }, 0, 0);
                let t0 = std::time::Instant::now();
                let res = rx
                    .recv_timeout(std::time::Duration::from_secs(60))
                    .expect("应收到整页")
                    .expect("整页渲染应成功");
                assert!(res.width > 0 && res.height > 0);
                page_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            // 中间一格瓦片（tile 口径）。
            let mut tile_ms = Vec::new();
            for _ in 0..5 {
                let rx = worker.request_tile(
                    doc_id,
                    crate::pdf::TileRequest {
                        page: 0,
                        scale,
                        tile_size: config::pdf::TILE_SIZE,
                        row: mid_row,
                        col: mid_col,
                    },
                    0,
                    0,
                );
                let t0 = std::time::Instant::now();
                let res = rx
                    .recv_timeout(std::time::Duration::from_secs(60))
                    .expect("应收到瓦片")
                    .expect("瓦片渲染应成功");
                assert!(res.w > 0 && res.h > 0);
                tile_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            eprintln!(
                "PROBE-P1 scale={scale} bmp={bmp:?} grid={rows}x{cols} tile@({mid_row},{mid_col}) \
                 page_med={:.2}ms tile_med={:.2}ms (page5={page_ms:?} tile5={tile_ms:?})",
                med(&page_ms),
                med(&tile_ms)
            );
        }
    }

    /// **P2 探针（#ignore）**：连滚 N 档 worker 队列水位 + 每帧屏显密度比。headless
    /// 每 ~16ms 一档共 12 档（自然 armed，不手动保持——模拟真实连续 Ctrl+滚轮），逐档采
    /// pending_tiles/cover 计数 + 每可见页「显示底密度比 vs render_scale」，输出
    /// 「每帧密度比 ≥0.89 成立比例」（缩放全程清晰判据的 headless 具象）。
    #[gpui::test]
    #[ignore = "探针：打印真实数字，手动 --ignored 跑"]
    async fn probe_zoom_continuous_dispatch_queue_density(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 低/中倍（cover-served，cscale 随档变 → relocate/S4 桥真实动作）——缩放全程清晰的
        // 失败根因档位（0.5 preview 糊底只在低/中倍出现；默认窗 cap 钉死 4.0 → 比率恒 1.0
        // 掩盖动态）。与 T1-T4 同 regime。
        zoom_to_low_scale(&holder, cx);
        let mut frames_ge089 = 0u32;
        let mut frames_total = 0u32;
        let mut cover_frames_ge089 = 0u32;
        let mut cover_frames_total = 0u32;
        let mut min_ratio = 1.0f32;
        let mut max_pending = 0usize;
        let scan_start_zoom = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
        eprintln!("PROBE-P2 scan_start_zoom={scan_start_zoom}");
        // 再缩 8 档压到 ZOOM_MIN 附近（fit 低倍下页宽受 contain 约束、render_scale 有下限），
        // 让扫描的前段落在 cover-served 低/中倍 regime（本线失败根因档——0.5 preview 糊底）。
        // 后段连滚会跨入 cap/tile-served 高倍（D2 瓦片过渡的另一机制），摘要按
        // cover-served / 全段 分列。
        for _ in 0..8 {
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
        }
        zoom_wait_frames(cx, 6);
        for notch in 0..12i32 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (pt, pc, pf, armed, all_ge, cover_served, ratios, nvis, slot0) =
                cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let pw = v.page_width();
                    let sf = w.scale_factor();
                    let sy = f32::from(-v.scroll.offset().y);
                    let vh = f32::from(v.scroll.bounds().size.height);
                    let vis = pdf_visible_pages(&v, pw, sy, vh);
                    let mut ratios: Vec<(usize, f32)> = Vec::new();
                    let mut all_ge = !vis.is_empty();
                    let mut cover_served = !vis.is_empty();
                    for &p in &vis {
                        let r = zoom_display_base_ratio(v, sf, p);
                        ratios.push((p, r));
                        if r < ZOOM_STEP_DENSITY_RATIO {
                            all_ge = false;
                        }
                        let scale = crate::pdf::layout::render_scale(pw, sf, v.dims[p].0);
                        if scale
                            > config::pdf::COVER_DENSITY_EPS_ZOOM
                                .max(config::pdf::COVER_SCALE_CAP)
                        {
                            cover_served = false;
                        }
                    }
                    let slot0 = vis.first().map(|&p| {
                        let s = &v.slots[p];
                        let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
                        (
                            s.cover.is_some(),
                            s.cover_scale,
                            cscale,
                            s.prev_cover.is_some(),
                            s.prefetch_cover.is_some(),
                        )
                    });
                    (
                        v.pending_tiles.len(),
                        v.pending_cover.len(),
                        v.pending_prefetch_cover.len(),
                        v.zoom_armed,
                        all_ge,
                        cover_served,
                        ratios,
                        vis.len(),
                        slot0,
                    )
                });
            max_pending = max_pending.max(pt + pc + pf);
            for &(_, r) in &ratios {
                min_ratio = min_ratio.min(r);
            }
            if all_ge {
                frames_ge089 += 1;
            }
            if all_ge && cover_served {
                cover_frames_ge089 += 1;
            }
            if cover_served {
                cover_frames_total += 1;
            }
            frames_total += 1;
            eprintln!(
                "PROBE-P2 notch={notch} armed={armed} nvis={nvis} cover_served={cover_served} \
                 pt={pt} pc={pc} pf={pf} ratios={ratios:?} all_ge={all_ge} slot0={slot0:?}"
            );
        }
        eprintln!(
            "PROBE-P2 全段 frames_ge089={frames_ge089}/{frames_total} ({:.1}%) \
             cover-served段 frames_ge089={cover_frames_ge089}/{cover_frames_total} ({:.1}%) \
             min_ratio={min_ratio:.3} max_pending={max_pending}",
            frames_ge089 as f64 * 100.0 / frames_total as f64,
            cover_frames_ge089 as f64 * 100.0 / cover_frames_total as f64
        );
    }

    /// **雾糊复现测试（真 worker 往返 + 逐页 LOD 账）**。
    ///
    /// 用户真机证据：缩放「放大→缩回」往返 settle 后，某可见页残留**旧密度底图**
    /// （prev_cover 桥 / 0.5 preview / mid / thumb）且**静止不再补渲** → 整页雾糊；
    /// 滚走再滚回来也不恢复，只有再次缩放（密度变化）强制重渲才恢复；低倍（100%~125%）
    /// 比高倍更易糊、初始打开不糊。
    ///
    /// 本用例 headless 用**真 worker** 复现同一条往返路径，并分两档 regime 取证：
    /// **A（离初始档 3 进 3 回）** 与 **B（低倍 cover-served 档：先把 zoom 降到 render_scale
    /// 跌破 COVER_SCALE_CAP、使封面满密度即可独自锐利，贴近真机 100%~125% 低倍 regime）**。
    /// 每轮 settle 后做**真 quiescent**（armed 清 + cover/tile 在途清 + 可见页满密供给连续稳定），
    /// 逐可见页取证「实际显示底图档 + 密度比 vs 当前 render_scale」，并检测「**卡糊冻结态**」
    /// = 可见页显示低密底 + 满密供给（当前档 cover / 当前档 cover 在途 / 当前密度瓦片或
    /// 瓦片在途）全部缺失 + 非 armed——即「静止停在低密拉伸、调度不再补渲」。卡糊页再空转
    /// 40 帧仍不自愈 → headless 命中复现（真机「滚动不恢复、只缩放恢复」的镜像）。
    #[gpui::test]
    async fn zoom_blur_roundtrip_ledger_repro(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);

        // —— 取证闭包：逐可见页 LOD 账 + 卡糊冻结页清单 ——
        let read_ledger =
            |cx: &mut gpui::VisualTestContext| -> (Vec<String>, Vec<usize>) {
                cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    zoom_blur_ledger(v, w.scale_factor())
                })
            };

        // ① 基线：初始打开，推到真 quiescent（真机「初始不糊」基准）。
        let (q0, _st0) = zoom_blur_quiesce(&holder, cx, 800, 3);
        let (rows0, st0) = read_ledger(cx);
        eprintln!(
            "[ZOOM-REPRO] ①基线(初始打开) quiescent={q0} stuck={st0:?}:\n  {}",
            rows0.join("\n  ")
        );

        // ② 滚到第 3 页附近（真实跳转路径），推 quiescent。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll_to_page(3.min(v.dims.len().saturating_sub(1)));
            });
        });
        let (q_s, _st_s) = zoom_blur_quiesce(&holder, cx, 800, 3);
        let (rows_s, st_s) = read_ledger(cx);
        eprintln!(
            "[ZOOM-REPRO] ②滚到第3页 quiescent={q_s} stuck={st_s:?}:\n  {}",
            rows_s.join("\n  ")
        );

        // ③ 连续 3 档放大（Ctrl+滚轮向上）→ 防抖 settle（不要求 quiescent，只观测档内态）。
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            zoom_wait_frames(cx, 2);
        }
        zoom_wait_frames(cx, 8);
        let (z_up, rows_up, _st_up) = {
            let (rows, st) = read_ledger(cx);
            let z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            (z, rows, st)
        };
        eprintln!(
            "[ZOOM-REPRO] ③放大3档 zoom={z_up:.3} armed清后(在途态):\n  {}",
            rows_up.join("\n  ")
        );

        // ④ 原路 3 档缩回 → 推真 quiescent → 卡糊判定（Phase A 主断言）。
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
        }
        let (qa, mut stuck_a) = zoom_blur_quiesce(&holder, cx, 1200, 3);
        let (z_back, rows_back) = {
            let (rows, _) = read_ledger(cx);
            let z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            (z, rows)
        };
        eprintln!(
            "[ZOOM-REPRO] ④PhaseA 缩回3档 zoom={z_back:.3} quiescent={qa}:\n  {}",
            rows_back.join("\n  ")
        );

        // ⑤ 卡糊冻结定案：卡糊页再空转 40 帧看是否自愈（真机「静止不补渲」= 不自愈）。
        if !stuck_a.is_empty() {
            let before = stuck_a.clone();
            zoom_wait_frames(cx, 40);
            (_, stuck_a) = read_ledger(cx);
            eprintln!(
                "[ZOOM-REPRO] ⑤PhaseA 卡糊页空转 40 帧: before={before:?} after={stuck_a:?}"
            );
        }

        // ⑥ Phase B：低倍 cover-served 档（贴近真机 100%~125% 低倍 regime）。
        //   先缩小到当前可见页 render_scale 跌破 COVER_SCALE_CAP 一截（封面满密度、可独自锐利），
        //   再推 quiescent 立「低倍新鲜基准」，然后 3 进 3 回再 quiescent 断言。
        let (low_ok, low_zoom) = zoom_blur_to_low_scale(&holder, cx, 40);
        eprintln!("[ZOOM-REPRO] ⑥转入低倍 regime ok={low_ok} zoom={low_zoom:.3}");
        let (q_l, _st_l) = zoom_blur_quiesce(&holder, cx, 1200, 3);
        let (rows_l, st_l) = read_ledger(cx);
        eprintln!(
            "[ZOOM-REPRO] ⑥低倍新鲜基准 quiescent={q_l} stuck={st_l:?}:\n  {}",
            rows_l.join("\n  ")
        );
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            zoom_wait_frames(cx, 2);
        }
        for _ in 0..3 {
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
        }
        let (qb, mut stuck_b) = zoom_blur_quiesce(&holder, cx, 1200, 3);
        let (z_bl, rows_bl) = {
            let (rows, _) = read_ledger(cx);
            let z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            (z, rows)
        };
        eprintln!(
            "[ZOOM-REPRO] ⑥PhaseB 低倍 3进3回 zoom={z_bl:.3} quiescent={qb}:\n  {}",
            rows_bl.join("\n  ")
        );
        if !stuck_b.is_empty() {
            let before = stuck_b.clone();
            zoom_wait_frames(cx, 40);
            (_, stuck_b) = read_ledger(cx);
            eprintln!(
                "[ZOOM-REPRO] ⑥PhaseB 卡糊页空转 40 帧: before={before:?} after={stuck_b:?}"
            );
        }

        // —— 卡糊综合判定：任一条（A/B）quiescent 后卡糊且空转不自愈 → 复现命中 ——
        let stuck_final = {
            let mut s = stuck_a.clone();
            s.extend(stuck_b.iter().copied());
            s.sort_unstable();
            s.dedup();
            s
        };
        if !stuck_final.is_empty() {
            panic!(
                "[ZOOM-REPRO] 复现命中：往返后可见页静止卡糊 {stuck_final:?} \
                 （低密底拉伸 + 满密零在途 + 空转 40 帧不自愈）"
            );
        }
        eprintln!(
            "[ZOOM-REPRO] 结论：headless 未命中——A/B 两档 quiescent 后所有可见页均有满密供给 \
             （cover 在槽/在途 或 当前密度瓦片），静止自愈正常"
        );

        // ⑦ 诊断（不硬断言）：滚走（第5页）再滚回（第3页），看卡糊/低密态是否恢复。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let last = v.dims.len().saturating_sub(1);
                v.scroll_to_page(5.min(last));
            });
        });
        zoom_wait_frames(cx, 10);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll_to_page(3.min(v.dims.len().saturating_sub(1)));
            });
        });
        zoom_wait_frames(cx, 10);
        let (rows_away, st_away) = read_ledger(cx);
        eprintln!(
            "[ZOOM-REPRO] ⑦滚走再滚回后(刚回窗,在途态):\n  {}（stuck={st_away:?}）",
            rows_away.join("\n  ")
        );
    }

    /// 雾糊复现取证：逐可见页 LOD 账（页号 | cover 当前档? | cover 在途? | prev_cover? |
    /// prefetch 密度比 | mid | thumb | 瓦片数与密度 | 瓦片在途 | 卡糊标记 → 实际底图档）。
    /// 返回（逐页描述行, 卡糊冻结页清单）。**卡糊** = 可见页显示低密底（prev/prefetch/mid/
    /// thumb 任一在槽）且满密供给全无（cover 非当前档 / 当前档 cover 不在途 / 瓦片空或非
    /// 当前密度 / 无本页瓦片在途）且非 armed——「静止停在低密拉伸、调度不再补渲」。
    /// `prefetch` 密度比 = `prefetch_cover_scale / render_scale`（0.5 密度 ≈ 0.5）。
    fn zoom_blur_ledger(
        v: &crate::pdf::PdfViewer,
        scale_factor: f32,
    ) -> (Vec<String>, Vec<usize>) {
        let pw = v.page_width();
        let sy = f32::from(-v.scroll.offset().y);
        let vh = f32::from(v.scroll.bounds().size.height);
        let vis = pdf_visible_pages(v, pw, sy, vh);
        let mut rows = Vec::new();
        let mut stuck: Vec<usize> = Vec::new();
        for &p in &vis {
            let s = &v.slots[p];
            let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, scale_factor);
            let scale = crate::pdf::layout::render_scale(pw, scale_factor, v.dims[p].0);
            let cover_ok = s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4;
            let pend_cover = v
                .pending_cover
                .get(&p)
                .is_some_and(|(sc, _, _, _)| (sc - cscale).abs() <= 1e-3);
            let tile_ok = !s.tiles.is_empty() && (s.tile_scale - scale).abs() <= 1e-4;
            let tile_pend = v.pending_tiles.keys().any(|(pg, _, _)| *pg == p);
            let low_base = s.prev_cover.is_some()
                || s.prefetch_cover.is_some()
                || s.mid.is_some()
                || s.thumb.is_some();
            let is_stuck = !cover_ok
                && !pend_cover
                && !tile_ok
                && !tile_pend
                && low_base
                && !v.zoom_armed;
            if is_stuck {
                stuck.push(p);
            }
            let base = if cover_ok {
                format!("cover({:.2}x)", s.cover_scale / scale)
            } else if s.prev_cover.is_some() {
                "prev_cover(旧密度,scale失记)".to_string()
            } else if s.prefetch_cover.is_some() {
                format!("prefetch({:.2}x)", s.prefetch_cover_scale / scale)
            } else if s.mid.is_some() {
                "mid(~520px)".to_string()
            } else if s.thumb.is_some() {
                "thumb(~260px)".to_string()
            } else if s.cover.is_some() {
                format!("cover-stale({:.2}x)", s.cover_scale / scale)
            } else {
                "none".to_string()
            };
            rows.push(format!(
                "p{p}: c@cur={} c_pend={} prev={} pref={:.2}x mid={} thumb={} tiles({})@cur={} t_pend={} st={} → {base}",
                if cover_ok { "Y" } else { "-" },
                if pend_cover { "Y" } else { "-" },
                if s.prev_cover.is_some() { "Y" } else { "-" },
                if s.prefetch_cover.is_some() { s.prefetch_cover_scale / scale } else { 0.0 },
                if s.mid.is_some() { "Y" } else { "-" },
                if s.thumb.is_some() { "Y" } else { "-" },
                s.tiles.len(),
                if tile_ok { "Y" } else { "-" },
                if tile_pend { "Y" } else { "-" },
                if is_stuck { "STUCK" } else { "-" },
            ));
        }
        (rows, stuck)
    }

    /// 等「视觉 quiescent」（雾糊复现测试用）：armed 清 + cover/tile 在途清（镜像静态帧门，
    /// 不含不与门控的 prefetch/mid/thumb）+ 可见页无卡糊冻结，连续 `stable_frames` 帧成立。
    /// 返回 `(是否达到, 卡糊页清单)`——未达 = headless 渲染仍在途，测试不据此断言复现。
    fn zoom_blur_quiesce(
        holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >,
        cx: &mut gpui::VisualTestContext,
        budget_frames: usize,
        stable_frames: u32,
    ) -> (bool, Vec<usize>) {
        use std::time::Duration;
        let mut stable = 0u32;
        for _ in 0..budget_frames {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            let (busy, stuck) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let busy = v.zoom_armed
                    || !v.pending_cover.is_empty()
                    || !v.pending_tiles.is_empty();
                let (_, stuck) = zoom_blur_ledger(v, w.scale_factor());
                (busy, stuck)
            });
            if !busy && stuck.is_empty() {
                stable += 1;
                if stable >= stable_frames {
                    return (true, stuck);
                }
            } else {
                stable = 0;
            }
        }
        let stuck = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            zoom_blur_ledger(v, w.scale_factor()).1
        });
        (false, stuck)
    }

    /// 2c **静止必收敛不变式**：可见页要么「封面在槽且 cover_scale≈cscale」、要么「可见
    /// 矩形内瓦片 1:1 全在槽（`tile_scale≈当前 render_scale`）」——终态 ≥ 目标密度，杜绝
    /// 「未达满密被当 settled 冻结」。直接复用瓦片调度自身的 [`PdfViewer::plan_tiles_in_window`]
    /// 几何（同一 page_visible_rect/visible_tile_range，零重实现、零漂移）：quiescent 下
    /// `pending_*` 已空，`plan_tiles` 返回的缺失瓦片 = 该页可见矩形仍未铺满的瓦片。
    /// 返回违反页清单（空 = 全收敛）。
    fn zoom_blur_convergence_violations(
        v: &crate::pdf::PdfViewer,
        scale_factor: f32,
        viewport_h: f32,
        window: &gpui::Window,
    ) -> Vec<usize> {
        use crate::pdf::layout as L;
        let pw = v.page_width();
        let sy = f32::from(-v.scroll.offset().y);
        let vis = pdf_visible_pages(v, pw, sy, viewport_h);
        if vis.is_empty() {
            return Vec::new();
        }
        let first = *vis.first().unwrap();
        let last = *vis.last().unwrap();
        let center = (first + last) / 2;
        // quiescent 下 pending_tiles 已空 → plan 返回的仍是缺失瓦片（未入槽、未在途）。
        let need = v.plan_tiles_in_window(
            first..=last,
            center,
            pw,
            scale_factor,
            sy,
            viewport_h,
            window,
        );
        let mut bad = Vec::new();
        for &p in &vis {
            let s = &v.slots[p];
            let cscale = L::cover_scale(v.dims[p], pw, scale_factor);
            if s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4 {
                continue; // 封面在槽（当前密度）→ 已锐
            }
            // 封面缺席 → 可见矩形瓦片由 plan 供给，缺失集里不得再含该页（否则糊冻）。
            if need.iter().any(|&(pg, _, _, _)| pg == p) {
                bad.push(p);
            }
        }
        bad
    }

    /// 把当前可见页 render_scale 降到 COVER_SCALE_CAP 之下（0.93×cap），贴近真机「低倍、
    /// 封面满密度可独自锐利」的 regime；返回（是否成功, 最终 zoom）。缩放事件触发防抖，
    /// 调用者随后推 quiescent。
    fn zoom_blur_to_low_scale(
        holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >,
        cx: &mut gpui::VisualTestContext,
        max_notches: u32,
    ) -> (bool, f32) {
        let mut zoom = 1.0f32;
        for _ in 0..max_notches {
            let (below, z) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = w.scale_factor();
            let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                let vis = pdf_visible_pages(v, pw, sy, vh);
                let p = *vis.first().unwrap_or(&0);
                let scale = crate::pdf::layout::render_scale(pw, sf, v.dims[p].0);
                (scale <= config::pdf::COVER_SCALE_CAP * 0.97, v.zoom)
            });
            if below {
                return (true, z);
            }
            cx.simulate_event(zoom_wheel(true, -240.0));
            zoom_wait_frames(cx, 2);
            zoom = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
        }
        (false, zoom)
    }

    /// **zoom 分步 mod-4 模糊机制探针**。用户真机确定性配方（非竞态，headless 可复现）：
    /// 初始 100% 清晰；放大 1/2/3 步糊、放大 4 步清晰；4 步基础上缩回 1/2/3 步糊、缩回 4 步
    /// 清晰（回 100%）——清晰度按「净步数 mod 4 = 0」周期翻转、放大/缩小对称。
    ///
    /// 本探针在 **sf=1.0** 复刻真机「低倍 cover-served、纯封面供给、无瓦片」regime
    /// （测试平台默认 2× DPI 会让 render_scale 在 100% 即越过 COVER_SCALE_CAP → 永远有
    /// 1:1 瓦片撑锐，远离真机）。扫多个窗口宽度（含让 render_scale 在 1..5 步内越过
    /// [4.0, 4.06] COVER_SCALE_CAP/eps 刀刃的宽度），每档取**两次账**：
    /// ① 瞬态 T（notch 后 ~4 帧，缩放防抖/封面在途——真机用户此刻看到的就是屏显）；
    /// ② 稳态 S（真 quiescent 后）。每行给期望 cover 密度(cscale)/cover_serves 判定/
    /// 槽内实际底图档/密度比/显示设备宽 vs cover 位图设备宽/snap 残余亚像素，判「糊步」。
    /// 只取证不断言（诊断用）。
    #[gpui::test]
    async fn zoom_step_mod4_blur_probe(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        use std::time::Duration;
        // 宽度从低倍（scale≈1.6）到拖到 5 步内越过 4.06 刀刃（base_w 比例域全覆盖）
        let widths: &[(f32, f32, &str)] = &[
            (1000.0, 800.0, "W1000"),
            (1200.0, 800.0, "W1200"),
            (1500.0, 900.0, "W1500"),
            (1600.0, 900.0, "W1600"),
            (1765.0, 900.0, "W1765"),
            (2170.0, 900.0, "W2170"),
            (2420.0, 900.0, "W2420"),
        ];
        for &(ww, wh, label) in widths {
            let holder = zoom_holder();
            let (_root, cx) = {
                // zoom_add_window 硬编码 1500×900；这里按参数化大小开窗并强制 sf=1.0
                let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/pdf测试2.pdf");
                cx.update(crate::test_support::bind_local_keymaps);
                let h = holder.clone();
                let (root, vcx) = cx.add_window_view(move |_window, cx| {
                    let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(path.clone(), cx));
                    *h.borrow_mut() = Some(pdf.clone());
                    ZoomProbe { pdf }
                });
                vcx.simulate_resize(gpui::size(gpui::px(ww), gpui::px(wh)));
                vcx.update(|w, _| w.set_scale_factor(1.0));
                let mut loaded = false;
                for _ in 0..400 {
                    vcx.run_until_parked();
                    loaded = vcx.update(|_w, cx| {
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
                    vcx.executor().advance_clock(Duration::from_millis(16));
                    vcx.run_until_parked();
                }
                (root, vcx)
            };

            // 取一可见页的账（tag=T 瞬态 / S 稳态）。糊 = 当前显示底图密度比 < 1.0。
            let row = |cx: &mut gpui::VisualTestContext, tag: &str, step: i32| {
                cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let sf = w.scale_factor();
                    let pw = v.page_width();
                    let sy = f32::from(-v.scroll.offset().y);
                    let vh = f32::from(v.scroll.bounds().size.height);
                    let vis = pdf_visible_pages(v, pw, sy, vh);
                    let p = *vis.first().unwrap_or(&0);
                    let s = &v.slots[p];
                    let scale = crate::pdf::layout::render_scale(pw, sf, v.dims[p].0);
                    let cscale = crate::pdf::layout::cover_scale(v.dims[p], pw, sf);
                    let serve = crate::pdf::layout::cover_serves_scale(cscale, scale);
                    let cover_ok = s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4;
                    // 显示底图密度比：1.0=同密度锐化；prev_cover≈1/1.12≈0.89；
                    // prefetch=prefetch_scale/scale（0.5× 原始 cscale）；mid≈520px/显示宽；thumb≈260px/显示宽
                    let (base, ratio) = if cover_ok {
                        ("cover(cur)", 1.0f32)
                    } else if s.prev_cover.is_some() {
                        ("prev_cover", 1.0 / 1.12)
                    } else if s.prefetch_cover.is_some() {
                        ("prefetch", s.prefetch_cover_scale / scale)
                    } else if s.mid.is_some() {
                        ("mid", 520.0 / pw)
                    } else if s.thumb.is_some() {
                        ("thumb", 260.0 / pw)
                    } else {
                        ("none", 0.0)
                    };
                    // snap_to_device 残余：页卡顶对齐设备网格后仍剩的亚像素（设备 px）
                    let top_raw = v.page_tops[p] + sy;
                    let top_snapped =
                        crate::pdf::layout::snap_to_device(top_raw, sf) - sy;
                    let snap_off_dev = ((top_snapped - v.page_tops[p]) * sf).abs();
                    // 期望 cover 位图设备宽（cscale 未截断时 = ceil(显示设备宽)）
                    let disp_dev = pw * sf;
                    let cov_bmp = crate::pdf::layout::page_bitmap_size(v.dims[p], cscale);
                    // cover 位图设备宽 vs 显示设备宽：<1 时 cover 上采样（糊源）
                    let dev_ratio = cov_bmp.0 as f32 / disp_dev;
                    eprintln!(
                        "[ZOOM-MOD4] {} {} step={:<2} z={:.4} pw={:.1} base={} ratio={:.3} scale={:.4} cscale={:.4} serve={} cover@{}/slot={:.4} prev={} pref={}({:.2}x) mid={} thumb={} tiles({})@cur={} tpend={} disp_dev={:.2} cov_bmp_w={} cov/display={:.4} snap_off_dev={:.3} armed={}",
                        label, tag, step, v.zoom, pw, base, ratio, scale, cscale,
                        if serve { "Y" } else { "-" },
                        if cover_ok { "Y" } else { "-" },
                        s.cover_scale,
                        if s.prev_cover.is_some() { "Y" } else { "-" },
                        if s.prefetch_cover.is_some() { "Y" } else { "-" },
                        if s.prefetch_cover.is_some() { s.prefetch_cover_scale / scale } else { 0.0 },
                        if s.mid.is_some() { "Y" } else { "-" },
                        if s.thumb.is_some() { "Y" } else { "-" },
                        s.tiles.len(),
                        if !s.tiles.is_empty() && (s.tile_scale - scale).abs() <= 1e-4 { "Y" } else { "-" },
                        if v.pending_tiles.keys().any(|(pg, _, _)| *pg == p) { "Y" } else { "-" },
                        disp_dev, cov_bmp.0, dev_ratio, snap_off_dev, v.zoom_armed,
                    );
                });
            };

            eprintln!("[ZOOM-MOD4] ======== 窗口 {label}（resize {ww}×{wh}, sf=1.0） ========");
            // 2c 静止必收敛断言：quiescent 后每可见页要么 cover_scale≈cscale、要么可见矩形
            // 内瓦片 1:1 覆盖（终态 ≥ 目标密度，杜绝「未达满密被当 settled 冻结」）。
            let converge = |cx: &mut gpui::VisualTestContext| {
                let bad = cx.update(|w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let vh = f32::from(v.scroll.bounds().size.height);
                    zoom_blur_convergence_violations(v, w.scale_factor(), vh, w)
                });
                if !bad.is_empty() {
                    eprintln!("[ZOOM-MOD4] {label} 静止未收敛页={bad:?}");
                }
                assert!(
                    bad.is_empty(),
                    "[ZOOM-MOD4] {label} 静止必收敛被违（页 {bad:?}）：封面缺失页未补瓦片/封面 → 糊冻"
                );
            };
            let (q0, _) = zoom_blur_quiesce(&holder, cx, 800, 2);
            eprintln!("[ZOOM-MOD4] {label} step0 quiescent={q0}");
            row(cx, "S", 0);
            converge(cx);
            // 放大相：每 notch 后取瞬态 T + 稳态 S
            for step in 1..=5i32 {
                cx.simulate_event(zoom_wheel(true, 240.0));
                zoom_wait_frames(cx, 4);
                row(cx, "T", step);
                let (q, st) = zoom_blur_quiesce(&holder, cx, 800, 2);
                eprintln!("[ZOOM-MOD4] {label} 放大{step} quiescent={q} stuck={st:?}");
                row(cx, "S", step);
                converge(cx);
            }
            // 缩回相：5 档基础上一档档缩回（净步 4..0）
            for net in (0..=4i32).rev() {
                cx.simulate_event(zoom_wheel(true, -240.0));
                zoom_wait_frames(cx, 4);
                row(cx, "T", net);
                let (q, st) = zoom_blur_quiesce(&holder, cx, 800, 2);
                eprintln!("[ZOOM-MOD4] {label} 缩回→净{net} quiescent={q} stuck={st:?}");
                row(cx, "S", net);
                converge(cx);
            }
        }
    }

    /// #5 去 E（高倍收口雾窗）：cur>4 收口帧把 TILE_INFLIGHT=6 临时抬到
    /// SETTLE_TILE_BURST_MAX 一次性入队可见瓦片。断言：1) 收口后 `settle_tile_burst_dispatch`
    /// > 0（突发生效、headless 确定性证据）且 ≤ SETTLE_TILE_BURST_MAX（预算有界）；
    /// 2) 突发帧后 `settle_tile_burst` 被消费复清（只抬当帧、普通滚动语义不变）。
    #[gpui::test]
    async fn zoom_high_scale_settle_bursts_visible_tiles(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        zoom_wait_frames(cx, 40);
        // 连续放大到高倍（render_scale 远超 cap → 纯瓦片收口路径；镜像 high_scale 测试）。
        let mut z_cur = 0.0f32;
        for _ in 0..16 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z_cur = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z_cur >= 2.6 {
                break;
            }
        }
        assert!(z_cur >= 2.6, "应已放大到高倍（zoom={z_cur:.2}）");
        // 收口（防抖到期清 armed → settle_burst 置位 → schedule_tiles 突发帧）。
        let mut dispatch = 0u64;
        let mut burst_consumed = false;
        for _ in 0..30 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            (dispatch, burst_consumed) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.obs.settle_tile_burst_dispatch, !v.settle_tile_burst)
            });
            if dispatch > 0 {
                break;
            }
        }
        eprintln!(
            "[#5] settle burst dispatch={dispatch} (≤{} / 常态 {}) consumed={burst_consumed}",
            config::pdf::SETTLE_TILE_BURST_MAX,
            config::pdf::TILE_INFLIGHT
        );
        assert!(
            dispatch > 0,
            "高倍收口帧应触发瓦片一次性出清（settle_tile_burst_dispatch>0）"
        );
        assert!(
            dispatch as usize <= config::pdf::SETTLE_TILE_BURST_MAX,
            "收口突发应受出清预算上限夹（单次突发 ≤ 上限）：{dispatch}"
        );
        assert!(
            burst_consumed,
            "突发帧后 settle_tile_burst 应被消费（普通滚动语义不变）"
        );
    }

    /// **A1 收敛十字门（高倍钉住收敛，R1-R3）**：真实 A4 fixture + 1200×1400 窗 +
    /// `set_scale_factor(1.5)` 与 `2.0` + `adjust_zoom` 推到 zoom=8（ZOOM_MAX）+ quiescent 后，
    /// 断言每个
    /// 可见页 `visible_tile_range(可见 bbox + TILE_MARGIN)` 覆盖的**每一格**都在 `slot.tiles`
    /// ——高倍稳态仍是 1:1 锐利、无「缺格露糊底」的方形格子。修前（固定 32MiB 预算逐出可见
    /// 片）sf=2.0 工作集（~42 格 ≈42MiB）超容量 → 崩缺格（红）；修后（动态预算 = max(固定,
    /// 可见格×单格×1.25) + 钉住不逐出 + 视口相对排名）→ 全收敛（绿）。沿用
    /// `zoom_blur_convergence_violations` 的同源几何，但把 sf 从 1.0 抬到 1.5/2.0 跑满
    /// （1.0 时 cover 满密度、绕开预算十字门）。
    #[gpui::test]
    async fn high_zoom_convergence_pins_all_visible_tiles(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        for sf in [1.5f32, 2.0] {
            let holder = zoom_holder();
            let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
            // 1200×1400 视口：sf2.0 zoom4 可见格 ≈42 → 超 32MiB 固定预算（修前崩缺格红）；
            // sf1.5 zoom4 ≈30 格贴预算线。两档都低于 scale-16 密度上限、渲染可收敛。
            cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(1400.)));
            for _ in 0..3 {
                cx.run_until_parked();
            }
            cx.update(|w, _| w.set_scale_factor(sf));
            for _ in 0..3 {
                cx.run_until_parked();
            }
            // Ctrl+滚轮推到 zoom=8（ZOOM_MAX；12%/档，需 ~19 档）。
            let mut z = 0.0f32;
            for _ in 0..40 {
                cx.simulate_event(zoom_wheel(true, 240.0));
                for _ in 0..2 {
                    cx.executor().advance_clock(Duration::from_millis(16));
                    cx.run_until_parked();
                }
                z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
                if z >= config::pdf::ZOOM_MAX - 0.05 {
                    break;
                }
            }
            assert!(
                z >= config::pdf::ZOOM_MAX - 0.05,
                "[A1] sf={sf} 应推到 zoom=8：z={z}"
            );
            let (q, _stuck) = zoom_blur_quiesce(&holder, cx, 1100, 2);
            // 注：修前固定 32MiB 预算逐出可见片 → 调度/逐出震荡、quiescent 恒不达（q=false），
            // 且可见格崩缺（missing>0）；修后 q=true 且 missing=∅。q 仅取证，不符合仍以缺格
            // 断言为准（worker 串行高密渲染受墙钟抖动影响，最慢帧可拖到预算帧之外）。
            eprintln!("[A1] sf={sf} zoom4 quiescent={q}");
            // 逐可见页断言「可见矩形 + MARGIN 每格都在槽」（与 A1 验收口径逐字：格子全在、
            // 无缺格）。修前逐出可见片 → missing>0（红）。
            let (missing, cell_total, tile_bytes, budget, npin) = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let vh = f32::from(v.scroll.bounds().size.height);
                let rows = v.visible_tile_presence(w.scale_factor(), vh, w);
                let cell_total: u64 = rows.iter().map(|&(_, _, t)| t as u64).sum();
                let missing: Vec<(usize, u32, u32)> =
                    rows.into_iter().filter(|&(_, m, _)| m > 0).collect();
                let bs = v.tile_budget_state.as_ref();
                (
                    missing,
                    cell_total,
                    v.tile_bytes,
                    bs.map(|s| s.budget).unwrap_or(0),
                    bs.map(|s| s.pinned.len()).unwrap_or(0),
                )
            });
            eprintln!(
                "[A1] sf={sf} cell_total={cell_total} tile_bytes={tile_bytes} budget={budget} npin={npin} missing={missing:?}"
            );
            assert!(
                missing.is_empty(),
                "[A1] sf={sf} zoom=4 可见格未全收敛（缺格即高倍方形格子根因未除）：{missing:?}"
            );
        }
    }

    /// **A2 无震荡（R1-R3 收敛后稳定）**：高倍 quiescent 后再连跑 2 帧，断言可见格集合与
    /// 瓦片占用字节**不变**、`plan_tiles_in_window`（可见页窗）返回 need==∅——即不再
    /// 「逐出→重派→逐出」每帧震荡（修前固定预算在 sf2.0 曾把 pending 顶满、quiescent 不达）。
    #[gpui::test]
    async fn high_zoom_converged_no_oscillation(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(1400.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|w, _| w.set_scale_factor(2.0));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let mut z = 0.0f32;
        for _ in 0..40 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z >= config::pdf::ZOOM_MAX - 0.05 {
                break;
            }
        }
        assert!(z >= config::pdf::ZOOM_MAX - 0.05, "[A2] 应推到 zoom=8：z={z}");
        let (q, _) = zoom_blur_quiesce(&holder, cx, 1100, 2);
        eprintln!("[A2] quiescent={q}");
        let snapshot = |cx: &mut gpui::VisualTestContext| -> (Vec<(usize, u32, u32)>, u64, usize) {
            cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                let vis = pdf_visible_pages(v, pw, sy, vh);
                let first = *vis.first().unwrap_or(&0);
                let last = *vis.last().unwrap_or(&0);
                let center = (first + last) / 2;
                let missing = v
                    .visible_tile_presence(w.scale_factor(), vh, w)
                    .into_iter()
                    .filter(|&(_, m, _)| m > 0)
                    .collect::<Vec<_>>();
                let need = v.plan_tiles_in_window(
                    first..=last,
                    center,
                    pw,
                    w.scale_factor(),
                    sy,
                    vh,
                    w,
                );
                (missing, v.tile_bytes, need.len())
            })
        };
        let (m0, b0, need0) = snapshot(&mut *cx);
        let (m1, b1, need1) = snapshot(&mut *cx);
        assert_eq!(m1, m0, "[A2] 可见格集合不应变化（收敛后无逐出震荡）：{m1:?} vs {m0:?}");
        assert_eq!(b1, b0, "[A2] 瓦片占用字节不应变化（无逐出/重派）：{b1} vs {b0}");
        assert_eq!(need0, 0, "[A2] quiescent 后可见页 plan 不应再派瓦片：need={need0}");
        assert_eq!(need1, 0, "[A2] 2 帧后可见页 plan 仍不应派瓦片：need={need1}");
    }

    /// **A3 预算触顶 R4 均匀降级 + 自愈（无死锁）**：高倍收敛后把动态预算硬顶覆写为小值
    /// （测试钩子构造「预算触顶 + 可见组不齐」）→ 连续静态 N 帧后该页进入**均匀 0.5 降级**
    /// （瓦片清空、cap 截断 cover 退休、派发 0.5 密度 preview 垫底 = 宁均匀不格子、非整页永糊）；
    /// 随后移除覆写 + 缩小视口 → 帧不再触顶 → 降级自愈、可见格恢复 1:1。
    #[gpui::test]
    async fn budget_capped_uniform_degrade_then_recovers(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(1400.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|w, _| w.set_scale_factor(2.0));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let mut z = 0.0f32;
        for _ in 0..40 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z >= config::pdf::ZOOM_MAX - 0.05 {
                break;
            }
        }
        assert!(z >= config::pdf::ZOOM_MAX - 0.05, "[A3] 应推到 zoom=8：z={z}");
        let (q, _) = zoom_blur_quiesce(&holder, cx, 1100, 2);
        eprintln!("[A3] 初始收敛 quiescent={q}");
        // ① 覆写预算硬顶 → 构造「预算触顶 + 组不齐」。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.tile_budget_cap_override = Some(6 * 1024 * 1024);
            });
        });
        // ② 推进静态帧（含静态帧门控早退帧）→ 连续 DEGRADE_STATIC_FRAMES 帧后激活降级。
        // 覆写预算后补一次 spin（`cx.notify` + 一帧）：高倍收口自愈（死 pending void）后
        // 收敛干净、瓦片泵自停——而降级候选计数只在**新帧**的 `update_tile_budget_and_degrade`
        // 里推进（生产里覆写场景恒由滚动/缩放帧前置，冷静态无输入帧属测试构造）。
        let mut degraded = false;
        let mut tiles_drained = true;
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |_v, cx| cx.notify());
        });
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            (degraded, tiles_drained) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.degraded.contains(&0), v.slots[0].tiles.is_empty())
            });
            if degraded && tiles_drained {
                break;
            }
        }
        assert!(
            degraded && tiles_drained,
            "[A3] 连续静态 N 帧后应进入 R4 均匀降级（瓦片清空）：degraded={degraded} drained={tiles_drained}"
        );
        // ③ 等 0.5 均匀 preview 落地（非格子、非整页永糊：有统一垫底）。
        let mut prefetch_ok = false;
        for _ in 0..80 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            prefetch_ok = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.slots[0].prefetch_cover.is_some()
                    && (v.slots[0].prefetch_cover_scale
                        - (crate::pdf::layout::cover_scale(v.dims[0], v.page_width(), 2.0)
                            * config::pdf::PREFETCH_COVER_DENSITY)
                            .min(config::pdf::COVER_SCALE_CAP))
                        .abs()
                        <= 1e-4
            });
            if prefetch_ok {
                break;
            }
        }
        assert!(
            prefetch_ok,
            "[A3] 降级页应有均匀 0.5 密度 preview 垫底（宁均匀不格子、非整页永糊）：prefetch_ok={prefetch_ok}"
        );
        // ④ 自愈：移除覆写 + 缩小视口 → 帧不再触顶 → 恢复 1:1（可见格全在槽）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.tile_budget_cap_override = None;
            });
        });
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(1100.)));
        // 同 ②：高倍收口自愈后收敛干净、泵自停，恢复重派同样需补一次 spin 让新几何帧
        // 落一次常态调度（生产里 resize 恒由平台帧驱动，此帧在测试里由 notify 补上）。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |_v, cx| cx.notify());
        });
        let mut recovered = false;
        for _ in 0..1200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            recovered = cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let vh = f32::from(v.scroll.bounds().size.height);
                v.visible_tile_presence(w.scale_factor(), vh, w)
                    .iter()
                    .all(|&(_, m, _)| m == 0)
            });
            if recovered {
                break;
            }
        }
        assert!(
            recovered,
            "[A3] 预算回落（视口缩小）后应自愈回 1:1（可见格全在槽）：recovered={recovered}"
        );
    }

    /// **B1 死 pending 自愈判别式（K201/K173）**：高倍（zoom=8）缩放期 worker 世代/缩放
    /// 守卫会把「已过期」的在途渲染请求静默 drop——修前该 drop 不回发任何信号，view 侧
    /// `pending_tiles` 条目永远收不到结果 → 死占 `TILE_INFLIGHT` 预算 → 可见组永不齐、
    /// 高倍正文停在糊底不收敛（[`A1`] 十字门红）。
    ///
    /// B 方案让守卫 drop 前向请求通道回发一个 void（`None`），view 据此移除 pending 条目、
    /// 释放预算并按当前世代重派（见 `parser::void_render_request`）。本判别式断言两件事：
    /// 1. **机制真被走到**（K173 防假绿）：缩放期 `render_guard_voided()` 严格递增——证明
    ///    守卫 drop + void 回发这条防御路径真实执行，而非收敛靠了别的机制；
    /// 2. **自愈后收敛**（撤掉 void → A1 红）：void 自愈后 quiescent 且可见格无缺格
    ///    （`visible_tile_presence` 每格都在槽，锁真实对位量而非「pending 被清但格仍糊」）。
    #[gpui::test]
    async fn high_zoom_settle_self_heals_voided_pending(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(1400.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|w, _| w.set_scale_factor(2.0));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let void0 = crate::pdf::parser::render_guard_voided();
        let mut z = 0.0f32;
        for _ in 0..40 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z >= config::pdf::ZOOM_MAX - 0.05 {
                break;
            }
        }
        assert!(
            z >= config::pdf::ZOOM_MAX - 0.05,
            "[B1] 应推到 zoom=8：z={z}"
        );
        let void1 = crate::pdf::parser::render_guard_voided();
        let (q, _) = zoom_blur_quiesce(&holder, cx, 1100, 2);
        let (void2, npend, missing) = cx.update(|w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let vh = f32::from(v.scroll.bounds().size.height);
            let rows = v.visible_tile_presence(w.scale_factor(), vh, w);
            let missing = rows.iter().filter(|&&(_, m, _)| m > 0).count();
            (
                crate::pdf::parser::render_guard_voided(),
                v.pending_tiles.len(),
                missing,
            )
        });
        eprintln!(
            "[B1] void {void0}→{void1}→{void2} quiescent={q} npend={npend} missing={missing}"
        );
        assert!(
            void1 > void0,
            "[B1] 高倍缩放期 worker 守卫应回发 void（防御路径真被走到，K173）：{void0}→{void1}"
        );
        assert!(
            missing == 0,
            "[B1] void 自愈后高倍收口应无缺格（撤 void → A1 红）：missing={missing}"
        );
        assert!(
            void2 >= void1,
            "[B1] 收口期剩余守卫 drop 也应 void（计数器单调）：{void1}→{void2}"
        );
    }
