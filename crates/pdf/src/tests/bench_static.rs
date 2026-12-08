    use super::*;

    /// T1 时空基准（首屏**就绪墙钟** + 栅格命令构成，真实渲染路径 + 真夹具）：测量「加载
    /// 完成 → 首屏停稳（无在途瓦片/封面/泵）」的墙钟与 tile/cover 派发计数。用 1000px 小窗
    /// （测试平台 2× DPI → A4 在屏密度 ≈3.2 < COVER_SCALE_CAP=4）：封面 affordable 且与
    /// 瓦片同密度 → **封面先行后瓦片命令为 0**。手动 `--ignored` 跑多轮取中位写进 T1 报告，
    /// 对比 ae02310 基线（首屏 36 瓦片 + 3 封面双渲；此处应只剩封面命令——栅格命令数与
    /// 就绪墙钟都应显著下降）。
    #[gpui::test]
    #[ignore]
    async fn bench_first_screen_wallclock(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试2.pdf");
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(900.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        let t0 = Instant::now();
        let mut settled = false;
        for _ in 0..800 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        let ready_ms = t0.elapsed().as_secs_f64() * 1e3;
        let (tile_reqs, cover_reqs, raster_reqs, sf, dw, dh) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.tile_reqs, v.obs.cover_reqs, v.obs.raster_reqs, _w.scale_factor(), v.dims[0].0, v.dims[0].1)
        });
        eprintln!(
            "[BENCH-FIRST-SCREEN] ready_ms={:.0} tile_reqs={tile_reqs} cover_reqs={cover_reqs} raster_reqs={raster_reqs} settled={settled} sf={sf} dim0={dw:.0}x{dh:.0}",
            ready_ms
        );
    }

    /// 回归（Sprint 5 静态帧门控，真实渲染路径）：加载 + 首屏调度/泵结束进入「静态
    /// 停靠」后应进入静置确认（`window_settled`）；连发无变化帧被门控跳过（`idle_gate_skips`
    /// 单调增）且不产生待派、不饿死渲染；跳页（变化帧）立即复位门控并恢复调度（在途
    /// 瓦片/封面出现 = 贴图不迟滞）；重新停稳后再次静置确认。
    #[gpui::test]
    async fn static_gate_enters_idle_and_resumes_scheduling_on_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试2.pdf");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));

        // 1) 等加载 + 首屏调度/泵结束 → 静态停靠
        let n = {
            let mut loaded = false;
            for _ in 0..400 {
                cx.run_until_parked();
                loaded =
                    cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
                if loaded {
                    break;
                }
            }
            assert!(loaded, "应加载完成");
            cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count())
        };
        assert!(n >= 50, "长文夹具应 ≥50 页: {n}");
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }

        // 2) 静置确认成立：settled + 签名在位 + 无在途 + 非快速
        let quiescent = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.window_settled,
                v.window_sig.is_some(),
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.prev_fast,
            )
        });
        assert_eq!(
            quiescent,
            (true, true, true, true, true),
            "静态停靠应进入静置确认: {quiescent:?}"
        );

        // 3) 连发无变化帧：被门控跳过（计数递增）、不产生待派、状态不掉
        let skips_before = cx
            .update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.idle_gate_skips);
        for _ in 0..20 {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |_v, cx| cx.notify());
            });
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        let (skips_after, still) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.obs.idle_gate_skips,
                (v.window_settled, v.pending_tiles.is_empty(), v.pending_cover.is_empty()),
            )
        });
        assert!(
            skips_after >= skips_before + 20,
            "20 个无变化帧应全部被门控：{skips_before} -> {skips_after}"
        );
        assert_eq!(still, (true, true, true), "静置帧不得产生待派/掉状态: {still:?}");

        // 4) 跳页（变化帧）→ 立即恢复调度：帧内出现在途瓦片或封面（贴图不迟滞）
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(n - 5);
                    cx.notify();
                });
        });
        let mut resumed = false;
        for _ in 0..10 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            let in_flight = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                // 大跨度跳页会进快速态 → 占位（中清/缩略）先调度，之后才补瓦片/封面；
                // 四类在途任一非空都证明「变化帧立即恢复调度」。
                !v.pending_tiles.is_empty()
                    || !v.pending_cover.is_empty()
                    || !v.pending_mid.is_empty()
                    || !v.pending_thumb.is_empty()
            });
            if in_flight {
                resumed = true;
                break;
            }
        }
        assert!(resumed, "跳页变化帧应立即恢复调度（贴图不得迟滞）");

        // 5) 重新停稳后再次静置确认（滚动恢复后门控仍可复用）
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            let settled_again = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running)
                    && v.window_settled
            });
            if settled_again {
                break;
            }
        }
        let resettle = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.pending_tiles.is_empty(), v.pending_cover.is_empty(), v.window_settled)
        });
        assert_eq!(resettle, (true, true, true), "滚动重定居应再次静置确认: {resettle:?}");
    }

    /// 时空基准（自动对比前后两版）：只依赖两版公共 API，用**完全相同的固定工作负载**
    /// 打印一条 `[BENCH]`：总耗时（加载 + Ctrl+滚轮放大到 ~2.48 密度 + 整份文档前后翻页
    /// 停稳）、停靠总帧数、最终渲染驻留内存估算（瓦片字节 + 封面 + 中清 + 缩略）。
    /// 用法：当前工作树跑一遍记录 after；再 `git worktree add <tmp> e031f0c` 并在其中
    /// 打上 `git diff HEAD -- src/pdf/mod.rs`（本文件即基准源码）后各跑一次，对比 [BENCH]。
    #[gpui::test]
    #[ignore] // 性能/内存基准：依赖真 PDF 夹具且耗时，手动 `--ignored` 跑
    async fn bench_full_scroll_time_memory(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试2.pdf");
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let t_all = Instant::now();
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count());
        let t_open = t_all.elapsed();
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }

        // Ctrl+滚轮放大到 ~2.48 渲染密度（用户实测档）
        let zoom_wheel = |control: bool, delta_y: f32| gpui::ScrollWheelEvent {
            // 左缘沟槽（x=10 < column_left≥20）：不喂鼠标焦点 → 顶锚，保既有调度/内存
            // 语义（鼠标锚由独立 `zoom_mouse_anchor_*` 用例覆盖）。
            position: gpui::point(gpui::px(10.), gpui::px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        };
        for _ in 0..5 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..6 {
                cx.run_until_parked();
            }
        }
        let t_zoom = t_all.elapsed();

        // 固定翻页负载：前向每 6 页 + 回翻（重演用户“完整滚动一遍”）
        let mut targets: Vec<usize> = Vec::new();
        for t in (0..n).step_by(6) {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
        for t in (0..n).step_by(6).rev() {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
        let mut total_iters = 0usize;
        for &target in &targets {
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
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                total_iters += 1;
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (
                        v.pending_tiles.is_empty()
                            && v.pending_cover.is_empty()
                            && !v.tile_pump_running,
                        !v.prev_fast,
                    )
                });
                if st == (true, true) {
                    break;
                }
            }
        }
        let t_flip = t_all.elapsed();

        // 最终渲染驻留内存估算（只依赖公共字段/布局函数）
        let (tile_bytes, covers, mids, thumbs, cover_bytes) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sf = 1.0f32;
            let mut covers_held = 0usize;
            let mut mids_held = 0usize;
            let mut thumbs_held = 0usize;
            let mut cover_bytes = 0u64;
            for (p, s) in v.slots.iter().enumerate() {
                if s.cover.is_some() {
                    covers_held += 1;
                    let (w, h) = layout::page_bitmap_size(
                        v.dims[p],
                        layout::cover_scale(v.dims[p], pw, sf),
                    );
                    cover_bytes += (w as u64) * (h as u64) * 4;
                }
                if s.mid.is_some() {
                    mids_held += 1;
                }
                if s.thumb.is_some() {
                    thumbs_held += 1;
                }
            }
            (v.tile_bytes, covers_held, mids_held, thumbs_held, cover_bytes)
        });
        let est = tile_bytes
            + cover_bytes
            + mids as u64 * 2 * 1024 * 1024
            + thumbs as u64 * 385 * 1024;
        eprintln!(
            "[BENCH] stops={} open_ms={:.0} zoom_ms={:.0} flip_ms={:.0} iters={} tiles={}MB covers={} mids={} thumbs={} est={}MB",
            targets.len(),
            t_open.as_secs_f64() * 1e3,
            t_zoom.as_secs_f64() * 1e3,
            t_flip.as_secs_f64() * 1e3,
            total_iters,
            tile_bytes / 1024 / 1024,
            covers,
            mids,
            thumbs,
            est / 1024 / 1024,
        );
    }

    #[gpui::test]
    #[ignore] // 性能/内存基准：依赖真 PDF 夹具且耗时，手动 --ignored 跑
    async fn diag_facing_cold_open_and_deep_jump_wallclock(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use crate::pdf::view::PageMode;
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试2.pdf");
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        // 立即进入 Facing：状态仅一次 notify，加载完成前安全（set_page_mode 无 worker 依赖）。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| v.set_page_mode(PageMode::Facing, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }

        let t0 = Instant::now();
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        let open_ms = t0.elapsed().as_secs_f64() * 1e3;
        let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count());

        // Facing 首屏稳定：加载后到「在途全清 + 泵停」的墙钟（首次栅格 + 上传收口）
        let t1 = Instant::now();
        let mut settled;
        let mut ready_iters = 0usize;
        for _ in 0..800 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            ready_iters += 1;
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        let ready_ms = t1.elapsed().as_secs_f64() * 1e3;
        let (tile0, cover0, rast0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.tile_reqs, v.obs.cover_reqs, v.obs.raster_reqs)
        });
        let rerend0 =
            cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.cover_re_renders);

        // Facing 深跳：0 -> n-5（位移 > JUMP_PAGES_THRESHOLD=7 → nav_gen++ + 落点 preview 底图）
        let target = (n as i64 - 5).max(1) as usize;
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(target);
                cx.notify();
            });
        });
        let t2 = Instant::now();
        let mut jump_settled = false;
        let mut jump_iters = 0usize;
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            jump_iters += 1;
            jump_settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running
            });
            if jump_settled {
                break;
            }
        }
        let jump_ms = t2.elapsed().as_secs_f64() * 1e3;
        // 落点驻留内存构成（封面按 Facing 卡宽 page_card_display_w 估算，与调度同口径）
        let (tile1, cover1, rast1, covers_held, mids_held, thumbs_held, tile_bytes, cover_bytes) =
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sf = 1.0f32;
                let mut covers_held = 0usize;
                let mut mids_held = 0usize;
                let mut thumbs_held = 0usize;
                let mut cover_bytes = 0u64;
                for (p, s) in v.slots.iter().enumerate() {
                    if s.cover.is_some() {
                        covers_held += 1;
                        let (w, h) = layout::page_bitmap_size(
                            v.dims[p],
                            layout::cover_scale(v.dims[p], v.page_card_display_w(p), sf),
                        );
                        cover_bytes += (w as u64) * (h as u64) * 4;
                    }
                    if s.mid.is_some() {
                        mids_held += 1;
                    }
                    if s.thumb.is_some() {
                        thumbs_held += 1;
                    }
                }
                (
                    v.obs.tile_reqs,
                    v.obs.cover_reqs,
                    v.obs.raster_reqs,
                    covers_held,
                    mids_held,
                    thumbs_held,
                    v.tile_bytes,
                    cover_bytes,
                )
            });
        let est = tile_bytes
            + cover_bytes
            + mids_held as u64 * 2 * 1024 * 1024
            + thumbs_held as u64 * 385 * 1024;
        eprintln!(
            "[DIAG-FACING] n={n} open_ms={open_ms:.0} ready_ms={ready_ms:.0} iters={ready_iters} first(t={tile0},c={cover0},r={rast0},rr={rerend0}) jump(0->{target}) settle_ms={jump_ms:.0} iters={jump_iters} reqs(+t={},+c={},+r={}) jump_settled={jump_settled} mem(tiles={}MB covers={}({}MB) mids={} thumbs={} est={}MB)",
            tile1 - tile0,
            cover1 - cover0,
            rast1 - rast0,
            tile_bytes / 1024 / 1024,
            covers_held,
            cover_bytes / 1024 / 1024,
            mids_held,
            thumbs_held,
            est / 1024 / 1024,
        );
    }

    /// T1 回归（Facing 冷开「全 None 不派」守卫 + `cover_re_renders` 双渲计数，真实渲染路径
    /// + 真夹具）：立即进入 Facing 的冷开序列，首屏稳定后断言封面已按满密度派发
    /// （`cover_reqs > 0`）且**同页双渲计数** `cover_re_renders`（stale→prev_cover→按新密度
    /// 重派）≤ 1——无守卫基线上可见页 0/1 会经历「邻居降档 2.0 → 满密度 2.138」stale 重派
    /// （实测 baseline `rr=2`）；守卫把「全 None 帧的邻居降档封面」整窗拦下（首 1-2 帧铺
    /// L0/L0.5），可见后直接满密度，双渲降至 ≤1（残余 1 属「模式翻转密度沉降」：
    /// 连续满密 2.565 → 分页满密 2.138，见 `diag_facing_cold_open_and_deep_jump_wallclock`）。
    /// 断言还锁停稳收敛（`settled`），防守卫把首屏拖成不收敛。
    #[gpui::test]
    async fn t1_facing_cold_open_skips_all_none_cover_window(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf测试2.pdf");
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        // 立即进入 Facing：与 `diag_facing_cold_open_and_deep_jump_wallclock` 同姿势——冷开
        // 前若干调度帧 Facing 未生效（`page_visible_rect` 全 None），正是 T1 守卫的触发段。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        // 首屏稳定：在途全清 + 泵停。
        let mut settled = false;
        for _ in 0..800 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        let (c1, rr1, r1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.cover_re_renders, v.obs.raster_reqs)
        });
        eprintln!(
            "[T1-FIRST-SCREEN] cover_reqs={c1} cover_re_renders={rr1} raster_reqs={r1} settled={settled}"
        );
        assert!(c1 > 0, "首屏应派发封面（cover_reqs={c1}）");
        assert!(
            rr1 <= 1,
            "Facing 冷开同页双渲计数应 ≤1（无守卫基线 rr=2；残余 1 属模式翻转密度沉降）：rr1={rr1}"
        );
        assert!(settled, "首屏应停稳收敛（T1 守卫不得拖散尾）");
    }
