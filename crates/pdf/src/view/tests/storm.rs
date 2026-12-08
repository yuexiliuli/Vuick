use super::*;

#[gpui::test]
#[ignore]
async fn pdf_scroll_storm_waste(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    // 既有 worker 计时通道（env 门控，OnceLock 惰性初始化 → 任何渲染前 set 即生效）；
    // edition 2024 下 set_var 走 unsafe 块。
    unsafe { std::env::set_var("VUICK_PDF_TIMING", "1") }
    let _guard = test_util::lock().lock().unwrap();
    use std::time::Instant;

    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    let mut last_err: Option<String> = None;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (ok, err) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.is_loaded(),
                v.state.load_error.as_ref().map(|e| e.to_string()),
            )
        });
        last_err = err;
        if ok {
            loaded = true;
            break;
        }
    }
    if !loaded {
        eprintln!("DIAG_STORM_WASTE|NOT_LOADED（长档加载超时） load_error={last_err:?}");
        return;
    }
    // 打开后清尾到停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }

    let (pages, max_off, view_h, pw, dims) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height);
        (
            v.dims.len(),
            (v.total_height - vh).max(0.0),
            vh,
            v.page_width(),
            v.dims.clone(),
        )
    });

    // ---- 阶段 F（第一趟，缓存最冷）：中速拖（每帧 ~0.5 页 → Fast 带，无世代步进，满密
    // 封面每帧派发且全部渲染——suspect「已滚走页封面全量渲 + 结算滞后」的恶劣区）----
    const FAST_PPF: f32 = 0.5;
    let page_h_est = if pages > 0 {
        (max_off + view_h) / pages as f32
    } else {
        900.0
    };
    let frames_f = 160; // ~80 页冷扫，观滞后/回账
    let step_f = FAST_PPF * page_h_est;
    let out_f = run_storm_pass("FAST_0_5ppf", &holder, vcx, frames_f, step_f, max_off);
    // 排回顶部（冷扫只到部分；下一趟从头）。
    storm_drain_and_to_top(&holder, vcx);

    // ---- 阶段 A：极快 flick（每帧 ~8 页 >> 7 页大跳门 → nav_gen 每帧步进 → 队前 drop）----
    const FLICK_PPF: f32 = 8.0;
    const DRAG_PPF: f32 = 2.4;
    let frames_a = ((max_off / (FLICK_PPF * page_h_est)).ceil() as usize + 1)
        .max(20)
        .min(40);
    let out_a = run_storm_pass("FLICK_8ppf", &holder, vcx, frames_a, 0.0, max_off);
    // 阶段 A 后：滚回顶部 + 排空（含走廊），为阶段 B 清干净 worker 队列。
    storm_drain_and_to_top(&holder, vcx);
    // ---- 阶段 B：中快拖（每帧 ~2.4 页 < 7 页 → 无世代步进 → 已派走廊封面不被队前 drop；
    // 此趟 warm cache：显示重拖被 worker raw 缓存抹平）----
    let frames_b = ((max_off / (DRAG_PPF * page_h_est)).ceil() as usize + 1)
        .max(60)
        .min(150);
    let out_b = run_storm_pass("DRAG_2_4ppf", &holder, vcx, frames_b, 0.0, max_off);

    // ---- 阶段 G：网格风暴（「浏览全部页」= 网格视图；task 所述风暴低清 8/帧 + 带宽预熟 +
    // worker 侧 SetGridPrewarm 随中心重定，started 走 VUICK_PDF_TIMING 小尺度 PAGE-RENDER）----
    enter_grid(&holder, vcx);
    for _ in 0..30 {
        storm_pump_frame(vcx);
    }
    let out_g = run_grid_storm_pass(&holder, vcx);

    // ---- 最小需求 floor：直接渲最后 pass 的最终可见页 @ cover scale（理想系统只渲这组）----
    let (worker, doc_id, sf) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.worker.clone().expect("应已连 worker"),
            v.doc_id,
            v.scale_factor,
        )
    });
    let final_vis = out_b.1.clone();
    let (nav_now, zoom_now) = (out_b.5, out_b.6);
    eprintln!("DIAG_STORM_WASTE|BEGIN_MINIMAL");
    let t_min = Instant::now();
    let rxs: Vec<_> = final_vis
        .iter()
        .map(|&p| {
            let s = cover_scale(dims[p], pw, sf);
            worker.request_render(
                doc_id,
                RenderRequest { page: p, scale: s },
                nav_now,
                zoom_now,
            )
        })
        .collect();
    for rx in rxs {
        let _ = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("floor 渲染应成功")
            .expect("floor 渲染结果应为 Some");
    }
    let min_ms = t_min.elapsed().as_secs_f64() * 1e3;

    // ---- 汇总（各 pass + floor）----
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_F frames={frames_f} ppf={FAST_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_f.7,
        out_f.8,
        out_f.9,
        out_f.10,
        out_f.0,
        out_f.1.len(),
        out_f.2,
        out_f.3,
        out_f.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_A frames={frames_a} ppf={FLICK_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_a.7,
        out_a.8,
        out_a.9,
        out_a.10,
        out_a.0,
        out_a.1.len(),
        out_a.2,
        out_a.3,
        out_a.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_B frames={frames_b} ppf={DRAG_PPF:.1} disp={} corridor={} nav_bumps={} vf={} settle_ms={:.0} final_needed={} consumed={} holds_cover={} holds_pref={}",
        out_b.7,
        out_b.8,
        out_b.9,
        out_b.10,
        out_b.0,
        out_b.1.len(),
        out_b.2,
        out_b.3,
        out_b.4
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_FLOOR final_needed={} floor_final_ms={min_ms:.0}",
        final_vis.len()
    );
    eprintln!(
        "DIAG_STORM_WASTE|SUMMARY_G grid_settle_ms={:.0} visible_needed={} consumed={} storm_frames={}/{}",
        out_g.0, out_g.1, out_g.2, out_g.3, out_g.4
    );
}

/// **B2 单密度决策探针（K199 受理门，断言-free）**：只探 worker `request_grid` API 的
/// 延迟/带宽属性，不跑 view 调度器（几何走纯函数、请求直发 worker，零生产代码改动）——
/// 主 agent 按数字裁决「纯单密度 / 双档 / 超帧降密度」。四段 + 基线：
///  - S1 串行延迟表：T_full（=grid_card_width×sf）/ T_512 / T_640（ms/卡，远页冷，3 轮中位）；
///  - S2 并行带填 floor：`grid_visible_range` 全带页**同时**发 640 请求、recv 全部；
///  - S3 预算逐帧结算：模拟单密度调度器每帧放 B 个 640 请求（16ms/帧），统计带 100% 填满帧数/墙钟；
///  - S4 QUICK 温解码三查：同页 T_640冷 vs T_quick vs T_640温（复用解码缓存否）；
///  - 基线：同场景 `run_grid_storm_pass`（现双档）→ settle_dual_ms/needed/consumed。
/// 先进性：进网格 → 清尾到「可视带全员在场 + 视图在途空」→ **空几何沉默 worker 带宽预熟**
/// 再探测（防入口调度 backlog / 预熟后台栅格污染）；sf=1/2 各自独立跑、同一构建（K94）。
///
/// ```text
/// cargo test -p pdf grid_single_density_settle_probe --release -- --ignored --nocapture --test-threads=1
/// （前置：VUICK_PDFIUM=<dist\bin\pdf\pdfium-154.0.8035.0.dll>；夹具 target/pdf测试长.pdf，缺则回退 pdf测试2.pdf）
/// ```
#[gpui::test]
#[ignore]
async fn grid_single_density_settle_probe(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    use std::time::{Duration, Instant};

    // 夹具：优先长档 242p（真实极值 16MB）；缺则回退 pdf测试2.pdf（87p，口径弱一档）。
    let paths = test_util::test_pdf_paths();
    let long = paths[0].parent().expect("夹具父目录").join("pdf测试长.pdf");
    let path = if long.exists() {
        long
    } else {
        eprintln!("NOTE: pdf测试长.pdf 缺失 → 回退 pdf测试2.pdf（87p，密度口径偏弱）");
        paths[0].clone()
    };

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(path.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor().advance_clock(Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    // 清尾停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..120 {
        storm_pump_frame(vcx);
    }

    for &sf in &[1.0f32, 2.0] {
        // sf 覆写走既有测试钩子：窗口 scale_factor（`ensure_window` 每帧重写 `v.scale_factor`）。
        vcx.update(|w, _| w.set_scale_factor(sf));
        for _ in 0..3 {
            let _ = vcx.refresh();
            vcx.run_until_parked();
        }
        // 进入网格取真实滚动容器几何（sf 不改逻辑布局，只改 worker 目标设备 px）。
        enter_grid(&holder, vcx);
        let (worker, doc_id, vw, vh, dims, grid_card) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            (
                v.worker.clone().expect("应已连 worker"),
                v.doc_id,
                b.size.width.as_f32(),
                b.size.height.as_f32(),
                v.dims.clone(),
                v.grid_card_width(),
            )
        });
        // 清尾：待可视带全员在场 + 视图在途空（入口调度 backlog 真清空），再开始探测。
        let layout = grid_layout(&dims, GRID_CARD_WIDTH, GRID_GAP, GRID_PADDING, vw);
        let ok_band = grid_visible_range(&layout, 0.0, vh);
        let Some((b0, b1)) = ok_band else {
            eprintln!("DIAG_GRID_SINGLE|sf={sf:.0}|NO_VIS_BAND vw={vw:.0} vh={vh:.0}");
            continue;
        };
        for _ in 0..1500 {
            storm_pump_frame(vcx);
            let (pg, textured) = vcx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_grid.len(),
                    (b0..=b1).all(|p| v.grid_thumbs.contains_key(&p)),
                )
            });
            if pg == 0 && textured {
                break;
            }
        }
        // 空几何沉默 worker 带宽预熟（近/中带空 → 不再后台逐页栅格，防污染探测窗）。
        let quick_target = grid_quick_target_px(grid_card * sf);
        worker.set_grid_prewarm(
            doc_id,
            grid_card,
            quick_target / sf,
            sf,
            crate::pdf::parser::GridPrewarmGeom {
                center_page: 0,
                window: (0, 0),
                near: (0, 0),
                storm: false,
            },
        );
        for _ in 0..5 {
            storm_pump_frame(vcx);
        }

        // 清残留 view 风暴窗状态：探针模拟**单密度调度**，不继承上一 sf 的突发窗（worker
        // 出队 Grid 若页出 `grid_storm_window_mirror` 直接 drop → 返 None）。世代用合成
        // `u64::MAX`：只测纯 worker 延迟/带宽，禁被 view 调度器镜像世代 drop 污染（K94）。
        worker.set_grid_storm_window(doc_id, None);

        // S1 冷区：每次 sf 用上一 sf 未碰过的区域 + 桶，防 grid 缓存 LRU 残留污染。
        //  sf=1 用 3/4 区；sf=2 用尾区（sf=1 已把 0..62/141..171/181..195/末页 渲进 640 桶）。
        let s1_base = if sf == 1.0 {
            dims.len() * 3 / 4
        } else {
            dims.len().saturating_sub(16)
        };
        let card640 = 640.0f32 / sf;
        let wait = |rx: std::sync::mpsc::Receiver<Option<RenderResult>>| {
            rx.recv_timeout(Duration::from_secs(120)).ok().flatten()
        };
        // 诊断（sf=None 根因排查，最终修为合成世代）：worker 存活 / 缓存态 / 首请求 recv 判别。
        {
            let cache_len = worker.grid_cache_len(doc_id);
            let probe = worker.request_grid(doc_id, s1_base, card640, sf, u64::MAX, u64::MAX);
            let disc = match probe.recv_timeout(Duration::from_secs(10)) {
                Ok(Some(r)) => format!("Ok(Some {}x{})", r.width, r.height),
                Ok(None) => "Ok(None)".to_string(),
                Err(e) => format!("Err({e:?})"),
            };
            eprintln!(
                "DIAG_GRID_SINGLE|sf={sf:.0}|doc_id={doc_id} pages={} cache_len={cache_len} card640={card640:.1} probe_rx={disc}",
                dims.len()
            );
        }

        // ---- S1 串行延迟表（远页冷；3 轮 × 5 页不相交，逐 target 中位）----
        let mut t_full = 0.0f64;
        let mut t_512 = 0.0f64;
        let mut t_640 = 0.0f64;
        for (name, target_px) in [
            ("full", grid_card * sf),
            ("512", 512.0f32),
            ("640", 640.0f32),
        ] {
            let card = target_px / sf;
            let mut rounds = [0.0f64; 3];
            for r in 0..3 {
                let t0 = Instant::now();
                for k in 0..5 {
                    let rx = worker.request_grid(
                        doc_id,
                        s1_base + r * 5 + k,
                        card,
                        sf,
                        u64::MAX,
                        u64::MAX,
                    );
                    let _ = wait(rx);
                }
                rounds[r] = t0.elapsed().as_secs_f64() * 1e3 / 5.0;
            }
            rounds.sort_by(|a, b| a.partial_cmp(b).unwrap());
            match name {
                "full" => t_full = rounds[1],
                "512" => t_512 = rounds[1],
                _ => t_640 = rounds[1],
            }
        }

        // ---- S2 并行带填 floor（全带同发 640、recv 全部）----
        let cards = b1 - b0 + 1;
        let t0 = Instant::now();
        let rxs: Vec<_> = (b0..=b1)
            .map(|p| worker.request_grid(doc_id, p, card640, sf, u64::MAX, u64::MAX))
            .collect();
        let mut got = 0usize;
        for rx in rxs {
            if wait(rx).is_some() {
                got += 1;
            }
        }
        let fill_640_ms = t0.elapsed().as_secs_f64() * 1e3;

        // ---- S3 预算逐帧结算（快滚占位填满延迟，B=4/8/12/16；70% 档冷区）----
        // 注意：同一 sf 内各 B 用同一 640 桶 → B4 为「本轮首次冷填」（render 受带宽限），
        // B8+ 命中 B4 已缓存 → 测「已温带 release-bound 上限」——两者一起构成快滚填满全相
        // （冷首曝 render-bound ≈ cards×T_640；回看/后续带 warm ≈ ceil(cards/B) 帧）。
        let off3 = (layout.total_height - vh).max(0.0) * 0.7;
        let Some((c0, c1)) = grid_visible_range(&layout, off3, vh) else {
            eprintln!("DIAG_GRID_SINGLE|sf={sf:.0}|NO_BAND3 off3={off3:.0}");
            continue;
        };
        let mut settle = String::new();
        for b in [4usize, 8, 12, 16] {
            let mut pending: std::collections::VecDeque<usize> = (c0..=c1).collect();
            let mut inflight: Vec<(usize, std::sync::mpsc::Receiver<Option<RenderResult>>)> =
                Vec::new();
            let mut frames = 0usize;
            let mut done = 0usize;
            let t0 = Instant::now();
            while !pending.is_empty() || !inflight.is_empty() {
                frames += 1;
                for _ in 0..b {
                    if let Some(p) = pending.pop_front() {
                        inflight.push((
                            p,
                            worker.request_grid(doc_id, p, card640, sf, u64::MAX, u64::MAX),
                        ));
                    } else {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
                let mut i = 0;
                while i < inflight.len() {
                    match inflight[i].1.try_recv() {
                        Ok(Some(_)) => {
                            done += 1;
                            inflight.remove(i);
                        }
                        Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            inflight.remove(i);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            i += 1;
                        }
                    }
                }
            }
            settle.push_str(&format!(
                " B{b}={frames}f/{:.0}ms(done={done})",
                t0.elapsed().as_secs_f64() * 1e3
            ));
        }

        // ---- S4 QUICK 温解码三查（同页：640冷 → quick → 640温）----
        let p4 = dims.len() - 1;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, card640, sf, u64::MAX, u64::MAX));
        let t_640_cold = t0.elapsed().as_secs_f64() * 1e3;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, quick_target / sf, sf, u64::MAX, u64::MAX));
        let t_quick = t0.elapsed().as_secs_f64() * 1e3;
        let t0 = Instant::now();
        let _ = wait(worker.request_grid(doc_id, p4, card640, sf, u64::MAX, u64::MAX));
        let t_640_warm = t0.elapsed().as_secs_f64() * 1e3;

        // ---- 基线：现双档 `run_grid_storm_pass`（同场景；风暴首帧中心变 → 恢复真实预熟）----
        let out_g = run_grid_storm_pass(&holder, vcx);

        eprintln!(
            "DIAG_GRID_SINGLE|sf={sf:.0}|T_full/T_512/T_640={t_full:.1}/{t_512:.1}/{t_640:.1}ms/card|cards={cards} fill_640_ms={fill_640_ms:.0} got={got}/{cards}|settle:{settle}|640warm_vs_cold={t_640_warm:.1}/{t_640_cold:.1} quick={t_quick:.1}|settle_dual={:.0}ms needed={} consumed={} storm={}/{}|grid_card={grid_card:.0} quick_px={quick_target:.0}",
            out_g.0, out_g.1, out_g.2, out_g.3, out_g.4
        );

        // 退出网格（清 view 网格资源），供下一 sf 重新进入。
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_grid_mode(false, cx);
            });
        });
        for _ in 0..10 {
            storm_pump_frame(vcx);
        }
    }
}

/// 批S1 **判别式回归**：阅读模式 Fast 带滚动风暴「never-start」——已滚走页封面不派发/
/// 不被 worker 渲成浪费、停滚即回账。与 [`Self::pdf_scroll_storm_waste`] 探针同驱动
/// （长档 242p image、连续视图、0.5 页/帧 160 帧冷扫 = Fast 带常量速度），但改为**硬断言**
/// 而非纯打印；计时项（settle ≤60ms 等）仍留在探针（防 flaky，K53）。
///
/// 判别（K173/K201，撤掉批S1 必红，禁测「请求数」假绿——②用的是 worker **实际启动**的
/// 封面渲染数 `cover_render_started()`，非 view 派发计数）：
/// ① **结构断言（主判别，撤批S1 必红）**：风暴期任何时刻 `pending_cover` 都不含「距当前
///    可见中心 > [`config::pdf::FAST_COVER_HORIZON_PAGES`]」的页——批S1 的
///    「封面窗 horizon 收窄 + 在途驻留剪枝」把已滚走页封面挡在队外/尽快逐出队列；
///    撤掉任一本就红包（残余在途封面会象基线那样滞后中心 >3 页，见
///    `DIAG_STORM_DISC|horizon_violation`）。纯几何、与 worker 快慢无关，debug/release 都稳；
/// ② **松回归上限（非判别，仅防严重回潮）**：风暴窗口内 started covers ≤ 24——调试构建
///    单 worker ~10× 慢使计数升到 ~15、release ~7-8，跨环境不可用紧界（紧界会 flaky，故
///    不按 brief 建议的 ≤4 硬锁；权威计数/口径看 #[ignore] 探针的
///    `[PASS_FAST_0_5ppf storm] started=` 行）；
/// ③ **回账**：停滚后 ≤150 帧泵内最终可见页封面/瓦片必达（不能因世代放宽把当前可见页也误 drop）。
///
/// ```text
/// cargo test -p pdf fast_storm_never_start_discriminative --release -- --nocapture
/// （前置 VUICK_PDFIUM=<dist\bin\pdf\pdfium-154.0.8035.0.dll>）
/// ```
#[gpui::test]
async fn fast_storm_never_start_discriminative(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    // 等长档加载完成（与探针同网格姿势）。
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    // 打开后清尾停稳（首屏落图、无在途），排除首开阶段噪声。
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }
    let (pages, max_off, view_h) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height);
        (v.dims.len(), (v.total_height - vh).max(0.0), vh)
    });

    // ---- Fast 风暴：每帧 ~0.5 页（Fast 带常量速度、无大跳、无世代步进），冷扫 160 帧 ----
    let page_h_est = if pages > 0 {
        (max_off + view_h) / pages as f32
    } else {
        900.0
    };
    let step_f = 0.5 * page_h_est;
    let started0 = crate::pdf::parser::cover_render_started();
    let mut horizon_violation: Option<(usize, usize, usize)> = None; // (page, center, dist)
    let mut max_pending = 0usize;
    for k in 0..160usize {
        let off = ((k + 1) as f32 * step_f).min(max_off);
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(&mut vcx);
        // ① 结构断言：pending_cover 每页距「当前可见中心」≤ horizon（滚走页封面不进队）。
        let (center, pend) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let center = if vis.is_empty() {
                0
            } else {
                (vis[0] + vis[vis.len() - 1]) / 2
            };
            let pend: Vec<usize> = v.pending_cover.keys().copied().collect();
            (center, pend)
        });
        max_pending = max_pending.max(pend.len());
        for p in pend {
            let d = p.abs_diff(center);
            if d > config::pdf::FAST_COVER_HORIZON_PAGES {
                horizon_violation.get_or_insert((p, center, d));
            }
        }
    }
    assert!(
        horizon_violation.is_none(),
        "风暴期 pending_cover 含超出 horizon 的页（已滚走页封面不应留在队内）: {horizon_violation:?}"
    );
    // ② 松回归上限：worker 实际启动的封面渲染数（工人出队世代 drop 不计）。紧界跨 env 会 flaky
    // （debug ≈15 / release ≈7-8），这里只挡「撤批S1 后回潮」这种数量级回退；权威口径见探针。
    let started = crate::pdf::parser::cover_render_started() - started0;
    assert!(
        started <= 24,
        "风暴窗口 started covers={started}（>24 = 数量级回潮，已滚走页封面被 worker 大面渲染）",
    );
    // ③ 回账：停滚后 ≤150 帧泵内最终可见页封面/瓦片必达（不得因世代放宽误 drop 当前可见页）。
    let mut reached = false;
    let mut final_vis: Vec<usize> = Vec::new();
    for _ in 0..150usize {
        storm_pump_frame(&mut vcx);
        let (ok, vis) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let ok = !vis.is_empty()
                && vis.iter().all(|&p| {
                    v.slots
                        .get(p)
                        .is_some_and(|s| s.cover.is_some() || !s.tiles.is_empty())
                });
            (ok, vis)
        });
        final_vis = vis;
        if ok {
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "停滚 150 帧内最终可见页 {final_vis:?} 仍无封面/瓦片（回账失败）"
    );
    eprintln!(
        "DIAG_STORM_DISC|started={started} max_pending={max_pending} final_vis={final_vis:?}"
    );
}

/// 批S2 **判别式回归**：网格风暴预熟/风暴派发不把 pdfium 时间花在「已滚走旧中心的整带」上，
/// 落底带（停滚最终可见带）及时供给。与 [`Self::pdf_scroll_storm_waste`] 探针同驱动（长档
/// 242p、进入网格、40 帧扫顶→底），但改**硬断言**。判别（K201/K173，撤批S2 修复必红）：
/// ① **风暴窗 never-start 有界**（2026-12-01 规格反转：从「每帧中心变 `grid_step_gen` 世代杀」
///    改为 `grid_storm_window_range` 区间化风暴窗——滚期每帧世代杀把在途全 drop 致 0 落地、
///    是「网格滚动加载空白」根因之一；2026-12-01 评审收紧：**集合级「窗外 0 渲」**——风暴
///    **期间新增**缩略图页 ⊆ 窗 union 区间（防单词计数 bound 被整档扫描大 union 稀释成
///    无判别力；整档扫描 union≈198/242，故计数界只挡「窗口失效/数量级越界」，**红测主力 =
///    ② 回账**——基线下落底带 0/22 整结算窗不可达判红）。
/// ② **回账**：停滚后 ≤[`GRID_SETTLE_FRAMES_BOUND`] 帧泵内最终可见带（落底带）每页「有图」
///    （`grid_thumbs` 含当前桶或低清桥）——窗内照常渲染 + 停滚即停窗（`None` + 一次世代步进）
///    让 idle 升级 → 落底带及时供给（基线 consumed 0/22 整结算窗 6s 不可达）。
/// ③ **结构（保留窗口径）**：风暴期 `pending_grid` 每页 ⊆ `grid_keep_range`（可视带 ±
///    [`GRID_ROW_BUFFER`]+[`GRID_KEEP_ROWS`] 行 = `evict_grid_thumbs` 的实际保留区间）——「派发/
///    驻留窗不越界到已滚走整带」的结构不变量。旧断言锁「距可视中心 ≤4 行」连可视带半宽都
///    容不下（本机视口 ~4.75 行即越界）属既有紧界伪断言，按 evict 结构口径重定位。
#[gpui::test]
async fn grid_storm_prewarm_no_scrolled_away_render(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard = test_util::lock().lock().unwrap();
    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档网格判别式应加载完成");
    // 进入网格 + 首屏清尾（预熟把起滚首带填进 worker 缓存 → 首带卡不重复渲）。
    let (_vw, vh, rows, total_h) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &v.dims,
            GRID_CARD_WIDTH,
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32().max(1.0),
        );
        (
            b.size.width.as_f32(),
            b.size.height.as_f32(),
            l.rows,
            l.total_height,
        )
    });
    enter_grid(&holder, &mut vcx);
    for _ in 0..60 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rows > 12, "长档网格需 ≥13 行，实际 {rows}");
    let max_off = (total_h - vh.max(1.0)).max(0.0);
    let frames = rows.max(12).min(40);

    // 风暴扫顶→底（每帧大步进 → 必入风暴态）。
    let gr0 = crate::pdf::parser::grid_render_started();
    // ①「窗外 0 渲」集合级对拍基准：风暴前已就绪卡（首屏清尾 + 进入网格 idle 铺满）——集合证
    // 断只锁「风暴**期间新增**缩略图页 ⊆ 窗 union」，不把预热既有卡误算成窗外。
    let thumbs0: std::collections::HashSet<usize> = vcx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .grid_thumbs
            .keys()
            .copied()
            .collect()
    });
    // ① 收集风暴窗 union + ③ keep-range 结构检查（同帧、与 view 推送 `grid_storm_window_range`
    // 同一纯函数/同一布局 → 两路同源对拍）。
    let mut win_intervals: Vec<(usize, usize)> = Vec::new();
    let mut keep_violation: Option<(usize, usize, usize)> = None; // (page, k_start, k_end)
    for k in 0..frames {
        let off = max_off * (k + 1) as f32 / frames as f32;
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            });
        });
        storm_pump_frame(&mut vcx);
        // ③ 结构断言：pending_grid 每页 ⊆ `grid_keep_range`（`evict_grid_thumbs` 的实际保留区间
        // = 可视 ± GRID_ROW_BUFFER+GRID_KEEP_ROWS 行）——「派发/驻留窗不越界到已滚走整带」的
        // 结构不变量（替代旧「距中心 ≤4 行」紧界伪断言，见函数文档③）。
        let (pending, keep) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            (
                v.pending_grid.keys().copied().collect::<Vec<_>>(),
                grid_keep_range(&l, off_y, b.size.height.as_f32().max(1.0)),
            )
        });
        if let Some((k_start, k_end)) = keep {
            for p in pending {
                if p < k_start || p > k_end {
                    keep_violation.get_or_insert((p, k_start, k_end));
                }
            }
        }
        // ① 风暴窗 union：与 view 推送同一纯函数（可视带 + 方向 GRID_STORM_AHEAD_ROWS 行）。
        // 方向恒 +1（单调下滚）；`grid_storm_window_range(dir=1)` 就等于 view 每帧中心变时的推送。
        if let Some(win) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            grid_storm_window_range(&l, off_y, b.size.height.as_f32().max(1.0), 1, v.dims.len())
        }) {
            win_intervals.push(win);
        }
    }
    assert!(
        keep_violation.is_none(),
        "风暴期 pending_grid 含保留窗(`grid_keep_range`)外页（派发不应越界到已滚走带）: {keep_violation:?}"
    );
    // ① 风暴窗 union 区间集：合并重叠/相邻区间（窗外 0 渲 + 每页 ≤1 次 → 渲染 ⊆ union）。
    win_intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for w in win_intervals {
        if let Some((_cs, ce)) = merged.last_mut()
            && w.0 <= *ce + 1
        {
            *ce = (*ce).max(w.1);
        } else {
            merged.push(w);
        }
    }
    let union_pages: usize = merged.iter().map(|(a, b)| b - a + 1).sum();
    // ① **集合级「窗外 0 渲」**：风暴**期间新增**进 `grid_thumbs` 的页（storm 开始前无卡、
    // sweep 结束后有卡 = 该页在风暴期内被 worker 渲出上屏）必须 ⊆ 窗 union 区间——窗外
    // never-start 被破坏（worker 渲了滚走的旧带页）即使计数侥幸在界内也会在此集合级红。
    let storm_added_outside: Vec<usize> = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_thumbs
            .keys()
            .copied()
            .filter(|&p| !thumbs0.contains(&p))
            .filter(|&p| !merged.iter().any(|&(a, b)| a <= p && p <= b))
            .collect()
    });
    assert!(
        storm_added_outside.is_empty(),
        "窗外 0 渲：风暴期新增缩略图页含窗 union 外页 {storm_added_outside:?}（worker 渲了已滚走旧带）"
    );
    // ① 计数 sanity bound（**非判别主体**）：`storm_renders` 在风暴结束时刻取样（结算期 FULL/
    // QUICK 升级会把落底带每页再渲一次 = 正常 idle 升级，不属风暴窗账）。整档扫描使窗 union
    // ≈ 全页（198/242），故本 bound 只挡「窗口完全失效/渲染数量级越界」——**红测主力是 ②
    // 回账**（基线 ≈152 不是靠计数界判，而是落底带 0/22 整结算窗不可达判红，见函数文档①）。
    let storm_renders = crate::pdf::parser::grid_render_started() - gr0;
    const STORM_WINDOW_SLACK: u64 = config::pdf::GRID_QUICK_PREFETCH_INFLIGHT as u64; // 每帧预算级余量
    assert!(
        storm_renders as u64 <= union_pages as u64 + STORM_WINDOW_SLACK,
        "风暴窗 never-start：sweep 期渲染 {storm_renders} > 窗 union {union_pages} + slack({STORM_WINDOW_SLACK})（窗外 0 渲 + 每页≤1 被破坏）"
    );

    // ② 回账：停滚后 ≤GRID_SETTLE_FRAMES_BOUND 帧内最终可见带（落底带）每页「有图」。
    const GRID_SETTLE_FRAMES_BOUND: usize = 900;
    let mut settle_frames = 0usize;
    let mut done = false;
    let mut final_band: (usize, usize) = (0, 0);
    for fi in 0..GRID_SETTLE_FRAMES_BOUND {
        storm_pump_frame(&mut vcx);
        settle_frames = fi + 1;
        let (ok, band) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.grid_scroll.offset().y);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32().max(1.0),
            );
            let Some((p0, p1)) = grid_visible_range(&l, off_y, b.size.height.as_f32().max(1.0))
            else {
                return (false, (0, 0));
            };
            let need = p1.saturating_sub(p0) + 1;
            let consumed = (p0..=p1).filter(|p| v.grid_thumbs.contains_key(p)).count();
            (consumed == need, (p0, p1))
        });
        final_band = band;
        if ok {
            done = true;
            break;
        }
    }
    // ② 终局断言：停滚 ≤GRID_SETTLE_FRAMES_BOUND 帧内落底带每页「有图」。
    let (need, consumed) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (final_band.1 - final_band.0 + 1, {
            let (p0, p1) = final_band;
            (p0..=p1).filter(|p| v.grid_thumbs.contains_key(p)).count()
        })
    });
    assert!(
        done && consumed == need,
        "停滚 {GRID_SETTLE_FRAMES_BOUND} 帧内落底带 {final_band:?} 应全有图（consumed {consumed}/{need}，基线 0/22 整结算窗不可达）"
    );
    assert!(
        settle_frames > 0 && settle_frames <= GRID_SETTLE_FRAMES_BOUND,
        "停滚应在 {GRID_SETTLE_FRAMES_BOUND} 帧内结算（实测 {settle_frames}）"
    );
    eprintln!(
        "DIAG_STORM_GRID_DISC|storm_renders={storm_renders} union_pages={union_pages} settle_frames={settle_frames} final_band={final_band:?} consumed={consumed}/{need}"
    );
}

/// 批S1 P1 配套回归：**多页可见 + Fast 带**下 never-start 的 horizon 必须与可见跨页宽耦合
/// （动态 horizon = `[`config::pdf::FAST_COVER_HORIZON_PAGES`].max(可见页数.div_ceil(2) + 1)`，
/// 见 [`PdfViewer::fast_cover_horizon_pages`] 与契约测试 `fast_cover_horizon_contract_*`）。
/// 背景（评审 P1 反例）：连续模式缩放到单屏 ≥8 页可见（900px 视口、页显示高 ≈110px、
/// zoom≈0.12，vis=0..8、center_vis=4 时边缘可见页 8 距 4）时，**固定 3 页** horizon 会把真可见页
/// 排除在派发窗外、且 `pending_cover.retain`/`evict_covers` 摘除其在途封面 → 风暴期边缘可见页
/// 降级为糊占位。
///
/// 判别（撤动态 horizon 回固定 3 必红，两条互补）：
/// ① **impl 内 `debug_assert` 契约门**：`schedule_fast_covers` 算出 `fast_horizon` 后
///    `debug_assert!(horizon ≥ 可见页数/2 + 1)`——本测试强制 Fast 带 + 9 页可见驱动该路径，
///    回退固定 3（horizon=3 < 5）即在 debug 构建断言红（测试即 debug 运行）；release 场景由
///    `fast_cover_horizon_contract_*` 纯函数契约测试兜底；
/// ② 结构断言：风暴期 `pending_cover` 每页距可见中心 ≤ 动态 horizon（prune 半套不越界）。
/// ③ 回账：停滚 ≤150 帧内全部最终可见页封面/瓦片必达（不回退持久糊占位）。
/// 复用探针/判别式同款驱动（长档 242p image、连续 1500×900），zoom 直接收缩至单屏 ≥8 页；
/// 速度态与位移解耦（强制 `scroll_velocity=400` 走 Fast 分支、位移 ~0.02 页/帧）——实测速度
/// EMA 被每帧多次 `ensure_window` 的零位移子调用稀释，物理位移到不了 Fast、而 9 页可见的封面
/// 在真实 Fast 速度下又必然追不上（背压淹没 horizon 差异），故解耦后确定性驱动评审路径。
#[gpui::test]
async fn fast_storm_multi_page_visible_never_start_keeps_all_visible(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库）");
        return;
    }
    let _guard2 = test_util::lock().lock().unwrap();
    let long = test_util::test_pdf_paths()[0]
        .parent()
        .expect("夹具父目录")
        .join("pdf测试长.pdf");
    if !long.exists() {
        eprintln!("SKIP-LONG: missing {}", long.display());
        return;
    }

    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut vcx) = cx.add_window_view(|_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(long.clone(), cx));
        holder.borrow_mut().replace(pdf.clone());
        StormHost { pdf }
    });
    vcx.simulate_resize(gpui::size(px(1500.), px(900.)));
    for _ in 0..3 {
        vcx.run_until_parked();
    }
    let mut loaded = false;
    for _ in 0..800 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ok = vcx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).is_loaded());
        if ok {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "长档加载应在 800 帧内完成");
    for _ in 0..240 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.refresh();
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let s = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.pending_tiles.is_empty(),
                v.pending_cover.is_empty(),
                !v.tile_pump_running,
            )
        });
        if s == (true, true, true) {
            break;
        }
    }

    // 多页可见：直接收缩阅读缩放（绕过 ZOOM_MIN，构造「单屏 ≥8 页可见」的几何，评审 P1
    // 场景）——`page_width = base_w × zoom`，A4 页在 900px 视口下 zoom≈0.05（**fit-width
    // 默认 base_w = 内容宽 1460**；旧 contain 值 0.115 按 base_w=636 校准，页宽放大 2.3× 后
    // 显示高翻倍、单屏只剩 4 页——需按新基线下调）→ 显示高 ≈104px → ~8-9 页可见。
    // ① 设小 zoom；② 按新 `page_width` 重算 layout（`compute_layout`，同
    // `set_zoom` 姿势——`base_w` 与 zoom 正交，后续 `ensure_window` 不覆写）；③ 复核可见页数。
    vcx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _| {
            v.zoom = 0.05;
            let pw = v.page_width();
            let (tops, total) = compute_layout(&v.dims, pw);
            v.page_tops = tops;
            v.total_height = total;
            v.scroll.set_offset(gpui::point(px(0.), px(0.)));
            v.last_scroll_y = 0.0;
        });
    });
    storm_pump_frame(&mut vcx);
    let (pages, total_height, _view_h, vis0) = vcx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
        let off_y = f32::from(-v.scroll.offset().y);
        let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
        (v.dims.len(), v.total_height, vh, vis)
    });
    // 前提：单屏须 ≥8 页可见（否则「边缘可见页距中心 >3」的判别几何不成立）。
    assert!(
        vis0.len() >= 8,
        "前提：单屏应 ≥8 页可见（zoom 收缩后），实况 {} 页（vis0={vis0:?}）",
        vis0.len()
    );
    let page_h_est = (total_height / pages.max(1) as f32).max(1.0);

    // —— Fast 带风暴（评审 P1 场景：≥8 页可见 + Fast 带）。**速度态与位移解耦**：每帧把
    // `scroll_velocity` 强制到 400（[160,480) → Fast 带、非 VeryFast；实测速度 EMA 被每帧多次
    // ensure_window 的零位移子调用稀释，物理位移到不了 Fast），位移仅 2.1px/帧
    // （> STOP_DETECT_PX=2 防停稳直落 Slow、又小到可见页集合几乎不动）。每帧都走
    // `schedule_fast_covers`（评审对象）——其内含批S1 P1 的 `debug_assert` 契约门
    // （horizon ≥ 可见页数/2 + 1），9 页可见下若回退固定 3 即在其红（debug 构建，
    // 正测试运行覆盖该路径）。
    let mut max_pend_over_horizon: Option<(usize, usize, usize)> = None; // (page, center, dist)
    let mut max_vis_unsup = 0usize;
    for k in 0..30usize {
        let off = (k + 1) as f32 * 2.1;
        vcx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                v.scroll.set_offset(gpui::point(px(0.), px(-off)));
                v.scroll_velocity = 400.0; // 强制 Fast 带（EMA 会被零位移子调用稀释）
            });
        });
        storm_pump_frame(&mut vcx);
        let (vis, pend, cover_has, tile_has) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let off_y = f32::from(-v.scroll.offset().y);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let pend: Vec<usize> = v.pending_cover.keys().copied().collect();
            let cover_has: std::collections::HashSet<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.cover.is_some())
                .map(|(i, _)| i)
                .collect();
            let tile_has: std::collections::HashSet<usize> = v
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.tiles.is_empty())
                .map(|(i, _)| i)
                .collect();
            (vis, pend, cover_has, tile_has)
        });
        assert!(!vis.is_empty(), "k={k}：可见页不应为空");
        // ① prune 半套结构：pending_cover 每页距可见中心 ≤ 动态 horizon（滚动已走页封面
        // 不进队/尽快被逐；可见页全部在 horizon 内不受影响）。结构与时序无关。
        let center_vis = (vis[0] + vis[vis.len() - 1]) / 2;
        let dyn_h = PdfViewer::fast_cover_horizon_pages(vis.len());
        for p in &pend {
            let d = p.abs_diff(center_vis);
            if d > dyn_h && max_pend_over_horizon.is_none() {
                max_pend_over_horizon = Some((*p, center_vis, d));
            }
        }
        max_vis_unsup = max_vis_unsup.max(
            vis.iter()
                .filter(|&&p| {
                    !(cover_has.contains(&p) || tile_has.contains(&p) || pend.contains(&p))
                })
                .count(),
        );
    }
    assert!(
        max_pend_over_horizon.is_none(),
        "pending_cover 含超出动态 horizon 的页（滚走页封面不应留队）: {max_pend_over_horizon:?}",
    );
    eprintln!(
        "DIAG_STORM_P1|vis0={} page_h={page_h_est:.0} max_pend_over_horizon={max_pend_over_horizon:?} \
             max_vis_unsup={max_vis_unsup}",
        vis0.len()
    );
    // ③ 回账：停滚 ≤150 帧内全部最终可见页封面/瓦片必达（不回退持久糊占位）。
    let mut reached = false;
    let mut final_vis: Vec<usize> = Vec::new();
    for _ in 0..150usize {
        storm_pump_frame(&mut vcx);
        let (ok, vis) = vcx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let off_y = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height).max(1.0);
            let vis = storm_visible_pages(v, v.page_width(), off_y, vh);
            let ok = !vis.is_empty()
                && vis.iter().all(|&p| {
                    v.slots
                        .get(p)
                        .is_some_and(|s| s.cover.is_some() || !s.tiles.is_empty())
                });
            (ok, vis)
        });
        final_vis = vis;
        if ok {
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "停滚 150 帧内最终可见页 {final_vis:?} 仍无封面/瓦片（多页可见回账失败）"
    );
    eprintln!("DIAG_STORM_P1|reached=true final_vis={final_vis:?}");
}

/// 批S1 P1 纯函数契约测试（无 pdfium、确定性）：
/// [`PdfViewer::fast_cover_horizon_pages`] 对任意可见页数必须同时满足
/// ① 不低于固定基线 `config::pdf::FAST_COVER_HORIZON_PAGES`（保守下限不变）；
/// ② 覆盖「可见跨页宽的一半 + 1」（可见跨页 len，每端分到 (len−1) ≈ ≤(len-1)/2 页，中心页 +1 页
///    余量）——即任意连续全屏跨页宽都完整落在派发窗/剪枝窗内，杜绝评审 P1 的
///    「≥8 页可见时固定 3 页 horizon 把边缘真可见页排除/摘除在途封面」。
/// 判别：撤动态 horizon（恒返固定 3）→ `h(8) >= 4` 断言红；本测试是 release/任何构建共用的
/// 契约门（impl 内 `debug_assert` 只在 debug 触发，两者互补见 `fast_storm_multi_page_visible_*`）。
#[test]
fn fast_cover_horizon_contract_covers_full_visible_span() {
    for len in 1..=24usize {
        let h = PdfViewer::fast_cover_horizon_pages(len);
        assert!(
            h >= config::pdf::FAST_COVER_HORIZON_PAGES,
            "动态 horizon {h} 低于固定基线 {}（可见页数 {len}）",
            config::pdf::FAST_COVER_HORIZON_PAGES
        );
        assert!(
            h >= (len.saturating_sub(1)).div_ceil(2),
            "动态 horizon {h} 未覆盖可见跨页 {len} 的远端边缘：应 ≥ (len-1)/2 = {}",
            (len.saturating_sub(1)).div_ceil(2)
        );
    }
    assert!(
        PdfViewer::fast_cover_horizon_pages(8) >= 4,
        "8 页可见必须 horizon ≥ 4（评审 P1 反例回退固定 3 即红）"
    );
    assert_eq!(PdfViewer::fast_cover_horizon_pages(1), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(2), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(3), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(4), 3);
    assert_eq!(PdfViewer::fast_cover_horizon_pages(5), 4);
}
