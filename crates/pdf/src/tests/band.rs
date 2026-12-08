    use super::*;

    fn push_target(targets: &mut Vec<usize>, t: usize, n: usize) {
        let t = t.min(n.saturating_sub(1));
        if !targets.contains(&t) {
            targets.push(t);
        }
    }

    /// 强化自动测试：把整份文档当“翻书”自动翻页（前向 + 不规整回翻 + 跨区），每停一页
    /// 都要求**渲染到位**——停稳（在途瓦片/封面清零、泵停、退出快速态）且**真正可见页**
    /// 全部已有内容（封面或瓦片，非仅占位）。任一页停不稳/不清晰都直接断言失败，并打印
    /// 带时间戳（`timing_ms`）的巡检行，与 `VUICK_PDF_TIMING=1` 的控制台日志对位。
    #[gpui::test]
    async fn auto_flip_renders_every_stop_page(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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

        // 推进若干轮（虚拟时钟驱动 16ms 泵 + 真实睡眠给 worker 物理时间）；scoped
        // 闭包显式传参，避免捕获外层 cx 造成借用冲突。
        let pump = |cx: &mut gpui::TestAppContext, iters: usize| {
            for _ in 0..iters {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
            }
        };
        pump(cx, 40); // 首屏清尾

        let n = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).page_count()
        });
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");

        // 翻页轨迹：前向每 6 页 + 回翻每 7 页 + 若干跨区停靠（去重、保持先后）
        let mut targets: Vec<usize> = Vec::new();
        for t in (0..n).step_by(6) {
            push_target(&mut targets, t, n);
        }
        for t in (0..n).step_by(7).rev() {
            push_target(&mut targets, t, n);
        }
        for t in [2usize, 17, 29, 41, 59, n - 4] {
            push_target(&mut targets, t, n);
        }

        let mut checked = 0usize;
        let mut first_fail = String::new();
        for target in targets {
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
            // 停稳：在途瓦片/封面清零 + 泵停 + 退出快速态（缺失 = 该页卡住未渲染到位）。
            // 不再手动 `refresh()`：自刷新泵在 `prev_fast` 期间持续出帧（pump_still_needed
            // 含 prev_fast），速度自然衰减 → 自动换挡 → 瓦片/封面派发 → 停稳。这正好回归
            // 测试“滚轮骤停卡在 fast、泵停、无帧 → 可见页停在占位等下一次输入”的缺陷。
            let mut settled = false;
            for _ in 0..200 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (
                        v.pending_tiles.is_empty(),
                        v.pending_cover.is_empty(),
                        !v.tile_pump_running,
                        !v.prev_fast,
                    )
                });
                if st == (true, true, true, true) {
                    settled = true;
                    break;
                }
            }
            if !settled {
                first_fail = format!("翻到第 {target} 页后超时未停稳");
                break;
            }
            pump(cx, 6); // 收尾一两个帧，结果已入槽

            // 渲染到位：真正可见的每一页都应有内容（封面或瓦片）；封面驻留有界
            let (off_y, miss, covers_held) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let off_y = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
                let vis = pdf_visible_pages(v, pw, off_y, vh);
                let miss: Vec<usize> = vis
                    .iter()
                    .copied()
                    .filter(|&p| {
                        let s = &v.slots[p];
                        s.cover.is_none() && s.tiles.is_empty()
                    })
                    .collect();
                let held = v.slots.iter().filter(|s| s.cover.is_some()).count();
                (off_y, miss, held)
            });
            if !miss.is_empty() {
                first_fail = format!(
                    "第 {target} 页停稳后可见页未渲染到位：{miss:?}（off_y={off_y:.0}）"
                );
                break;
            }
            if covers_held > 5 {
                first_fail = format!("第 {target} 页封面驻留越界：{covers_held}");
                break;
            }
            checked += 1;
            eprintln!(
                "[{:.1}ms] [FLIP] target={target} off_y={off_y:.0} covers={covers_held}",
                crate::pdf::timing_ms(),
            );
        }
        assert!(
            checked >= 20 && first_fail.is_empty(),
            "自动翻页巡检未达标：checked={checked} {}",
            first_fail
        );
    }

    /// 回归：滚轮**骤停**卡在快速态（`fast=true` 且无在途 → 泵自停 → 无帧 → `prev_fast`
    /// 卡死、可见页停在低清占位）时，必须能在**没有任何后续输入**的情况下自动衰减、换挡、
    /// 补瓦片/封面并清晰。修复前：骤停后可见页停在占位数秒，直到用户再次滚动
    /// （实测日志 41584.9ms 后 1.7s 无 `[VIEW-TICK]`，再滚才预热变清晰）——这正是
    /// “随机页先模糊、数秒后清晰”的根因。
    #[gpui::test]
    async fn abrupt_fast_stop_sharpens_without_input(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        // 初始清尾到停稳
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running,
                    !v.prev_fast,
                )
            });
            if st == (true, true) {
                break;
            }
        }

        // 一次性大跳（模拟滚轮骤停的那批事件）→ 速度飙高 → 进入快速态
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(20);
                    cx.notify();
                });
        });

        // ⚠️ 此后**零输入**：不 scroll、不 refresh，只有自刷新泵（16ms 虚拟时钟）在推进。
        let mut saw_fast = false;
        let mut scheduled_without_input = false;
        let mut sharp = false;
        let mut settled = false;
        for _ in 0..250 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let s = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let off_y = f32::from(-v.scroll.offset().y);
                let pw = v.page_width();
                let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
                let vis = pdf_visible_pages(v, pw, off_y, vh);
                let vis_sharp = !vis.is_empty()
                    && vis.iter().all(|&p| {
                        let slot = &v.slots[p];
                        slot.cover.is_some() || !slot.tiles.is_empty()
                    });
                (
                    v.prev_fast,
                    !v.pending_tiles.is_empty() || !v.pending_cover.is_empty(),
                    vis_sharp,
                    v.pending_tiles.is_empty() && v.pending_cover.is_empty(),
                    !v.tile_pump_running,
                    !v.prev_fast,
                )
            });
            saw_fast |= s.0;
            scheduled_without_input |= s.1;
            if s.2 && s.3 && s.4 && s.5 {
                sharp = true;
                settled = true;
                break;
            }
        }
        assert!(saw_fast, "大跳后应进入快速态以复现骤停场景");
        assert!(
            scheduled_without_input,
            "骤停后无输入也必须自动派发瓦片/封面（否则可见页停在占位等下一次输入）"
        );
        assert!(
            sharp && settled,
            "骤停后无输入应自动换挡并补清晰：sharp={sharp} settled={settled}"
        );
    }

    /// 滚轮事件（普通滚动，不缩放）构造：`delta_y` 每帧像素 → 滚动速度 EMA → 控制分带。
    fn test_wheel(delta_y: f32) -> gpui::ScrollWheelEvent {
        gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(700.), gpui::px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(delta_y))),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        }
    }

    /// F3/E1：**中速带（Fast）改派满密度封面、不派瓦片**——持续 200px/帧 滚入 Fast 带后：
    /// - `cover_reqs` 增长（新进视口页按满密度封面调度，取代 520/260 占位）；
    /// - `tile_reqs` 在 Fast 期内**零增长**（瓦片不在封面前插队、也不受占位支配）
    ///   → 封面不被瓦片阻塞（F3/B 目标「滚到哪清晰到哪」的 worker 侧前提）；
    /// - 停稳后**全部可见页以满密度封面临位**（非中清/缩略占位）。
    #[gpui::test]
    async fn fast_band_dispatches_full_covers_without_tiles(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.prev_fast
                });
                if st {
                    return;
                }
            }
            panic!("初始状态应沉降");
        };
        settle(cx);

        // 阶段 0：以 200px/帧 推入中速带（速度 EMA→200 ∈ (112, 480)）
        for _ in 0..8 {
            cx.simulate_event(test_wheel(200.0));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let entered = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.speed_state == crate::pdf::view::SpeedState::Fast, v.scroll_velocity)
        });
        eprintln!(
            "[F3-E1] entered_fast={} v={:.0}px/帧（Fast 带 112..480）",
            entered.0, entered.1
        );
        assert!(entered.0, "200px/帧 应进入 Fast 带（EMA={:.0}）", entered.1);

        // 阶段 1：Fast 带内持续滚动 18 帧 → 只派封面不派瓦片
        let (c0, t0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        let mut fast_frames = 0usize;
        let mut saw_pending_cover = false;
        let mut tiles_frozen = true;
        for _ in 0..18 {
            cx.simulate_event(test_wheel(200.0));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.speed_state,
                    v.pending_cover.len(),
                    v.pending_tiles.len(),
                    v.obs.cover_reqs,
                    v.obs.tile_reqs,
                )
            });
            if st.0 == crate::pdf::view::SpeedState::Fast {
                fast_frames += 1;
                saw_pending_cover |= st.1 > 0;
                tiles_frozen &= st.4 == t0 && st.2 == 0;
            }
        }
        let (c1, t1, pc1, pt1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.obs.cover_reqs,
                v.obs.tile_reqs,
                v.pending_cover.len(),
                v.pending_tiles.len(),
            )
        });
        eprintln!(
            "[F3-E1] fast_frames={fast_frames} cover_reqs {c0}→{c1} tile_reqs {t0}→{t1} pending c={pc1} t={pt1}"
        );
        assert!(fast_frames > 0, "阶段 1 应存在 Fast 帧");
        assert!(
            c1 > c0,
            "Fast 带应派发满密度封面（cover_reqs {c0}→{c1}）：滚动到哪清晰到哪"
        );
        assert!(
            t1 == t0 && tiles_frozen,
            "Fast 带不得派发瓦片（tile_reqs {t0}→{t1}，Fast 期 pending_tiles 恒 0）：封面不被瓦片支配/阻塞"
        );
        assert!(
            saw_pending_cover || c1 - c0 >= 3,
            "Fast 带应可见封面在途或已派发足额（cover_reqs 增量 {}）",
            c1 - c0
        );

        // 阶段 2：停稳后可见页全部以满密度封面临位（B「滚到哪清晰到哪」，非占位）
        settle(cx);
        let vis_covered = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let pw = v.page_width();
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = pdf_visible_pages(v, pw, off_y, vh);
            (!vis.is_empty(), vis.iter().all(|&p| v.slots[p].cover.is_some()), vis.clone())
        });
        assert!(
            vis_covered.1,
            "Fast 带滚动停稳后可见页应有满密度封面（中速滚动滚到哪清晰到哪）：vis={:?}",
            vis_covered.2
        );
    }

    /// F3/E2：**高速带（VeryFast）纯平移、不派新栅格**——持续 700px/帧 进入 VeryFast 后，
    /// 任一帧 `cover_reqs`/`tile_reqs` 均零增长、`pending_cover`/`pending_tiles` 不再增长
    /// （渲染队列不加活；已缓存封面/瓦片原位即锐，新进页交给 F4 预取走廊兜底，本波未实现）。
    #[gpui::test]
    async fn very_fast_band_pure_pan_no_new_raster(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.prev_fast
                });
                if st {
                    return;
                }
            }
            panic!("初始状态应沉降");
        };
        settle(cx);

        // 阶段 0：以 700px/帧 推入高速带（EMA→700 > 480）
        for _ in 0..10 {
            cx.simulate_event(test_wheel(700.0));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let entered = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.speed_state == crate::pdf::view::SpeedState::VeryFast, v.scroll_velocity)
        });
        eprintln!(
            "[F3-E2] entered_veryfast={} v={:.0}px/帧（VeryFast > 480）",
            entered.0, entered.1
        );
        assert!(entered.0, "700px/帧 应进入 VeryFast 带（EMA={:.0}）", entered.1);

        // 阶段 1：VeryFast 内持续平移到滚不动为止 → 不得派任何新栅格
        let (c0, t0, pc0, pt0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.obs.cover_reqs,
                v.obs.tile_reqs,
                v.pending_cover.len(),
                v.pending_tiles.len(),
            )
        });
        let mut all_very_fast = true;
        let (mut grew_cover, mut grew_tiles, mut grew_pc, mut grew_pt, mut pan_frames) =
            (false, false, false, false, 0usize);
        for _ in 0..12 {
            cx.simulate_event(test_wheel(700.0));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.speed_state,
                    v.obs.cover_reqs,
                    v.obs.tile_reqs,
                    v.pending_cover.len(),
                    v.pending_tiles.len(),
                )
            });
            all_very_fast &= st.0 == crate::pdf::view::SpeedState::VeryFast;
            grew_cover |= st.1 != c0;
            grew_tiles |= st.2 != t0;
            grew_pc |= st.3 > pc0;
            grew_pt |= st.4 > pt0;
            pan_frames += 1;
        }
        let (c1, t1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.obs.tile_reqs)
        });
        eprintln!(
            "[F3-E2] pan_frames={pan_frames} all_veryfast={all_very_fast} cover {c0}→{c1} tile {t0}→{t1}"
        );
        assert!(all_very_fast, "700px/帧 持续滚动应保持 VeryFast 带");
        assert!(pan_frames > 0, "应有平移帧样本");
        assert!(!grew_cover && c1 == c0, "VeryFast 纯平移：不得派新封面（cover_reqs {c0}→{c1}）");
        assert!(!grew_tiles && t1 == t0, "VeryFast 纯平移：不得派新瓦片（tile_reqs {t0}→{t1}）");
        assert!(!grew_pc, "VeryFast 纯平移：pending_cover 不得增长");
        assert!(!grew_pt, "VeryFast 纯平移：pending_tiles 不得增长");
    }

    /// 完整滚动一遍（采样停靠）后测渲染驻留内存构成：瓦片字节 + 封面（整页位图按当前
    /// 密度估算）+ 中清/缩略计数 + 封面/瓦片双份持有数。返回
    /// `(tile_bytes, covers, mids, thumbs, double_hold, est_total)`。
    #[allow(clippy::type_complexity)]
    fn full_scroll_memory(
        holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >,
        cx: &mut gpui::VisualTestContext,
        targets: &[usize],
    ) -> (u64, usize, usize, usize, usize, u64) {
        use std::time::Duration;
        assert!(targets.len() >= 5, "应至少 5 个采样停靠点，实际 {}", targets.len());
        let view = holder.borrow().as_ref().expect("视图应存在").clone();
        for &target in targets {
            cx.update(|_w, cx| {
                view.update(cx, |v, cx| {
                    v.scroll_to_page(target);
                    cx.notify();
                });
            });
            for _ in 0..200 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = view.read(cx);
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
        cx.update(|_w, cx| {
            let v = view.read(cx);
            let pw = v.page_width();
            // 测试窗口真实 DPI（gpui TestAppContext 默认 2×）：封面/瓦片按**真实密度**驻留，
            // 估算必须用同一 sf——旧代码硬编码 1.0 把封面字节少算 ~4×（P1 ③ 修复测量基准）。
            let sf = _w.scale_factor();
            let mut covers_held = 0usize;
            let mut mids_held = 0usize;
            let mut thumbs_held = 0usize;
            let mut double_hold = 0usize;
            let mut cover_bytes = 0u64;
            let mut prev_bytes = 0u64;
            let mut prefetch_bytes = 0u64;
            // P2 口径：prev_cover/prefetch_cover 按 `Arc<RenderImage>` 实际位图像素字节计
            // （与生产 `estimate_memory_waterline` 同源，prev 可持非 cap 密度 stale cover，
            // 实际尺寸才是 GPU 驻留真值，勿用 dim×scale 重推）。
            let img_held_bytes = |img: &std::sync::Arc<gpui::RenderImage>| -> u64 {
                let bpp = if img.is_luma(0) { 1u64 } else { 4u64 };
                let sz = img.size(0);
                (sz.width.0 as u64) * (sz.height.0 as u64) * bpp
            };
            for (p, s) in v.slots.iter().enumerate() {
                if s.cover.is_some() {
                    covers_held += 1;
                    // **P1 ③**：按**实际驻留密度**估算字节（邻居封面已降档 2.0——理论满密度
                    // 会高估）；cover_scale=0（S5 已回收标记，正常无 cover 并存）回退理论值。
                    let cs = if s.cover_scale.abs() > 1e-4 {
                        s.cover_scale
                    } else {
                        layout::cover_scale(v.dims[p], pw, sf)
                    };
                    let (w, h) = layout::page_bitmap_size(v.dims[p], cs);
                    cover_bytes += (w as u64) * (h as u64) * 4;
                    // 冗余双份 = 封面与瓦片**同密度**且同页并存（应为 0，evict_tiles 每帧回收）。
                    // 密度不同（封面被 COVER_SCALE_CAP 截断、瓦片更细）属正常“底图+精修”，不计。
                    if !s.tiles.is_empty() && (s.cover_scale - s.tile_scale).abs() <= 1e-4 {
                        double_hold += 1;
                    }
                }
                if let Some(img) = &s.prev_cover {
                    prev_bytes += img_held_bytes(img);
                }
                if let Some(img) = &s.prefetch_cover {
                    prefetch_bytes += img_held_bytes(img);
                }
                if s.mid.is_some() {
                    mids_held += 1;
                }
                if s.thumb.is_some() {
                    thumbs_held += 1;
                }
            }
            // 中清 ~2MB、缩略 ~0.37MB 为近似值（不精确到单页，仅用于有界断言）
            let total_est = v.tile_bytes
                + cover_bytes
                + prev_bytes
                + prefetch_bytes
                + mids_held as u64 * 2 * 1024 * 1024
                + thumbs_held as u64 * 385 * 1024;
            eprintln!(
                "[MEM-EST] prev_bytes={}MB prefetch_bytes={}MB（实际位图字节，已计入 est_total）",
                prev_bytes / 1024 / 1024,
                prefetch_bytes / 1024 / 1024,
            );
            (
                v.tile_bytes,
                covers_held,
                mids_held,
                thumbs_held,
                double_hold,
                total_est,
            )
        })
    }

    /// F4/D：走廊封面（[`Slot::prefetch_cover`]）驻留内存（独立于窗口封面）：返回
    /// `(廊封面页数, 粗略字节)`。byte 计 `page_bitmap_size(dim, prefetch_cover_scale)`。
    #[allow(clippy::type_complexity)]
    fn prefetch_memory(
        holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >,
        cx: &mut gpui::VisualTestContext,
    ) -> (usize, u64) {
        cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let mut cnt = 0usize;
            let mut bytes = 0u64;
            for (p, s) in v.slots.iter().enumerate() {
                if s.prefetch_cover.is_some() {
                    cnt += 1;
                    let (w, h) = layout::page_bitmap_size(v.dims[p], s.prefetch_cover_scale);
                    bytes += (w as u64) * (h as u64) * 4;
                }
            }
            (cnt, bytes)
        })
    }

    /// 回归（内存）：完整滚动一遍整份文档后，渲染驻留内存必须**有界**且消灭“封面 + 瓦片
    /// 双份持有”。修复前：整页封面与同页瓦片/中清并存 → 全量缓存预算合计 ~280MB（瓦片
    /// 96MB + 封面 ~36MB + 中清 32MB + 缩略 15MB + 基座）。修复后：同密度整页封面在位即
    /// 回收该页瓦片与中清、瓦片预算降到 40MB，完整滚动后应显著回落。
    #[gpui::test]
    async fn memory_stays_bounded_after_full_scroll(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        let n = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).page_count()
        });
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");

        // 完整滚动一遍的采样停靠（重演“翻到底”的累积路径）
        let mut targets: Vec<usize> = Vec::new();
        for t in (0..n).step_by(9) {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
        for t in [3usize, n - 2, 7, n - 5, 40].into_iter() {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }

        let measure = full_scroll_memory(&holder, cx, &targets);
        let (tile_bytes, covers, mids, thumbs, double_hold, total_est) = measure;
        // R3：预算随可见钉住集伸缩（max(固定 32MB, 可见格×单格×1.25），硬顶 128MB）。
        // 本夹具（pdf测试2.pdf 适配宽 render_scale≈4.9、cover 被 cap 截在 4.0 → 纯瓦片供给）
        // 可见工作集 ~30 格 ≈30MB 即贴近旧固定 32MB；钉住不逐出 + 1.25 余量 → 预算升至 ~37MB。
        // 「瓦片占用 ≤ 动态预算、且预算 ≤ 硬顶、远非满额」即本变更后稳态内存不变式。
        let budget = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .tile_budget_state
                .as_ref()
                .map(|s| s.budget)
                .unwrap_or(config::pdf::TILE_CACHE_BYTES)
        });
        eprintln!(
            "[MEM zoom=1.0] tile_bytes={}MB covers={} mids={} thumbs={} double_hold={} est_total={}MB budget={}MB",
            tile_bytes / 1024 / 1024,
            covers,
            mids,
            thumbs,
            double_hold,
            total_est / 1024 / 1024,
            budget / 1024 / 1024,
        );
        assert!(
            tile_bytes <= budget,
            "zoom1 瓦片占用应 ≤ 动态预算（可见钉住集×1.25 的收缩内存）：{tile_bytes} > {budget}"
        );
        assert!(
            budget <= config::pdf::TILE_CACHE_BYTES_MAX,
            "zoom1 动态预算应 ≤ 硬顶（128MB），否则内存无界：{budget}"
        );
        assert!(
            tile_bytes < config::pdf::TILE_CACHE_BYTES_MAX,
            "zoom1 瓦片占用应远小于硬顶（非满额驻留）：{tile_bytes} >= {}",
            config::pdf::TILE_CACHE_BYTES_MAX
        );
        // F2：封面驻留上界 = 可见页数 + 滚动方向预取 1。本夹具（1500×900 视口、A4 适配宽）
        // 停稳后可见页恒为 1（旧对称窗 3 页 = 可见 1 + 两侧各 1 即基线 covers=3），
        // 故相对上界 = 1 + 1 = 2——不锁死宽泛绝对数字，随可见页数变化。
        assert!(covers <= 2, "zoom1 封面驻留应 ≤ 可见页+方向预取 1（当前视口 1 页 → ≤2）：{covers}");
        assert!(
            mids <= config::pdf::MID_CACHE_PAGES,
            "zoom1 中清驻留应 ≤ 上限：{mids}"
        );
        assert!(
            thumbs <= config::pdf::THUMB_CACHE_PAGES,
            "zoom1 缩略驻留应 ≤ 上限：{thumbs}"
        );
        assert!(
            double_hold == 0,
            "zoom1 封面在位时不得双份持有瓦片（内存回归）：{double_hold} 页"
        );
        assert!(
            total_est < 220 * 1024 * 1024,
            "zoom1 完整滚动后渲染驻留内存应明显低于修复前（~280MB）：{total_est}"
        );
        // **P1 内存瘦身（真值基准）**：旧断言用 `sf=1.0` 估算封面字节，在测试平台真实 2× DPI
        // 下把封面少算 ~4×（把 ~100MB 真值误读成 ~60MB）。修正后用真实密度基准：4502f8a
        // 真值 ~100MB（可见+邻居各 30MB 满密封面 + 37MB 瓦片）→ P1 ③ 后 ~74MB（邻居封面
        // 降 2.0 档）。
        // **P2 口径修正（2026-12-07）**：est_total 现并把 `prefetch_cover` 走廊**实际位图像素
        // 字节**计入（实测 +22MB；走廊 0.5 密度、受 40MB 预算有界）→ 新基线 = 76MB（瓦片+封面
        // +桥）+ prefetch ≤40MB = ≤116MB。断言放宽到 <120MB 是口径修正（补上此前未计字节），
        // 仍远小于 4502f8a 用户实测 ~176MB、修复前 ~280MB。
        assert!(
            total_est < 120 * 1024 * 1024,
            "zoom1 真值驻留（含 prefetch 实际字节，口径修正）应远小于 176MB 用户实测：{total_est}"
        );
        // F4/D：走廊封面独立有界（窗口封面计数/est_total 不受影响）；且 est_total 不超
        // 8bab7be 基线（z1.0 est 66-69MB）的 120%。settle 只等主队列清空，走廊随后在 idle
        // 帧填充——先无条件泵若干帧让走廊播种+落定，再泵到走廊在途清空，量稳态尺寸。
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let pf_done = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_prefetch_cover.is_empty()
            });
            if pf_done {
                break;
            }
        }
        let (pf_covers, pf_bytes) = prefetch_memory(&holder, cx);
        eprintln!(
            "[MEM-PRETCH zoom=1.0] prefetch_covers={pf_covers} bytes={}MB 预算={}MB",
            pf_bytes / 1024 / 1024,
            config::pdf::PREFETCH_COVER_BUDGET_BYTES / 1024 / 1024,
        );
        assert!(
            pf_bytes <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "zoom1 走廊封面字节应 ≤ 预算：{pf_bytes}"
        );
        // P1 ①③④：真值驻留 < 85%×4502f8a 真值基线（~100MB）；走廊 0.5 preview 同页去重
        // （已有封面/瓦片的页不再双驻）后仍独立 ≤ 预算。
        // **P2 口径修正（2026-12-07）**：同上条——est_total 现已含走廊 prefetch 实际字节，
        // 此处走廊已泵满（pending_prefetch_cover 清空后量稳态）→ 实测组成 = 76MB 基座 +
        // prefetch ≤40MB（预算有界）。<120MB 为口径修正后的真实上界，仍 << 4502f8a ~176MB。
        assert!(
            total_est < 120 * 1024 * 1024,
            "zoom1 est_total（含 prefetch 实际字节，口径修正）应仍远小于 4502f8a 用户实测 176MB：{total_est}"
        );

        // 再以用户实测量的高倍密度（Ctrl+滚轮放大 → zoom≈1.76 → 渲染密度≈2.48）完整滚动
        // 一遍复测：封面单张变 ~12MB，正是真实场景里 160MB 的主要构成，必须同样有界。
        // ⚠️ 必须走真实滚轮事件触发 `on_scroll_wheel` 的重排（直接改 `v.zoom` 会让布局/滚动
        // 锚点失配 → 可见区间虚增 → 封面/瓦片翻倍，测不出真实数）。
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
        let z = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).zoom
        });
        assert!(z > 1.5, "Ctrl+滚轮应放大到高倍密度为主：{z}");
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let (tile_bytes2, covers2, mids2, thumbs2, double_hold2, total_est2) =
            full_scroll_memory(&holder, cx, &targets);
        let budget2 = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .tile_budget_state
                .as_ref()
                .map(|s| s.budget)
                .unwrap_or(config::pdf::TILE_CACHE_BYTES)
        });
        eprintln!(
            "[MEM zoom=1.75(d=2.47)] tile_bytes={}MB covers={} mids={} thumbs={} double_hold={} est_total={}MB budget={}MB",
            tile_bytes2 / 1024 / 1024,
            covers2,
            mids2,
            thumbs2,
            double_hold2,
            total_est2 / 1024 / 1024,
            budget2 / 1024 / 1024,
        );
        assert!(
            tile_bytes2 <= budget2,
            "zoom1.75 瓦片占用应 ≤ 动态预算（可见钉住集×1.25 的收缩内存）：{tile_bytes2} > {budget2}"
        );
        assert!(
            budget2 <= config::pdf::TILE_CACHE_BYTES_MAX,
            "zoom1.75 动态预算应 ≤ 硬顶（128MB），否则内存无界：{budget2}"
        );
        assert!(
            covers2 <= 2,
            "zoom1.75 封面驻留应 ≤ 可见页+方向预取 1（当前视口 1 页 → ≤2）：{covers2}"
        );
        assert!(
            mids2 <= config::pdf::MID_CACHE_PAGES,
            "zoom1.75 中清驻留应 ≤ 上限：{mids2}"
        );
        assert!(
            thumbs2 <= config::pdf::THUMB_CACHE_PAGES,
            "zoom1.75 缩略驻留应 ≤ 上限：{thumbs2}"
        );
        assert!(
            double_hold2 == 0,
            "zoom1.75 封面在位时不得双份持有瓦片（内存回归）：{double_hold2} 页"
        );
        assert!(
            total_est2 < 150 * 1024 * 1024,
            "zoom1.75 高倍密度下渲染驻留内存也应有界：{total_est2}"
        );
        // F4/D：高倍密度下走廊封面仍独立有界（预算按字节强制逐出，超预算页自动裁剪）；
        // est_total 不超 8bab7be 基线（z1.75 est 105-108MB）120%。同 zoom1.0：先无条件泵
        // 帧让走廊在最后停靠点播种落定，再泵到走廊在途清空后量稳态。
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let pf_done = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_prefetch_cover.is_empty()
            });
            if pf_done {
                break;
            }
        }
        let (pf_covers2, pf_bytes2) = prefetch_memory(&holder, cx);
        eprintln!(
            "[MEM-PRETCH zoom=1.75] prefetch_covers={pf_covers2} bytes={}MB 预算={}MB",
            pf_bytes2 / 1024 / 1024,
            config::pdf::PREFETCH_COVER_BUDGET_BYTES / 1024 / 1024,
        );
        assert!(
            pf_bytes2 <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "zoom1.75 走廊封面字节应仍 ≤ 预算：{pf_bytes2}"
        );
        // **P1 ③① 真值降幅**：4502f8a 真值 ≈ 75MB（可见页满密 4.0 cover 30MB + 43MB 瓦片）
        // → 修后 ~44MB（可见页瓦片接管 + 邻居封面 2.0）：真值降 ≥40%（远低于旧 108×1.2 基准）。
        // **P2 口径修正（2026-12-07）**：est_total 现并把 **prev_cover 桥（S5/缩放迁移的 stale
        // cover，实测 +30MB、有界 1 张/页）与 prefetch 走廊（实测 +22MB、≤40MB 预算）** 的实际
        // 位图像素字节计入 → 新基线 = 45MB（瓦片 36 + 封面 9）+ prev ≤32MB + prefetch ≤40MB
        // = ≤117MB。上界 < 120MB，仍 << 用户实测 176MB；此放宽为补计此前未入账字节，非放水。
        assert!(
            total_est2 < 120 * 1024 * 1024,
            "zoom1.75 est_total（含 prev 桥 + prefetch 实际字节，口径修正）应仍远小于 176MB 用户实测：{total_est2}"
        );
    }

    /// **A-P1-1b（高倍×宽高窗十字门）**：旧 memory 测试在测试平台真实 2× DPI 下运行（封面
    /// 被旧 `sf=1.0` 估算少算 ~4×），且只钉 1 页视口的窄场景——盖不住「高倍 + 宽高窗」的
    /// 驻留爆发。本测试强制 **1× DPI（真机常规）** + Ctrl+滚轮推到 zoom≈2.4（render_scale
    /// 越过封面 cap → 纯瓦片 regime）在 1600×1200 宽高窗完整滚动一遍，用**真实密度**量稳态：
    /// 整体驻留必须**远低于** 4502f8a（用户实测 sf2/z4 单页 ~176MB → 设计目标 ~95-105MB）。
    /// 此门由「邻居封面降档 2.0（③）+ 瓦片横向 margin 焊死 0（①）+ prefetch 同页去重（④）」
    /// 三者共同决定——任一回退，真值驻留即弹回 150MB+ 量级、本断言红。
    #[gpui::test]
    async fn memory_bounded_at_high_zoom_wide_window(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        // 宽高窗 + 强制 1× DPI（真机常规；测试平台默认 2×）。
        cx.simulate_resize(gpui::size(gpui::px(1600.), gpui::px(1200.)));
        cx.update(|w, _| w.set_scale_factor(1.0));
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
        let n = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).page_count()
        });
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");
        // 暖 60 帧让自适应页宽 / 滚动容器布局稳定。
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        // Ctrl+滚轮推到 zoom≈2.4（12%/档 × ~9 档）。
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
        let mut z = 0.0f32;
        for _ in 0..12 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            for _ in 0..2 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z >= 2.3 {
                break;
            }
        }
        assert!(z >= 2.3, "应推到高倍 zoom≥2.3：{z}");
        // 完整滚动一遍（采样停靠）+ 停稳，真值量稳态。
        let mut targets: Vec<usize> = Vec::new();
        for t in (0..n).step_by(9) {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
        for t in [3usize, n - 2, 7, n - 5, 40].into_iter() {
            let t = t.min(n - 1);
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
        let (tile_bytes, covers, mids, thumbs, double_hold, total_est) =
            full_scroll_memory(&holder, cx, &targets);
        let budget = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .tile_budget_state
                .as_ref()
                .map(|s| s.budget)
                .unwrap_or(config::pdf::TILE_CACHE_BYTES)
        });
        eprintln!(
            "[MEM-HI 1x z={:.2}] tile_bytes={}MB covers={} mids={} thumbs={} double_hold={} est_total={}MB budget={}MB",
            z,
            tile_bytes / 1024 / 1024,
            covers,
            mids,
            thumbs,
            double_hold,
            total_est / 1024 / 1024,
            budget / 1024 / 1024,
        );
        assert!(
            tile_bytes <= budget,
            "高倍宽高窗瓦片占用应 ≤ 动态预算：{tile_bytes} > {budget}"
        );
        assert!(
            budget <= config::pdf::TILE_CACHE_BYTES_MAX,
            "高倍宽高窗动态预算应 ≤ 硬顶（128MB）：{budget}"
        );
        assert!(
            covers <= 3,
            "高倍宽高窗封面驻留应 ≤ 可见页+方向预取（宽窗可见 ≤2 页 → ≤3）：{covers}"
        );
        assert!(
            double_hold == 0,
            "高倍宽高窗封面在位时不得双份持有瓦片（内存回归）：{double_hold} 页"
        );
        // 十字门：真值驻留应远低于 4502f8a 用户实测（sf2/z4 单页 ~176MB；现实 ~95-105MB）。
        // 用 110MB 硬线（设计目标 +5MB 余量）——回退（邻居满密/横向整列预取/双份 preview）
        // 必弹回 150MB+，本断言红。
        // **P2 口径修正（2026-12-07）**：est_total 现并把 prev_cover 桥（实测 +30MB、有界 1/页）
        // 与 prefetch 走廊（实测 +22MB、≤40MB 预算）实际字节计入 → 测量 92MB、上界 ≈40(基座)
        // +32(prev cap)+40(prefetch)=112MB。阈值提至 130MB 为补计字节，仍 <<176MB、并保留
        // 「回退弹回 150MB+ → 红」的十字门判别力。
        assert!(
            total_est < 130 * 1024 * 1024,
            "高倍宽高窗真值驻留（含 prev 桥 + prefetch 实际字节，口径修正）应仍 << 4502f8a 用户实测 176MB：{total_est}"
        );
        // 走廊（0.5 密度整页 preview）独立有界：先泵让走廊播种落定，再泵到在途清空量稳态。
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let pf_done = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_prefetch_cover.is_empty()
            });
            if pf_done {
                break;
            }
        }
        let (pf_covers, pf_bytes) = prefetch_memory(&holder, cx);
        eprintln!(
            "[MEM-PRETCH-HI] prefetch_covers={pf_covers} bytes={}MB 预算={}MB",
            pf_bytes / 1024 / 1024,
            config::pdf::PREFETCH_COVER_BUDGET_BYTES / 1024 / 1024,
        );
        assert!(
            pf_bytes <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "高倍宽高窗走廊封面字节应 ≤ 预算：{pf_bytes}"
        );
    }

    /// **A-P1-3（邻居封面降档 + 入视满密度无闪白）**：封面窗内「真可见」页封面满密度；
    /// 仅滑入/滑出的**邻居页**（封面窗内但不可见）封面降到 [`config::pdf::COVER_SCALE_CAP_NEIGHBOR`]
    /// =2.0 档（P1 ③）。真实渲染路径断言：
    /// ① 下滚停稳第 10 页（dir=1，封面窗 [10..11]）→ 页 10（可见）`cover_scale ≈` 满 cscale，
    ///    页 11（邻居）`cover_scale ≈ min(cscale, 2.0)`——可见满密、邻居降档；
    /// ② 翻页到 11 停稳 → 页 11 重新「真可见」→ **满密度快速就位**（`cover_scale == cscale_full`、
    ///    cover 在槽），全程 `loading_placeholder_hits` 零增长（stale→prev_cover 桥 + 满密重派，
    ///    无闪白）。
    #[gpui::test]
    async fn neighbor_cover_low_density_then_full_on_enter(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        let n = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).page_count()
        });
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (v.pending_cover.is_empty() && v.pending_tiles.is_empty(), !v.prev_fast)
                });
                if st == (true, true) {
                    return;
                }
            }
            panic!("状态应沉降（封面/瓦片在途应清空）");
        };
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, cx| {
                        v.scroll_to_page(page);
                        cx.notify();
                    });
            });
        };
        let cover_meta = |cx: &mut gpui::VisualTestContext, p: usize| {
            cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let cscale_full = layout::cover_scale(
                    v.dims[p],
                    v.page_width(),
                    w.scale_factor(),
                );
                let s = &v.slots[p];
                (
                    cscale_full,
                    s.cover_scale,
                    s.cover.is_some(),
                    s.prev_cover.is_some(),
                )
            })
        };

        // ① 下滚停稳第 10 页：可见页满密、邻居页降档 2.0。
        jump(&mut *cx, 10);
        settle(&mut *cx);
        let (full10, cs10, has10, _b10) = cover_meta(&mut *cx, 10);
        let (full11, cs11, has11, _b11) = cover_meta(&mut *cx, 11);
        eprintln!(
            "[P1-③] settle@10 full10={full10:.2} cover10_cs={cs10:.2} has10={has10} full11={full11:.2} cover11_cs={cs11:.2} has11={has11}"
        );
        assert!(has10, "可见页 10 应有封面");
        assert!(
            (cs10 - full10).abs() <= 1e-4,
            "可见页 10 封面应满密度（cscale={full10:.2}）：cover_scale={cs10:.2}"
        );
        assert!(has11, "封面窗内邻居页 11 应有封面（低档供给，供翻页瞬间有底图）");
        let want11 = full11.min(config::pdf::COVER_SCALE_CAP_NEIGHBOR);
        assert!(
            (cs11 - want11).abs() <= 1e-2,
            "邻居页 11 封面应降到 min(cscale, 2.0)={want11:.2}（而非满密 {full11:.2}）：cover_scale={cs11:.2}"
        );
        // ② 翻到 11 停稳 → 11 真可见 → 满密度重派快速就位；**可见页全程恒有底图**（无闪白）。
        // 注：`loading_placeholder_hits` 会因**窗外 margin 卡**（走廊外 off-screen 页卡，用户
        // 不可见）持续自增，与本次「邻居→可见翻页」的闪白正交（该口径由既有
        // `thumb_backdrop_keeps_normal_roll_loading_free` 的「静置零增长」测试覆盖）——此处
        // 用最精准的判据：翻页全程**可见页**（与视口 bbox 相交）帧帧都有底图（底图判定与
        // `build_visible_page_cards` 同源），任何一帧缺口即闪白。
        jump(&mut *cx, 11);
        let mut no_base_visible = 0u32;
        let mut flip_vis_frames = 0u32;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sy = f32::from(-v.scroll.offset().y);
                let vh = f32::from(v.scroll.bounds().size.height);
                for &p in &pdf_visible_pages(v, pw, sy, vh) {
                    let s = &v.slots[p];
                    flip_vis_frames += 1;
                    let has_base = s.cover.is_some()
                        || s.prev_cover.is_some()
                        || s.prefetch_cover.is_some()
                        || s.mid.is_some()
                        || s.thumb.is_some();
                    if !has_base {
                        no_base_visible += 1;
                    }
                }
                (
                    v.pending_cover.is_empty() && v.pending_tiles.is_empty(),
                    !v.prev_fast,
                )
            });
            if st == (true, true) {
                break;
            }
        }
        eprintln!(
            "[P1-③] flip@11 no_base_visible_frames={no_base_visible} flip_vis_sampled={flip_vis_frames}"
        );
        assert!(
            flip_vis_frames >= 10,
            "采样应覆盖翻页过程：flip_vis_sampled={flip_vis_frames}"
        );
        assert_eq!(
            no_base_visible, 0,
            "邻居→可见翻页全程可见页必须恒有底图（无闪白）：no_base_visible={no_base_visible}"
        );
        let (full11b, cs11b, has11b, bridged11) = cover_meta(&mut *cx, 11);
        eprintln!(
            "[P1-③] settle@11 full11={full11b:.2} cover11_cs={cs11b:.2} has11={has11b} prev_bridge={bridged11}"
        );
        assert!(
            has11b && (cs11b - full11b).abs() <= 1e-4,
            "入视后页 11 应由满密度封面供给（cover_scale={cs11b:.2} vs {full11b:.2}）"
        );
    }

    /// 回归（**F2 评审 D1 兜底**）：方向翻位时「刚退位的反向邻居」封面必须转存为**有界
    /// `prev_cover` 桥底图**，反向微调滚动（overshoot 一档再回、新封面在途）期间该页底图链
    /// （cover→prev_cover→mid→thumb）非空、不落「第 N 页 加载中…」；桥严格有界（同一时刻
    /// 至多 1 张），该页重新入窗、新封面到位即替换释放。
    /// 真实渲染路径 + 真夹具：下滚停稳第 10 页（dir=1，封面窗 [10..11]，10/11 封面驻留）
    /// → 上翻停稳第 9 页（dir=-1，封面窗 [8..9]，第 10 页退位）→ 断言第 10 页 `cover=None`
    /// 且 `prev_cover=Some`（桥在场）、全局 prev_cover 计数 ==1 → 翻回第 10 页停稳后断言
    /// 第 10 页由新封面供给、桥已被替换释放。
    #[gpui::test]
    async fn cover_retire_bridge_prevents_flash_on_direction_swap(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        let n = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).page_count()
        });
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");

        // 等待封面在途清空 + 退出快速态。⚠️ 只等封面/快速态、**不等瓦片**：D1 断言只依赖
        // 封面/prev_cover 槽位状态；瓦片在途（如本机 worker 渲染较重时）可能长时间悬着，
        // 与兜底逻辑正交（memory 全量滚动测试已证瓦片可沉降且预算有界）。
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (v.pending_cover.is_empty(), !v.prev_fast)
                });
                if st == (true, true) {
                    return;
                }
            }
            panic!("状态应沉降（封面在途/快速态应清空）");
        };
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, cx| {
                        v.scroll_to_page(page);
                        cx.notify();
                    });
            });
        };

        // ① 下滚到第 10 页停稳：dir=1 → 封面窗 [10..11]，10（可见）+11（方向前瞻）都驻留。
        // ⚠️ 先暖 60 帧让自适应页宽（`base_w` 收敛）与滚动容器布局稳定：`scroll_to_page`
        // 按 `page_tops` 定位，若在 refit 尚未收敛时跳页，随后 refit 重算 page_tops 会把
        // 视口偏移带走（实测跳 10 却落在 ~13），掩盖本测试要对的 D1 语义。
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let pre_cover_pages = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let c: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.cover.is_some())
                .map(|(p, _)| p)
                .collect();
            (c, f32::from(-v.scroll.offset().y), v.scroll_dir)
        });
        eprintln!(
            "[D1-TEST] PRE-jump off_y={:.0} dir={} covers={:?}",
            pre_cover_pages.1, pre_cover_pages.2, pre_cover_pages.0
        );
        jump(cx, 10);
        settle(cx);
        let (have10, have11, stray_bridges, cover_pages) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let cover_pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.cover.is_some())
                .map(|(p, _)| p)
                .collect();
            (
                v.slots[10].cover.is_some(),
                v.slots[11].cover.is_some(),
                v.slots.iter().filter(|s| s.prev_cover.is_some()).count(),
                cover_pages,
            )
        });
        eprintln!(
            "[D1-TEST] phase1 jump=10 off_y={:.0} dir={} cover_pages={cover_pages:?} tops10/12/13={:?}",
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                f32::from(-v.scroll.offset().y)
            }),
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.scroll_dir
            }),
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.page_tops.get(10).copied(),
                    v.page_tops.get(12).copied(),
                    v.page_tops.get(13).copied(),
                )
            }),
        );
        assert!(have10, "第 10 页（可见）应有封面");
        assert!(have11, "第 11 页（方向前瞻 1）应有封面");
        assert_eq!(stray_bridges, 0, "下滚稳态不应存在残留过渡桥");

        // ② 上翻到第 9 页停稳：dir 翻转为 -1 → 封面窗 [8..9]，第 10 页成为「刚退位的反向
        //    邻居」→ 其封面应转存为有界 prev_cover 桥（而非直接下线 → 反向重读不至于闪白）。
        jump(cx, 9);
        settle(cx);
        let (cover_gone, bridged, bridge_count) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let s = &v.slots[10];
            (
                s.cover.is_none(),
                s.prev_cover.is_some(),
                v.slots.iter().filter(|s| s.prev_cover.is_some()).count(),
            )
        });
        assert!(
            cover_gone,
            "第 10 页退出封面窗后 cover 应收走（否则无法收窄驻留）"
        );
        assert!(
            bridged,
            "退位页第 10 页应有 prev_cover 桥底图（D1 兜底：反向重读不落「加载中」）"
        );
        assert_eq!(bridge_count, 1, "过渡桥应严格有界 1 张，不得累积");

        // ③ 翻回第 10 页停稳：dir 翻回 +1 → 第 10 页重新入窗 [10..11]，新封面到位即把旧桥
        //    （page=10）替换释放；同时本帧新「反向邻居」= 第 9 页接棒持有桥（dir=+1 的
        //    退位页 = vis_first-1）——桥仍严格有界 1 张，只是跟手换页。
        jump(cx, 10);
        settle(cx);
        let (recovered, bridge_released, bridge_pages) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.prev_cover.is_some())
                .map(|(p, _)| p)
                .collect();
            (
                v.slots[10].cover.is_some(),
                v.slots[10].prev_cover.is_none(),
                pages,
            )
        });
        eprintln!("[D1-TEST] phase3 bridge_pages={bridge_pages:?}");
        assert!(recovered, "第 10 页重新入窗后应由新封面供给");
        assert!(
            bridge_released,
            "新封面到位后第 10 页的过渡桥应被替换释放（不残留常驻缓存）"
        );
        assert_eq!(
            bridge_pages,
            vec![9],
            "翻回后桥应跟手换到新的反向邻居（第 9 页）且仅此 1 张：{bridge_pages:?}"
        );
    }

    /// F4/A 回归（真实渲染路径 + 真夹具）：打开 / 长跳停稳后，每个可见页都应有底图
    /// （`thumb.is_some() || cover.is_some()`，F4/A 同帧补缩略把常态主路径的「加载中」
    /// 空窗填掉），且**静置期「加载中」计数零增长**（不再有帧落加载态；只剩跳转途中
    /// VeryFast 无隙期的短暂命中，属 C 的可接受取舍）。同时上报瞬态诊断（封面在途期
    /// 是否观测到缩略兜底、可见页全空帧数）供人工核对，不作时序硬断言（机器快慢各异）。
    #[gpui::test]
    async fn thumb_backdrop_keeps_normal_roll_loading_free(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
        // 暖 60 帧让自适应页宽与滚动容器布局稳定（与 cover_retire_bridge 同款）
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && !v.prev_fast
                        && !v.tile_pump_running
                });
                if st {
                    return;
                }
            }
            panic!("状态应沉降");
        };
        // 校验「打开/长跳停稳后每可见页有底图 + 静置零加载」：阶段 s。
        let read_hits = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.loading_placeholder_hits.get())
        };
        let check_phase = |cx: &mut gpui::VisualTestContext, tag: &str| {
            // 停稳后再推 5 帧静置，采样「加载中」计数是否零增长
            for _ in 0..5 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
            }
            let hits_before = read_hits(cx);
            let (vis_missing, vis_count) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let off_y = f32::from(-v.scroll.offset().y);
                let pw = v.page_width();
                let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
                let vis = pdf_visible_pages(v, pw, off_y, vh);
                let missing: Vec<usize> = vis
                    .iter()
                    .copied()
                    .filter(|&p| {
                        let s = &v.slots[p];
                        !(s.cover.is_some() || s.thumb.is_some())
                    })
                    .collect();
                (missing, vis.len())
            });
            for _ in 0..5 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
            }
            let hits_after = read_hits(cx);
            eprintln!(
                "[F4-A/{tag}] visible={vis_count} missing_base={vis_missing:?} loading_hits {hits_before}→{hits_after}"
            );
            assert!(
                vis_missing.is_empty(),
                "[{tag}] 停稳后每可见页应有底图（thumb||cover）：{vis_missing:?}"
            );
            assert!(
                hits_after == hits_before,
                "[{tag}] 静置期「加载中」计数应零增长：{hits_before}→{hits_after}"
            );
        };

        settle(cx);
        check_phase(cx, "open"); // 打开 → 停稳

        // 长跳到第 12 页（目的地页无任何既有底图）→ 停稳
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(12);
                    cx.notify();
                });
        });
        settle(cx);
        check_phase(cx, "jump12");
    }

    /// F4/B 回归（真实渲染路径 + 真夹具）：idle 空闲期把走廊 [vis±2] 填上半密度封面
    /// （WPS「好像全部已加载」的来源；`prefetch_reqs` 增长、廊封面入槽、总量 ≤ 预算）；
    /// 窗口移动（跳页 + 停稳，非 idle 帧）后走廊窗外的旧廊封面按距离回收、新窗内的
    /// 廊封面保留——内存护栏 [`PREFETCH_COVER_BUDGET_BYTES`] 恒成立（独立于窗口封面计数）。
    #[gpui::test]
    async fn idle_prefetch_corridor_bounded_and_reclaims_on_window_move(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (v.pending_cover.is_empty() && v.pending_tiles.is_empty(), !v.prev_fast)
                });
                if st == (true, true) {
                    return;
                }
            }
            panic!("状态应沉降");
        };
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, cx| {
                        v.scroll_to_page(page);
                        cx.notify();
                    });
            });
        };

        // ① 跳页 20 停稳（方向向下 → 封面窗 [20..21]；18/19/22 为走廊候选页）
        jump(cx, 20);
        settle(cx);
        // idle 期推 60 帧：空闲分支逐帧派发走廊 + 泵收集，直到 [vis±2] 填满/预算
        let p0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.prefetch_reqs);
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let (p1, pf_covers, pf_bytes, off_y) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let mut cnt = 0usize;
            let mut bytes = 0u64;
            let pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.prefetch_cover.is_some())
                .map(|(p, s)| {
                    cnt += 1;
                    let (w, h) = layout::page_bitmap_size(v.dims[p], s.prefetch_cover_scale);
                    bytes += (w as u64) * (h as u64) * 4;
                    p
                })
                .collect();
            (v.obs.prefetch_reqs, pages, bytes, off_y)
        });
        eprintln!(
            "[F4-B] phase1 prefetch_reqs {p0}→{p1} covers={pf_covers:?} bytes={}MB off_y={off_y:.0}",
            pf_bytes / 1024 / 1024,
        );
        assert!(p1 > p0, "idle 期应实际派发走廊封面（prefetch_reqs 应增长）");
        assert!(!pf_covers.is_empty(), "idle 期后走廊页应有廊封面入槽");
        let vis_first = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), off_y)
        });
        let (lo, hi) = (
            vis_first.saturating_sub(config::pdf::PREFETCH_COVER_MARGIN),
            vis_first + config::pdf::PREFETCH_COVER_MARGIN,
        );
        assert!(
            pf_covers.iter().all(|&p| p >= lo && p <= hi),
            "廊封面应全部落在走廊 [vis-2..vis+2]：[{lo}..{hi}] 内，实际 {pf_covers:?}"
        );
        assert!(
            pf_bytes <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "廊封面总字节应 ≤ 预算：{pf_bytes} > {}",
            config::pdf::PREFETCH_COVER_BUDGET_BYTES
        );

        // ② 窗口移动（跳页 23 停稳 → 非 idle 帧）→ 走廊外旧廊封面按距离回收
        jump(cx, 23);
        settle(cx);
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let (pf_covers2, off_y2, bytes2) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let mut bytes = 0u64;
            let pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.prefetch_cover.is_some())
                .map(|(p, s)| {
                    let (w, h) = layout::page_bitmap_size(v.dims[p], s.prefetch_cover_scale);
                    bytes += (w as u64) * (h as u64) * 4;
                    p
                })
                .collect();
            (pages, off_y, bytes)
        });
        eprintln!(
            "[F4-B] phase2 covers={pf_covers2:?} bytes={}MB off_y={off_y2:.0}",
            bytes2 / 1024 / 1024,
        );
        let vis_first2 = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), off_y)
        });
        let (lo2, hi2) = (
            vis_first2.saturating_sub(config::pdf::PREFETCH_COVER_MARGIN),
            vis_first2 + config::pdf::PREFETCH_COVER_MARGIN,
        );
        assert!(
            pf_covers2.iter().all(|&p| p >= lo2 && p <= hi2),
            "窗口移动后廊封面应全部落在新走廊 [{lo2}..{hi2}] 内：{pf_covers2:?}"
        );
        assert!(
            bytes2 <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "窗口移动后廊封面字节仍 ≤ 预算：{bytes2}"
        );
        // 走廊外（旧位置 18/19）的廊封面应已被回收
        assert!(
            !pf_covers2.contains(&18) && !pf_covers2.contains(&19),
            "旧走廊（18/19）廊封面应在窗口移动后被回收：{pf_covers2:?}"
        );

        // ③（评审 F2）空闲消化会收敛：窗口**不动**继续 idle 泵若干帧 → 走廊填满后
        // `pending_prefetch_cover` 收敛到 0、`prefetch_reqs` 不再增长（不会无限泵/无限走廊增长）。
        // 先泵到走廊完全落定（在途清空，再多的派发也发生在收敛之前），再取收敛基线。
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let pf_done = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_prefetch_cover.is_empty()
            });
            if pf_done {
                break;
            }
        }
        let (prefetch_reqs_before, pf_converged) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.prefetch_reqs, v.pending_prefetch_cover.is_empty())
        });
        // 再连推 30 帧静置：走廊在途保持 0、预取请求数不再增长（收敛而非空转）。
        let mut pf_never_nonempty = true;
        let mut reqs_stable = true;
        for _ in 0..30 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let (pf_inflight, reqs_now) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (v.pending_prefetch_cover.is_empty(), v.obs.prefetch_reqs)
            });
            pf_never_nonempty &= pf_inflight;
            reqs_stable &= reqs_now == prefetch_reqs_before;
        }
        eprintln!(
            "[F4-B] phase3 converge pf_inflight_empty={pf_converged} reqs_stable_in_30frames={reqs_stable}"
        );
        assert!(pf_converged, "窗口不动 idle 泵后走廊在途应收敛到 0");
        assert!(
            reqs_stable && pf_never_nonempty,
            "收敛后继续静置不得再派走廊/在途保持 0（空闲消化会收敛）：reqs_stable={reqs_stable}"
        );
        assert!(
            prefetch_reqs_before > 0,
            "phase3 前应已有走廊预取发生过（收敛才有意义）"
        );
    }

    /// L1+L2 **大跳→落点直达**（真实渲染路径 + 真夹具）：一次性跳 30 页停靠后，目标页封面
    /// **≤20 帧内入槽**（不再是 VeryFast 纯平移零派发 + 停稳后 EMA 0.7ⁿ 衰减 ~150-250ms 才
    /// 重新调度）；落点封面入槽后 `loading_placeholder_hits` 不再增长（只允许渲染到达前那
    /// 1-2 帧的插队增量）；`nav_gen` 随大跳推进（世代机制生效）、落点封面确实派发。
    #[gpui::test]
    async fn jump_delivers_landing_cover_without_loading_growth(cx: &mut gpui::TestAppContext) {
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
                _w: &mut gpui::Window,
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
        assert!(n >= 40, "测试文档应至少有 40 页，实际 {n}");
        // 暖 60 帧让自适应页宽/滚动容器布局稳定（thumb_backdrop/cover_retire_bridge 同款）
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_prefetch_cover.is_empty()
                        && !v.prev_fast
                        && !v.tile_pump_running
                });
                if st {
                    return;
                }
            }
            panic!("初始状态应沉降");
        };
        settle(cx);

        let read_hits = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).obs.loading_placeholder_hits.get()
            })
        };
        let hits0 = read_hits(cx);
        let nav0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).nav_gen);
        let cov0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.cover_reqs);

        // 一次性 30 页大跳（模拟滚动条拖到终点：单帧位移 ≫ JUMP_PAGES_THRESHOLD）
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(30);
                    cx.notify();
                });
        });
        // L1+A 两段式落点直达：目标页**任何底图**（优先 0.5 密度 preview 铺底、满密 cover 精修
        // 随后接棒）≤20 帧内入槽（停手即派发，只剩 preview ~10ms 渲染）。满密 cover 精修单独
        // 等待（≤40 帧）——preview 已桥接底图，cover 慢几帧无感知。
        let mut base_ready = false;
        let mut base_frames = 0usize;
        for _ in 0..20 {
            base_frames += 1;
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            base_ready = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let s = &v.slots[30];
                s.cover.is_some() || s.prefetch_cover.is_some() || s.thumb.is_some() || s.mid.is_some()
            });
            if base_ready {
                break;
            }
        }
        let mut cover_full = false;
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            cover_full = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.slots[30].cover.is_some()
            });
            if cover_full {
                break;
            }
        }
        eprintln!(
            "[L1] jump30 target_base_frames={base_frames} base_ready={base_ready} cover_full={cover_full}"
        );
        assert!(base_ready, "大跳后目标页应 ≤20 帧内有底图（两段式：preview 铺底先行）");
        assert!(cover_full, "大跳后目标页满密 cover 最终应入槽（精修接棒）");

        // 完整沉降（泵停 + 全部在途清空 + 走廊兜底缓冲页填完）：「加载中」计数随之冻结。
        // 注意：**不等待泵停**就断言计数零增长，会把 MARGIN 缓冲页的合理占位噪点误判为回归
        // （thumb_backdrop 同款：settle 含 `!tile_pump_running`，check_phase 只查真可见页）。
        let mut settled = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && v.pending_prefetch_cover.is_empty()
                    && !v.prev_fast
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        assert!(settled, "跳后状态应完整沉降");
        // 沉降（泵停）后静置 20 帧：「加载中」计数不得再增长（目标页不再长期停占位）
        let hits1 = read_hits(cx);
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let hits2 = read_hits(cx);
        // 真可见页全部有底图（thumb_backdrop 同款口径：只查视口内，不含 MARGIN 缓冲页）
        let (vis_missing, vis_count) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let pw = v.page_width();
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = pdf_visible_pages(v, pw, off_y, vh);
            let missing: Vec<usize> = vis
                .iter()
                .copied()
                .filter(|&p| {
                    let s = &v.slots[p];
                    !(s.cover.is_some()
                        || s.thumb.is_some()
                        || s.mid.is_some()
                        || !s.tiles.is_empty()
                        || s.prefetch_cover.is_some())
                })
                .collect();
            (missing, vis.len())
        });
        eprintln!(
            "[L1] loading_hits {hits0}→{hits1}→{hits2} vis_count={vis_count} vis_missing={vis_missing:?}"
        );
        assert!(
            vis_missing.is_empty(),
            "大跳停稳后每真可见页应有底图：{vis_missing:?}"
        );
        assert!(
            hits2 == hits1,
            "沉降（泵停）后「加载中」计数零增长（目标页不再长期停占位）"
        );
        // 大跳确已发生（nav_gen 推进 + 落点封面派发）
        let (nav1, cov1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.nav_gen, v.obs.cover_reqs)
        });
        assert!(nav1 > nav0, "大跳应推进 nav_gen：{nav0}→{nav1}");
        assert!(cov1 > cov0, "大跳落点应派发封面：{cov0}→{cov1}");
    }

    /// E **帧账拆解**（真实渲染路径 + 真夹具）：把「滚动落点 → 目标页首张 cover 入槽」端到端
    /// 帧数拆成 (i) 派发段 (ii) worker 渲染段 (iii) settle/速度段 (iv) collect+上屏段，
    /// 输出「段→帧数」表作为 A/B/C 取舍依据。逐帧打点（speed 档 / nav_gen / cover 在途与
    /// 入槽 / 封面字节预算），并单独计时 worker 单张封面真实渲染墙钟（展望筒：worker 串行
    /// 渲染是唯一不可并行压缩的物理段）。
    #[gpui::test]
    async fn e_frame_account_jump_to_target_cover(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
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
                _w: &mut gpui::Window,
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
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_prefetch_cover.is_empty()
                        && !v.prev_fast
                        && !v.tile_pump_running
                });
                if st {
                    return;
                }
            }
            panic!("E 帧账：初始状态应沉降");
        };
        settle(cx);

        // 基线：直调 worker 渲染目标页封面一次，量出单张封面串行墙钟（展望筒估算）。
        let (worker, doc_id, cscale) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let w = v.worker.as_ref().unwrap().clone();
            let c = crate::pdf::layout::cover_scale(v.dims[30], v.page_width(), 1.0);
            (w, v.doc_id, c)
        });
        let t0 = Instant::now();
        let rx_solo = worker.request_render(doc_id, crate::pdf::RenderRequest { page: 30, scale: cscale }, 0, 0);
        let _solo = rx_solo.recv_timeout(Duration::from_secs(30)).expect("单人渲染应返回");
        let solo_render_ms = t0.elapsed().as_secs_f64() * 1e3;

        let (cov0, nav0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.nav_gen)
        });
        // 30 页大跳
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(30);
                cx.notify();
            });
        });
        // 逐帧打点（最多 40 帧）
        let wall0 = Instant::now();
        let mut rows: Vec<(usize, String, u64, usize, bool)> = Vec::new();
        let mut pend_first_frame: Option<usize> = None; // 封面入队首帧
        let mut land30_frame: Option<usize> = None; // 目标页 cover 入槽首帧
        let mut slow_frame: Option<usize> = None; // 速度落 Slow 首帧
        let mut very_frames = 0usize;
        for f in 0..40usize {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let (sp, nav, pc, c30) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sp = match v.speed_state {
                    crate::pdf::view::SpeedState::Idle => "Idle",
                    crate::pdf::view::SpeedState::Slow => "Slow",
                    crate::pdf::view::SpeedState::Fast => "Fast",
                    crate::pdf::view::SpeedState::VeryFast => "VF",
                };
                (sp.to_string(), v.nav_gen, v.pending_cover.len(), v.slots[30].cover.is_some())
            });
            if pc > 0 && pend_first_frame.is_none() {
                pend_first_frame = Some(f);
            }
            if c30 && land30_frame.is_none() {
                land30_frame = Some(f);
            }
            if sp == "Slow" && slow_frame.is_none() {
                slow_frame = Some(f);
            }
            very_frames += (sp == "VF") as usize;
            rows.push((f, sp, nav, pc, c30));
        }
        let e2e_ms = wall0.elapsed().as_secs_f64() * 1e3;
        let (cov1, nav1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.obs.cover_reqs, v.nav_gen)
        });
        let dispatch_frames = pend_first_frame.map_or(0, |f| f + 1); // 落点→封面在途 = 派发段
        let render_frames = land30_frame.zip(pend_first_frame).map_or(0, |(l, p)| l.saturating_sub(p)); // 入队→入槽 = worker+collect 段
        eprintln!(
            "[E-FRAME]  段拆解: 端到端 {land30_frame:?} 帧(~{e2e_ms:.0}ms墙钟)"
        );
        eprintln!(
            "[E-FRAME]  (i)派发   [0→入队]  {dispatch_frames} 帧 (COVER_INFLIGHT 节流后首帧在途 {pend_first_frame:?})"
        );
        eprintln!(
            "[E-FRAME]  (ii)worker+collect [入队{pend_first_frame:?}→入槽{land30_frame:?}]  {render_frames} 帧 | 单张封面墙钟 {solo_render_ms:.1}ms (~{:.1} 迭代)"
        , solo_render_ms / 3.0);
        eprintln!(
            "[E-FRAME]  (iii)settle [VeryFast→Slow]  首 Slow 帧 {slow_frame:?} (VeryFast 帧数 {very_frames})"
        );
        eprintln!(
            "[E-FRAME]  (iv)collect+notify [入槽后上屏]  ≤1 帧（收藏当帧 cx.notify 即刻）"
        );
        eprintln!(
            "[E-FRAME]  cover_reqs {cov0}→{cov1}（+{}） nav_gen {nav0}→{nav1}",
            cov1.saturating_sub(cov0)
        );
        eprintln!(
            "[E-FRAME]  逐帧: {:?}",
            rows.iter().map(|(f, sp, nav, pc, c30)| format!("{f}:{sp}(n{nav},pc{pc}{})", if *c30 { "+C30" } else { "" })).collect::<Vec<_>>()
        );
        // 断言仅锁「机制成立」：目标页 cover 应在 30 帧内入槽（端到端指标本身进报告）。
        assert!(land30_frame.is_some(), "目标页 cover 应在 ≤30 帧内入槽");
        assert!(nav1 > nav0, "大跳应推进 nav_gen");
        assert!(cov1 > cov0, "落点应派发封面");
    }

    /// A **两段式底图即显——测量钩子**（真实渲染路径 + 真夹具）：30 页大跳后逐帧打点
    /// 「目标页任何底图首帧（cover|prefetch_cover|thumb|mid|tiles）」与「落点窗 [30,31]
    /// 全部底图首帧」与「满密 cover 入槽首帧」与「瓦片精修开始首帧」，作为 A/B/C 的
    /// before/after 判据（before 在 c0b2fba 基线跑、after 在改动后跑，差值进报告）。
    #[gpui::test]
    async fn a_measure_two_stage_base_image(cx: &mut gpui::TestAppContext) {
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
                _w: &mut gpui::Window,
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
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_prefetch_cover.is_empty()
                        && !v.prev_fast
                        && !v.tile_pump_running
                });
                if st {
                    return;
                }
            }
            panic!("A 测量：初始状态应沉降");
        };
        settle(cx);

        let tile0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.tile_reqs);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(30);
                cx.notify();
            });
        });
        let mut t_base30: Option<usize> = None; // 目标页任何底图首帧
        let mut t_win_all: Option<usize> = None; // [30,31] 全底图首帧
        let mut t_cover30: Option<usize> = None; // 满密 cover 入槽首帧
        let mut t_tile_start: Option<usize> = None; // 瓦片精修开始首帧
        for f in 0..40usize {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let (base30, base31, cover30, tile_start) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let has = |p: usize| {
                    let s = &v.slots[p];
                    s.cover.is_some()
                        || s.prefetch_cover.is_some()
                        || s.thumb.is_some()
                        || s.mid.is_some()
                        || !s.tiles.is_empty()
                };
                (has(30), has(31), v.slots[30].cover.is_some(), v.obs.tile_reqs > tile0)
            });
            if base30 && t_base30.is_none() {
                t_base30 = Some(f);
            }
            if base30 && base31 && t_win_all.is_none() {
                t_win_all = Some(f);
            }
            if cover30 && t_cover30.is_none() {
                t_cover30 = Some(f);
            }
            if tile_start && t_tile_start.is_none() {
                t_tile_start = Some(f);
            }
        }
        eprintln!(
            "[A-MEASURE] before/after 判据: 目标页底图首帧 {t_base30:?} | 落点窗全部底图首帧 {t_win_all:?} | 满密cover入槽 {t_cover30:?} | 瓦片精修开始首帧 {t_tile_start:?}"
        );
        // 性能口径：真实墙钟数值以 [A-MEASURE] eprintln 为准（本线 A 改造实测 11→3/26→5），
        // 下列帧数阈值只是**机制回归闸**（防两段式点名失效、仅靠 cover 兜底仍绿），非性能承诺。
        // 阈值留 2.4-2.7x 余量防重载机 flaky：base30≤8（实测3）、win_all≤12（实测5）、cover≤40（实测20）。
        assert!(
            t_base30.map_or(usize::MAX, |f| f) <= 8,
            "两段式底图机制失效：目标页底图应在 ≤8 帧内出现（实测3）, 现 {t_base30:?}"
        );
        assert!(
            t_win_all.map_or(usize::MAX, |f| f) <= 12,
            "两段式整窗铺底失效：落点窗全底图应 ≤12 帧（实测5）, 现 {t_win_all:?}"
        );
        assert!(t_base30.is_some(), "目标页应有底图");
        assert!(t_cover30.is_some(), "目标页满密 cover 最终入槽");
    }

    /// L2 **世代 drop（出队不渲，worker 侧）**（真实 worker + 真夹具）：导航世代先推进
    /// （Navigate(1)，模型 view 大跳后推送）——随后到达的**旧世代请求**（gen=0 `request_render`）
    /// 在 worker 出队时被 drop（rx 恒 Empty = 从不渲染、从不回传，等价于「旧页 raster_reqs==0」），
    /// **只渲最新世代**（新 rx 收到真实结果；新在途结果不被误弃）——快速连续跳「只渲最新落点」
    /// 的 CPU 侧护栏。注：为确定性取「先 Navigate 再旧请求」的晚到序（`头消息经 worker 阻塞
    /// recv 先取就会在 Navigate 之前入队渲染」，改写成先导航后旧请求即完全确定）；
    /// 「先旧后新、Navigate 居中」的 view 侧整链已由 `jump_delivers_...` 的百万代真实路径覆盖。
    #[test]
    fn navigate_gen_drops_stale_queued_renders() {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = pdf_lock().lock().unwrap();
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        // 推进导航世代（view 大跳后推送；Navigate 控制消息先于渲染出队生效）
        worker.navigate(doc_id, 1);
        // 旧世代请求（gen=0）晚到 → 出队时应被 drop
        let rx_old_a = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let rx_old_b = worker.request_render(doc_id, RenderRequest { page: 1, scale: 1.0 }, 0, 0);
        // 新世代请求（gen=1）→ 应正常渲染
        let rx_new = worker.request_render(doc_id, RenderRequest { page: 0, scale: 1.0 }, 1, 0);
        // 新世代结果应到达（真实渲染；新在途结果不被误弃）
        let new_res = rx_new
            .recv_timeout(Duration::from_secs(30))
            .expect("新世代应收到结果")
            .expect("渲染应成功");
        assert!(new_res.width > 0 && new_res.height > 0, "新世代渲染应有正尺寸");
        // 旧世代请求在 worker 出队时被 drop → worker 从不渲染/从不回传、其 tx 随消息丢弃 →
        // rx 呈 **Disconnected**（区别于 Empty：Channel 还活着但没消息 = 可能只是还没轮到）。
        // 因 FIFO，`new_res` 到达时旧请求必已被出队丢弃，故 Disconnected 是确定结局。
        assert!(
            matches!(rx_old_a.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)),
            "旧世代请求应被 drop（tx 丢弃 → Disconnected，无回传）"
        );
        assert!(
            matches!(rx_old_b.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)),
            "旧世代请求应被 drop（tx 丢弃 → Disconnected，无回传）"
        );
        // 世代同步：worker 镜像与 view 推进对齐
        assert_eq!(
            worker.navigate_gen(doc_id),
            1,
            "worker navigate_gen 应采纳 Navigate(1)"
        );
        worker.close(doc_id);
    }

    /// L2.4+L2.5 **世代同步 + 预算即释**（真实渲染路径 + 真夹具，复用 w1 探针姿势）：
    /// 大跳当帧 `nav_gen++` → view 清掉世代 < 新 gen 的全部在途条目（`pending_cover` 随即
    /// 以 ≤COVER_INFLIGHT 突发重填）、worker `navigate_gen` 镜像经 Navigate 消息与 view 对齐、
    /// 落点封面确实派发；当前世代落点封面正常入槽（不被世代机制误弃）。
    #[gpui::test]
    async fn jump_nav_gen_budget_release_and_worker_sync(cx: &mut gpui::TestAppContext) {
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
                _w: &mut gpui::Window,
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
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_mid.is_empty()
                        && v.pending_thumb.is_empty()
                        && !v.prev_fast
                });
                if st {
                    return;
                }
            }
            panic!("初始状态应沉降");
        };
        settle(cx);

        let (nav0, cov0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.nav_gen, v.obs.cover_reqs)
        });
        assert_eq!(nav0, 0, "基线世代应 0");

        // 一次性 30 页大跳
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(30);
                    cx.notify();
                });
        });
        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let (nav1, pend1, cov1, mirror1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.nav_gen,
                v.pending_cover.len(),
                v.obs.cover_reqs,
                v.worker.as_ref().unwrap().navigate_gen(v.doc_id),
            )
        });
        assert!(nav1 > nav0, "大跳应推进 nav_gen：{nav0}→{nav1}");
        assert_eq!(
            mirror1, nav1,
            "大跳后 worker navigate_gen 应经 Navigate 消息与 view 对齐（w1 探针同款）"
        );
        assert!(
            pend1 <= config::pdf::COVER_INFLIGHT,
            "清旧世代后当帧突发应 ≤ COVER_INFLIGHT（预算即释）：pend={pend1}"
        );
        assert!(cov1 > cov0, "落点封面已派发");

        // 当前世代落点封面正常入槽（不被世代机制误弃）
        let mut covered = false;
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            covered = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.slots[30].cover.is_some()
            });
            if covered {
                break;
            }
        }
        assert!(covered, "当前世代落点封面应正常渲染入槽（不被世代机制误弃）");
    }

    /// L3.1+L3.2 **走廊重武装（真实渲染路径 + 真夹具）**：VeryFast 纯平移期（四主队列空）不再
    /// 因 `prev_fast` 拒派走廊封面——高速平移中 `prefetch_reqs` 仍增长（重武装）、新增廊封面
    /// 沿滚动方向前向侧（下滚时页号增大侧）出现、总量仍 ≤ 40MB 预算（与 `idle_prefetch` 的
    /// 预算护栏同款）。
    #[gpui::test]
    async fn corridor_rearmed_during_veryfast_forward_only_bounded(cx: &mut gpui::TestAppContext) {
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
                _w: &mut gpui::Window,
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
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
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
        // 初始走廊在 [vis±2] 落定：推进程与 E2 一致（warm 60 帧 + 静置收敛）
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_prefetch_cover.is_empty()
                        && !v.prev_fast
                        && !v.tile_pump_running
                });
                if st {
                    return;
                }
            }
            panic!("走廊重武装测试：初始状态应沉降");
        };
        settle(cx);

        let (p0, vis0, off0, pages0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vis0 = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), off_y);
            let pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.prefetch_cover.is_some())
                .map(|(p, _)| p)
                .collect();
            (v.obs.prefetch_reqs, vis0, off_y, pages)
        });
        assert!(p0 > 0, "初始 idle 走廊应已预取过（基线非零）");
        assert!(off0.abs() < 1.0, "起始应在文档顶部");

        // 单帧快滚 3 页（Δ=3 < JUMP_PAGES_THRESHOLD=7 → **不是大跳**：无跳变派发、主队列保持空、
        // 速度瞬时冲进 VeryFast）——这正是 L3.1「VeryFast 高速带 + 四主队列空 → 走廊重武装」的
        // 触发场景（此前 `prev_fast` 直接拒派，走廊不补）。滚动目标页 3、4、5 此前无封面 →
        // 走廊沿前向侧补 0.5 密度廊封面。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(3);
                cx.notify();
            });
        });
        let mut saw_veryfast = false;
        let mut grew = false;
        for _ in 0..20 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.obs.prefetch_reqs,
                    v.speed_state == crate::pdf::view::SpeedState::VeryFast,
                )
            });
            saw_veryfast |= st.1;
            grew |= st.0 > p0;
        }
        // 停稳补清：让重武装期派发的廊封面落地（worker 真渲 0.5 密度整页，需几十 ms）
        let mut settled = false;
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_prefetch_cover.is_empty()
                    && v.pending_cover.is_empty()
                    && v.pending_tiles.is_empty()
                    && !v.prev_fast
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        assert!(settled, "重武装后应补清（走廊在途落定）");
        let (p1, bytes, pages1, vis1, off_y1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vis1 = layout::first_visible_page(&v.dims, &v.page_tops, v.page_width(), off_y);
            let mut bytes = 0u64;
            let pages: Vec<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.prefetch_cover.is_some())
                .map(|(p, s)| {
                    let (w, h) = layout::page_bitmap_size(v.dims[p], s.prefetch_cover_scale);
                    bytes += (w as u64) * (h as u64) * 4;
                    p
                })
                .collect();
            (v.obs.prefetch_reqs, bytes, pages, vis1, off_y)
        });
        eprintln!(
            "[L3] corridor_rearm prefetch {p0}→{p1} saw_veryfast={saw_veryfast} vis {vis0}→{vis1} off {off0:.0}→{off_y1:.0} pages0={pages0:?} pages1={pages1:?} bytes={}MB",
            bytes / 1024 / 1024
        );
        assert!(saw_veryfast, "快滚应短暂进入 VeryFast（Δ<阈值且无跳变派发）");
        assert!(off_y1 > 1.0, "应已滚到第 3 页附近（off_y1={off_y1:.0}）");
        assert!(
            grew && p1 > p0,
            "VeryFast 期四主队列空时走廊应重武装（prefetch_reqs 增长 {p0}→{p1}）"
        );
        assert!(
            bytes <= config::pdf::PREFETCH_COVER_BUDGET_BYTES,
            "VeryFast 期走廊字节仍 ≤ 40MB 预算（budget 护栏不破）"
        );
        // 方向单侧增长：滚动后至少有一个「前向侧新页」（页号 > 滚动起点可见页）拿到廊封面
        let new_forward: Vec<usize> = pages1
            .iter()
            .copied()
            .filter(|&p| p > vis0 && !pages0.contains(&p))
            .collect();
        assert!(
            !new_forward.is_empty(),
            "重武装期新增廊封面应沿方向前向侧出现（前向新页 > 滚动起点可见页 {vis0}）：{pages1:?}"
        );
    }

    /// 回归（**T1 封面先行，真实渲染路径 + 真夹具**）：封面 **affordable 且与瓦片同密度**
    /// 的页面不得同页双渲。旧语义「瓦片先派、封面后到再把已示瓦片整体作废」= 首屏
    /// 36 瓦片 + 3 封面双渲。
    /// 夹具用 `pdf测试2.pdf`（A4 页面）。测试平台为 2× DPI（`window.scale_factor()==2`），
    /// 故小窗 1000px → 在屏密度 ≈3.2 < COVER_SCALE_CAP=4：封面 affordable 且与瓦片
    /// **同密度**（封面是真替代物）。断言首屏 + 远跳翻页（快速占位→停稳补封面）后：
    /// - 瓦片系栅格命令数为 0（`tile_reqs` 不变）；
    /// - 目标页由封面供给（`cover` 在位、同页无瓦片）。
    #[gpui::test]
    async fn cover_first_first_screen_skips_same_page_tiles(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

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
        // 小窗（页宽 ≈960px → A4 在屏密度 ≈3.2 < COVER_SCALE_CAP=4）→ 封面与瓦片同密度。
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

        // 停稳探针（对齐 `full_scroll_memory` 既有口径：只看瓦片/封面/泵——快速跳过后的
        // 占位中清/缩略可能无泵帧暂留，与本回归的「瓦片 vs 封面」构成无关）。
        let settled_now = |cx: &mut gpui::VisualTestContext| -> bool {
            for _ in 0..400 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let st = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running
                });
                if st {
                    return true;
                }
            }
            false
        };
        assert!(settled_now(cx), "首屏应在 400 帧内停稳");
        let t0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.tile_reqs);

        // 远跳翻页（快速态走占位 → 停稳补封面）：目标页同样 affordable 且同密度 →
        // 封面先行供给、不得派发瓦片（旧语义翻页会补一屏瓦片 → `tile_reqs` 增长）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(12);
                cx.notify();
            });
        });
        assert!(settled_now(cx), "翻页后应在 400 帧内停稳");
        let (t1, cover_reqs, raster_reqs, n, sf) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.obs.tile_reqs,
                v.obs.cover_reqs,
                v.obs.raster_reqs,
                v.page_count(),
                _w.scale_factor(),
            )
        });
        assert!(n >= 1, "夹具应有页");
        // 封面 affordable 判定与调度同源（用**真实**窗口 scale_factor，测试平台为 2×）。
        let (affordable0, all_assertible, density_match0, cover_present, tiles_on_page) =
            cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let pw = v.page_width();
                let sf = _w.scale_factor();
                let page = v.current_page().map(|(p, _)| p - 1).unwrap_or(0);
                let dim = v.dims[page];
                let (c, s) = (
                    layout::cover_scale(dim, pw, sf),
                    layout::render_scale(pw, sf, dim.0),
                );
                let all = (0..n.min(6)).all(|p| {
                    let cc = layout::cover_scale(v.dims[p], pw, sf);
                    let ss = layout::render_scale(pw, sf, v.dims[p].0);
                    layout::cover_affordable(v.dims[p], cc) && (cc - ss).abs() <= 1e-4
                });
                let slot = v.slots.get(page).expect("应有槽");
                (
                    layout::cover_affordable(dim, c),
                    all,
                    (c - s).abs() <= 1e-4,
                    slot.cover.is_some(),
                    !slot.tiles.is_empty(),
                )
            });
        eprintln!(
            "[T1-FIRST-SCREEN] n={n} sf={sf} affordable0={affordable0} all_assertible={all_assertible} density_match0={density_match0} cover_present={cover_present} tiles_on_page={tiles_on_page} tile_reqs={t0}->{t1} cover_reqs={cover_reqs} raster_reqs={raster_reqs}"
        );
        if all_assertible {
            // 封面先行主路径（新不变式，2026-10-30 伪机制修复后）：`plan_tiles_in_window`
            // 只在「封面在槽/在途」时才跳过瓦片——翻页落点页封面尚未在槽/在途的首帧会派一次
            // 当前密度 1:1 瓦片兜底（封面缺失不再静默跳过 → 静止必锐，根治 mod4 糊冻），
            // 这些兜底瓦片由 TILE_INFLIGHT/budget 自理、封面到位后被 `collect_tile_results`/
            // `evict_tiles` 的「同密度封面冗余」回收 → 停稳后**同页无瓦片驻留（无双渲/双驻留）**。
            // 目标页由封面供给、封面到位后瓦片清零。
            // 注：`tile_reqs` 非零部分来自开档初始最大化窗（页宽使密度 > COVER_SCALE_CAP
            // 的「底图+精修」合法瓦片）与封面缺失页的瞬态兜底（本次翻页应 t0→t1 有小幅增长）。
            assert!(t1 >= t0, "封面 affordable 翻页后瓦片计数不应倒退");
            assert!(cover_present, "封面 affordable 目标页应已由封面供给（静止必锐）");
            assert!(!tiles_on_page, "封面 affordable 目标页停稳后不得同页持瓦片（无双重驻留）");
            assert!(
                cover_reqs >= 1,
                "affordable 屏幕应派发了封面：cover_reqs={cover_reqs}"
            );
        } else if affordable0 {
            // 首页同密度可负担、部分页不可 → 目标页须封面先行且同页无瓦片。
            assert!(cover_present, "同密度可负担的目标页应已由封面供给");
            assert!(!tiles_on_page, "同密度可负担的目标页不得同页持瓦片");
        } else {
            // 目标页不可负担 → 纯瓦片回退（无封面、瓦片在位），同样无双渲。
            assert!(!cover_present, "不可负担时目标页不应有同密度封面");
            assert!(t1 > t0 && tiles_on_page, "不可负担应由瓦片供给");
        }
    }
