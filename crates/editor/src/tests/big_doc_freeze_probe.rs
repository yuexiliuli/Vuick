// ---------------------------------------------------------------------------
// 大文档（`target/大文档测试126MB.rs`，134,781,486 B / 3,292,023 行）「打开即卡死」
// 性能诊断探针（2026-12-04；诊断 agent 只读源码 + `#[ignore]` 探针，禁改生产实现）。
//
// 目标：判定新增块（概览标尺 `overview_markers`/`ruler_markers` + Sticky Scroll
//   `ancestor_chain`/`sticky_chain`/`sticky_px`/`sticky_hl`）在 >200k 行大档上
//   各 O(多少)、跑不跑；并量测既有大档开放路径各阶段成本，作「引入 vs 预存」归因。
//
// 运行（release 语义，性能探针例外）：
//   cargo test -p editor big_doc_freeze_probe:: -- --ignored --nocapture --test-threads=1
// 全部 `#[ignore]`，不入常规套件；`#[gpui::test]` 转发 `#[ignore]`（gpui_macros test.rs:303）。
// ---------------------------------------------------------------------------
use ropey::Rope;

use crate::CodeEditor;

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// N 行括号密集的 `.rs` 风格文档（约 66-70 B/行）：每行含嵌套大括号 → ≤ 阈值的档位
/// 产生大量 `fold_candidates` + `bracket_pairs`（正是 Sticky 块头缓存的两个来源）。
fn bracket_dense_doc(rows: usize) -> String {
    let mut s = String::with_capacity(rows * 72);
    for i in 0..rows {
        s.push_str("fn f");
        s.push_str(&i.to_string());
        s.push_str("() { let x = match n { 1 => { g(2); } _ => { h(3); } }; }\n");
    }
    s
}

/// 3 轮取中位（避免单轮 1 次采样噪声；同二进制、间隔内无 rebuild）。
fn mid3<F: FnMut() -> std::time::Duration>(mut f: F) -> std::time::Duration {
    let mut v = [f(), f(), f()];
    v.sort();
    v[1]
}

// ---------------------------------------------------------------------------
// P1：fold/bracket 扫描的 200k 门是「扫描前短路」还是「扫描后清空」+ 量测斜率
// ---------------------------------------------------------------------------
#[test]
#[ignore]
fn probe_fold_gate_and_scan_slope() {
    let limit = config::limits::FOLD_CANDIDATE_FULL_MAX_LINES;
    eprintln!("[P1] FOLD_CANDIDATE_FULL_MAX_LINES={limit}  126MB 档实测 3,292,023 行");

    // 低于阈值：整篇扫描是真 O(行数)，量测斜率（真实 rope，包含扫描全行）。
    for rows in [50_000usize, 100_000, 200_000] {
        let text = bracket_dense_doc(rows);
        let t = Instant::now();
        let rope = Rope::from_str(&text);
        let dt_rope = t.elapsed();
        let line = |r: usize| crate::buffer::line_shared(&rope, r);
        let t = Instant::now();
        let (folds, pairs, chars, fb, pb, fsn, bsn) = crate::fold::full_fold_brackets(line, rows);
        let dt_scan = t.elapsed();
        eprintln!(
            "[P1] below-gate rows={rows} rope_ms={:.1} full_scan_ms={:.1} \
             folds={} pairs={} chars={} fb={} pb={} fsnap={} bsnap={}",
            ms(dt_rope),
            ms(dt_scan),
            folds.len(),
            pairs.len(),
            chars.len(),
            fb.len(),
            pb.len(),
            fsn.len(),
            bsn.len(),
        );
        drop(text);
        drop(rope);
    }

    // 高于阈值：background 路径 `compute_fold_brackets(..., SCAN_LIMIT, ...)`（editing.rs:391
    // → fold.rs:886 短路）。line 闭包统计被读次数：短路 → 0 次读，证明「扫描前短路」、
    // 非「扫描后清空」。
    let reads = std::cell::Cell::new(0usize);
    for rows in [250_000usize, 500_000, 3_292_023] {
        let t = Instant::now();
        let (folds, pairs, chars, fb, pb, _, _, was_inc) = crate::fold::compute_fold_brackets(
            |_: usize| {
                reads.set(reads.get() + 1);
                "{}".into()
            },
            rows,
            limit,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            None,
            false,
        );
        let dt = t.elapsed();
        eprintln!(
            "[P1] gate rows={rows} ms={:.3} line_reads={} folds={} pairs={} chars={} \
             fb={} pb={} was_inc={}",
            ms(dt),
            reads.get(),
            folds.len(),
            pairs.len(),
            chars.len(),
            fb.len(),
            pb.len(),
            was_inc,
        );
        reads.set(0);
    }
}

// ---------------------------------------------------------------------------
// P2：`ancestor_chain` 成本——空（大档实况）vs 非空巨大（若门失效/中小档）逐帧 O
// ---------------------------------------------------------------------------
#[test]
#[ignore]
fn probe_ancestor_chain_cost() {
    // 空链（126MB 档实况：fold/bracket 短路 → sticky_headers=[]）——每帧全部费用。
    let t = mid3(|| {
        let s = Instant::now();
        let r = CodeEditor::ancestor_chain(&[], &[], 0, 1_000_000, 5);
        assert!(r.is_empty());
        s.elapsed()
    });
    eprintln!(
        "[P2] ancestor_chain(empty) per-call ms={:.4}  ← 126MB 档每帧 Sticky 总开销",
        ms(t)
    );

    // 嵌套 100k 块头（≤ 200k 档的典型规模），top 在中部/尾部。
    let mut nested: Vec<(usize, usize)> = Vec::with_capacity(100_000);
    for i in 0..100_000 {
        nested.push((i, 100_000));
    }
    let (nested_tree, nested_size) = CodeEditor::build_ancestor_index(&nested);
    for top in [50_000usize, 99_999] {
        let t = mid3(|| {
            let s = Instant::now();
            let r = CodeEditor::ancestor_chain(&nested, &nested_tree, nested_size, top, 5);
            assert_eq!(r.len(), 5);
            s.elapsed()
        });
        eprintln!(
            "[P2] ancestor_chain(nested=100k, top={top}) per-call ms={:.4}",
            ms(t)
        );
    }

    // 退化最坏情况：2M 个「闭合小块」(i, i+2)，top 中部 → end>top 近乎全不成立，
    // 旧算法整段 rev 扫 `headers[..p]`（p ≈ top）→ O(start<top)；新算法走 end 段树
    // O(log)——本探针实测「每帧不再 O(N)」。
    let mut flat: Vec<(usize, usize)> = Vec::with_capacity(2_000_000);
    for i in 0..2_000_000 {
        flat.push((i, i + 2));
    }
    let (flat_tree, flat_size) = CodeEditor::build_ancestor_index(&flat);
    for top in [1_000_000usize, 1_999_999] {
        let t = mid3(|| {
            let s = Instant::now();
            let _r = CodeEditor::ancestor_chain(&flat, &flat_tree, flat_size, top, 5);
            s.elapsed()
        });
        eprintln!(
            "[P2] ancestor_chain(flat=2M, top={top}) per-call ms={:.4}   ← 修复后 O(log)≈0",
            ms(t)
        );
    }
}

// ---------------------------------------------------------------------------
// P3（GUI）：档位梯度 全开 集成：开放（set_text+首帧）+ 滚动 20 帧 + Sticky 状态
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_open_gradient(cx: &mut TestAppContext) {
    eprintln!("[P3] gradient open 全开（STICKY_SCROLL/OVERVIEW_RULER=const true）");
    for rows in [40_000usize, 150_000, 210_000, 400_000] {
        let text = bracket_dense_doc(rows);
        cx.update(crate::test_support::bind_local_keymaps);
        let t_win = Instant::now();
        let (host, cx) = cx.add_window_view(|_, cx| {
            let ed = cx.new(|cx| CodeEditor::new(cx));
            Host { ed }
        });
        let dt_win = t_win.elapsed();

        let t = Instant::now();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.set_text(&text));
        });
        let dt_set = t.elapsed();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.set_language(Some("rust")));
        });

        let t = Instant::now();
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
        let dt_first = t.elapsed();

        let (sticky, folds_n, pairs_n, rows_n, chain_len) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            (
                ed.test_sticky_headers().len(),
                ed.test_fold_candidates().len(),
                ed.test_bracket_pairs().len(),
                ed.buffer_text().len_lines(ropey::LineType::LF),
                ed.test_sticky_chain().len(),
            )
        });

        // 稳态帧（不滚动）：20 帧中位单帧
        let t = mid3(|| {
            let s = Instant::now();
            for _ in 0..20 {
                let _ = cx.refresh();
                cx.run_until_parked();
            }
            s.elapsed() / 20
        });
        // 滚动帧：scroll_to_line(中部) → 刷新 20 帧
        let t_scroll = mid3(|| {
            let s = Instant::now();
            for _ in 0..20 {
                cx.update(|_, cx| {
                    let ed = host.read(cx).ed.clone();
                    ed.update(cx, |ed, _| ed.scroll_to_line(rows / 2));
                });
                let _ = cx.refresh();
                cx.run_until_parked();
            }
            s.elapsed() / 20
        });

        // 直接量测新块单帧时间
        let t_chain = mid3(|| {
            let s = Instant::now();
            for _ in 0..1000 {
                cx.update(|_, cx| {
                    let ed = host.read(cx).ed.clone();
                    let _ = ed.read(cx).test_sticky_chain();
                });
            }
            s.elapsed() / 1000
        });

        eprintln!(
            "[P3] rows={rows} rows_n={rows_n} win_ms={:.1} set_text_ms={:.1} \
             first_frame_ms={:.1} steady_frame_ms={:.2} scroll_frame_ms={:.2} \
             sticky_chain_call_ms={:.4} sticky_headers={sticky} folds={folds_n} pairs={pairs_n} \
             chain_len={chain_len}",
            ms(dt_win),
            ms(dt_set),
            ms(dt_first),
            ms(t),
            ms(t_scroll),
            ms(t_chain),
        );
        drop(text);
    }
}

// ---------------------------------------------------------------------------
// P4（GUI）：真机反映 126MB .rs —— 各阶段墙钟 + 新块状态断言
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_open_real_126mb(cx: &mut TestAppContext) {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    eprintln!("[P4] path={}", path.display());

    let t = Instant::now();
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[P4] SKIP: 读 {path:?} 失败：{e}");
            return;
        }
    };
    let dt_read = t.elapsed();
    eprintln!(
        "[P4] read_to_string ms={:.1} bytes={}",
        ms(dt_read),
        text.len()
    );

    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });

    let t = Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_text(&text));
    });
    let dt_set = t.elapsed();
    eprintln!("[P4] set_text(Buffer::new+Rope+reset) ms={:.1}", ms(dt_set));

    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });

    let t = Instant::now();
    cx.run_until_parked();
    let _ = cx.refresh();
    cx.run_until_parked();
    let dt_first = t.elapsed();
    eprintln!("[P4] first_frame ms={:.1}", ms(dt_first));

    let (sticky, folds_n, pairs_n, rows_n, scroll_total, chain_len, sticky_px) =
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            (
                ed.test_sticky_headers().len(),
                ed.test_fold_candidates().len(),
                ed.test_bracket_pairs().len(),
                ed.buffer_text().len_lines(ropey::LineType::LF),
                ed.test_scroll_item_count(),
                ed.test_sticky_chain().len(),
                ed.test_sticky_px(),
            )
        });
    eprintln!(
        "[P4] rows_n={rows_n} scroll_items={scroll_total} sticky_headers={sticky} \
         folds={folds_n} pairs={pairs_n} chain_len={chain_len} sticky_px={sticky_px:.1}\n\
         [P4] → 新块在 126MB 上 = headers 空 + 链空 + px=0（若成立则每帧新块 O(1)）"
    );

    let t_chain = mid3(|| {
        let s = Instant::now();
        for _ in 0..2000 {
            let _ = CodeEditor::ancestor_chain(
                &[],
                &[],
                0,
                cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line()),
                5,
            );
        }
        s.elapsed() / 2000
    });
    eprintln!("[P4] ancestor_chain(empty) per-call ms={:.4}", ms(t_chain));

    // 稳态帧 + 滚动帧（若真 O(N²) 会在此挂起；bash 调用方已设 `timeout` 上界）。
    let t_steady = mid3(|| {
        let s = Instant::now();
        for _ in 0..20 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        s.elapsed() / 20
    });
    eprintln!("[P4] steady_frame_ms={:.2}", ms(t_steady));

    let mid = rows_n / 2;
    for (name, target) in [("half", mid), ("80pct", (rows_n as f32 * 0.8) as usize)] {
        let t = mid3(|| {
            let s = Instant::now();
            for _ in 0..20 {
                cx.update(|_, cx| {
                    let ed = host.read(cx).ed.clone();
                    ed.update(cx, |ed, _| ed.scroll_to_line(target));
                });
                let _ = cx.refresh();
                cx.run_until_parked();
            }
            s.elapsed() / 20
        });
        eprintln!("[P4] scroll_frame({name}, target={target}) ms={:.2}", ms(t));
    }
    eprintln!("[P4] done");
}

// ---------------------------------------------------------------------------
// P5（GUI）：126MB 档 Ctrl+F "test" 概览标尺全链路计数 + t 聚集分析
//   （同一批 helpers `open_find`/`type_query`/`ed_of` 复用 tests/find.rs）
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_ruler_markers_on_huge_doc(cx: &mut TestAppContext) {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[P5] SKIP: 读 {path:?} 失败：{e}");
            return;
        }
    };
    eprintln!(
        "[P5] 文件 {} B / {} 行（外部扫描：含 'test' 行 ≈189,504 条，首条在第 4 行）",
        text.len(),
        text.lines().count()
    );

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    let t0 = std::time::Instant::now();
    type_query(&host, cx, "test", &input);
    eprintln!("[P5] find 同步扫描+落地 ms={:.1}", ms(t0.elapsed()));

    let ed = ed_of(&host, cx);
    let (open, visible, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    let status = cx.update(|_, cx| ed.read(cx).test_find_status());
    let is_active = visible && n > 0;
    let hit_lines: Vec<usize> = cx.update(|_, cx| ed.read(cx).test_find_hit_lines());
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    let total = cx.update(|_, cx| ed.read(cx).test_scroll_item_count());

    eprintln!(
        "[P5] find state: open={open} visible={visible} matches={n} status={status} is_active={is_active} cur={cur:?} q={q:?}"
    );
    eprintln!("[P5] scroll_item_count={total}");
    eprintln!(
        "[P5] find_hit_lines len={} first={} last={}",
        hit_lines.len(),
        hit_lines.first().copied().unwrap_or(usize::MAX),
        hit_lines.last().copied().unwrap_or(0),
    );

    let ts: Vec<f32> = markers.iter().map(|m| m.t).collect();
    if ts.is_empty() {
        eprintln!("[P5] overview_markers len=0（无标记）");
        return;
    }
    let mn = ts.iter().cloned().fold(f32::INFINITY, f32::min);
    let mx = ts.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    eprintln!(
        "[P5] overview_markers len={} t_min={:.9} t_max={:.9} first5={:?} last5={:?}",
        markers.len(),
        mn,
        mx,
        &ts[..ts.len().min(5)],
        &ts[ts.len().saturating_sub(5)..],
    );

    let track_h = cx
        .debug_bounds("ce-vscrollbar-overlay")
        .map(|b| b.size.height.as_f32())
        .unwrap_or(0.0);
    eprintln!("[P5] track(ce-vscrollbar-overlay) height px={track_h}");
    if track_h > 0. {
        let top_first = mn * track_h;
        let top_last = mx * track_h;
        eprintln!(
            "[P5] 全部 200 标记中心距轨道顶：最小 {:.3}px，最大 {:.3}px（MIN_THUMB_SIZE=48，thumb 常态覆盖顶部 ~52px）",
            top_first, top_last
        );
        eprintln!(
            "[P5] 判定：{}",
            if top_last <= 2.0 {
                "全部标记折叠成轨道顶部 2px 单点簇，被拇指盖住 → 真机不可见"
            } else {
                "标记在拇指下方仍有散布（非纯聚集）"
            }
        );
    }
    let _ = input;
}

// ---------------------------------------------------------------------------
// P6（GUI）：50 万行 + 稀疏 4 处 "test" 中档对照——t 分散时标尺可见性
//   判据：同一条 pipeline（open_find+type_query+test_overview_markers）上，
//   t 分散 → 标记分布于轨道全高；证明「126MB 无标记」= t 聚集（cap 前 200），非绘制 bug。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_ruler_markers_mid_sparse(cx: &mut TestAppContext) {
    let rows = 500_000usize;
    let mut lines = Vec::with_capacity(rows);
    for _ in 0..rows {
        lines.push("xxxx".to_string());
    }
    for ln in [0usize, 125_000, 375_000, 499_000] {
        lines[ln].push_str(" test");
    }
    let text = lines.join("\n");

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);

    let ed = ed_of(&host, cx);
    let (_, visible, n, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    let total = cx.update(|_, cx| ed.read(cx).test_scroll_item_count());
    let ts: Vec<f32> = markers.iter().map(|m| m.t).collect();
    eprintln!(
        "[P6] rows={rows} visible={visible} matches={n} scroll_item_count={total} markers={} ts={:?}",
        markers.len(),
        ts
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// find「真机搜什么都无匹配」回归诊断探针（2026-12-05）
// ---------------------------------------------------------------------------
// 目标：对照「headless F1-F4 全绿 vs 真机任何词都 '无匹配'」的真实差异面——
//     ① 真机打字走 `schedule_find_debounce` 200ms 防抖 → `find_scan_land`（大档 →
//        `start_find_background`）；headless F1-F4 全用 `type_query` 的
//        `test_find_scan_now` **绕过防抖**直接同步扫（差异 #1）。
//     ② 真机打进的是真实 126MB/3.29M 行的 rope，后台 `scan_matches_full` 全档扫
//        需要真实墙钟秒级~分钟级（差异 #2）——期间 matches 恒空 → status「无匹配」。
// 运行：cargo test -p editor no_match_ -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------
// （`Duration` 同模块 goto.rs 已导入，勿重复 use）

/// 模拟真机打字：逐字符 `set_value`（每个中间前缀都经输入订阅 → `find_query_changed`
/// → `invalidate`(epoch++) + `schedule_find_debounce`），最后推进 250ms 触发**真实**
/// 防抖回调 → `find_scan_land`（与 F1-F4 的 `test_find_scan_now` 同步直扫不同），
/// 再泵后台扫描到完成。全程不调用任何 test_ 探针对扫入口。
fn type_via_real_debounce(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    q: &str,
    input: &Entity<ui::input::InputState>,
) {
    let mut cur = String::new();
    for ch in q.chars() {
        cur.push(ch);
        cx.update(|window, cx| {
            input.update(cx, |s, scx| s.set_value(cur.as_str(), window, scx));
        });
        cx.run_until_parked(); // 投递 Change → find_query_changed（快速打字不推时钟）
    }
    // 最后一键后停顿 250ms（>200ms 防抖）→ 真实防抖回调 → find_scan_land。
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    let _ = cx.refresh();
    cx.run_until_parked();
    // 泵后台全档扫描到完成（background_executor 真线程 CPU）。
    for _ in 0..400 {
        cx.run_until_parked();
    }
    let _ = cx.refresh();
    cx.run_until_parked();
    let _ = host;
    let _ = cx;
}

/// N1：合成 40 万行大档（> FIND_ASYNC_MAX_LINES），真实防抖路径 → 后台扫描应落地
/// （matches>0 / status≠无匹配），且落定后追加多帧 notify 不清空。
#[gpui::test]
#[ignore]
fn no_match_big_doc_real_debounce_lands(cx: &mut TestAppContext) {
    let rows = 400_000usize;
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % 4 == 0 {
            lines.push("xxxx test needle".to_string());
        } else {
            lines.push("xxxx".to_string());
        }
    }
    lines[rows / 2].push_str(" needle");
    lines[rows - 1].push_str(" needle");
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    type_via_real_debounce(&host, cx, "needle", &input);

    let (open, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    let status = cx.update(|_, cx| ed.read(cx).test_find_status());
    let total = cx.update(|_, cx| ed.read(cx).test_find_total());
    eprintln!(
        "[N1] big open={open} visible={vis} matches={n} cur={cur:?} q={q:?} status={status} total={total:?}"
    );
    assert!(vis, "大档真实防抖后应 visible");
    assert!(n >= 1, "大档真实防抖后应有命中（n={n}）");
    assert_ne!(status, "无匹配", "status 不应为 '无匹配'");

    // 落定后追加多帧 notify（模拟真实渲染循环无输入滚动/焦点闪烁）→ matches 不清空。
    let before = n;
    for _ in 0..6 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let after = cx.update(|_, cx| ed.read(cx).test_find_matches().len());
    eprintln!("[N1] after 6 notify frames: matches {before} -> {after}");
    assert_eq!(after, before, "落定后多帧 notify 不得清空 matches");
    let _ = input;
    drop(text);
}

/// N2：小档对照组（同步路径），同一真实防抖驱动 → 应立即命中（全局回归排除）。
#[gpui::test]
#[ignore]
fn no_match_small_doc_real_debounce_lands(cx: &mut TestAppContext) {
    let text = "needle\nfoo bar\nbaz needle end\nplain\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    type_via_real_debounce(&host, cx, "needle", &input);

    let (open, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    let status = cx.update(|_, cx| ed.read(cx).test_find_status());
    eprintln!("[N2] small open={open} visible={vis} matches={n} q={q:?} status={status}");
    assert_eq!(n, 2, "小档同步路径应命中 2 处");
    assert_ne!(status, "无匹配");
    let _ = input;
}

/// N3（纯函数，无 UI）：真实 126MB 档全档扫描墙钟——后台路径同一个函数 + 同一行
/// 访问器（`line_start_offset`+`line_shared`）。直接量化「任意词显示无匹配」是：
/// 「扫描慢（用户等不起）」还是「逻辑不落地（永不回）」。
#[test]
#[ignore]
fn no_match_real_126mb_scan_wallclock() {
    use crate::editor::rope_ext::RopeExt;
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[N3] SKIP 读 {path:?} 失败：{e}");
            return;
        }
    };
    let line_count_ext = text.lines().count();
    eprintln!("[N3] bytes={} ulines={}", text.len(), line_count_ext);
    let rope = Rope::from_str(&text);
    drop(text);
    let line_count = rope.lines_len().max(1);
    eprintln!("[N3] rope lines_len={line_count}");
    let opts = crate::editor::find::FindOptions {
        regex: false,
        case_sensitive: false,
        cap: Some(crate::editor::find::FIND_MATCH_CAP),
        whole_word: false,
    };
    for q in ["test", "test1"] {
        let t0 = std::time::Instant::now();
        let mut walker = crate::editor::find::RopeLineWalker::new(&rope);
        let r = crate::editor::find::scan_matches_full(
            line_count,
            &mut walker,
            q,
            opts,
            crate::editor::find::FIND_BUCKETS,
        );
        let dt = t0.elapsed();
        eprintln!(
            "[N3] q={q:?} wall={:.1}ms matches={} total={} capped={}",
            dt.as_secs_f64() * 1000.0,
            r.matches.len(),
            r.total,
            r.capped
        );
    }
}

// ---------------------------------------------------------------------------
// P8：find 核心算法优化（2026-12-05）——126MB 全档**字面量**扫描墙钟
//   （L1 字面量字节快路径 + L2 零拷贝行视图；L3 whole_word 默认关无行为影响）
//
// 基线（改动前，debug）：「test」后台全档扫 ≈65s（redirect 逐行 to_string）。
// 归因口径（同窗分账）：
//   - q="needle"（无 {k,K,s,S} 特殊折叠字母）→ L1 memchr2 快路径 + L2 零拷贝 = 全加速；
//   - q="test"（含 's'，Unicode 简单折叠有非 ASCII 伙伴 'ſ'）→ 走 regex 兜底 +
//     L2 零拷贝 = 只吃到 L2 收益（保字节恒等）。
// 运行：cargo test -p editor p8_ -- --ignored --nocapture --test-threads=1
//   （release 语义探针例外：cargo test --release -p editor p8_ -- ...）
// ---------------------------------------------------------------------------
#[test]
#[ignore = "126MB 真文件墙钟探针（release 运行）"]
fn probe_p8_literal_126mb_wallclock() {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[P8] SKIP 读 {path:?} 失败：{e}");
            return;
        }
    };
    let rope = Rope::from_str(&text);
    drop(text);
    let line_count = rope.lines_len().max(1);
    eprintln!("[P8] bytes={} rope_lines={}", rope.len(), line_count);

    // —— 旧路径同窗基线（改造前 scan_span 的真实内核的 0 命中代理）——
    // 逐行 `line_shared`（每行 to_string 堆分配+拷贝）+ 子串扫描（0 命中行上
    // `find_iter` 的成本量级 ≈ `str::contains`；主成本 = 分配+读，研究已铁证）。
    // 与新建扫描同二进制、同进程、同语料交错 → 「before vs after」归因最干净。
    {
        let mut walls = [0f64; 3];
        let mut legs_total = 0usize;
        for slot in walls.iter_mut() {
            let t0 = std::time::Instant::now();
            let mut cnt = 0usize;
            for row in 0..line_count {
                let t = crate::editor::buffer::line_shared(&rope, row);
                if t.contains("needle") {
                    cnt += 1;
                }
            }
            *slot = t0.elapsed().as_secs_f64() * 1000.0;
            legs_total = cnt;
        }
        walls.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[P8] LEGACY 旧路径(逐行 alloc+扫描) q=\"needle\" 3轮中位={:.1}ms \
             全量={:.1}/{:.1}/{:.1} hit_lines={}",
            walls[1], walls[0], walls[1], walls[2], legs_total
        );
    }

    // 归因分账：同窗交错，4 个 arm 各一次全档扫（同二进制、同进程、3 轮中位）。
    //   q="needle" literal → L1 ByteFold 快路径 + L2 零拷贝（全加速）
    //   q="needle" regex → 旧逐行 regex 路径 + L2 零拷贝（**L1 对照**：同一 needle 只差
    //     匹配内核，差值 ≈ L1 memchr2 贡献）
    //   q="test" literal → 含 's' → regex 兜底 + L2（真实 s 词只吃 L2）
    //   q="test" whole_word → 同词整词后滤（默认关行为对照，应在噪声带内）
    for (q, whole_word, force_regex) in [
        ("needle", false, false),
        ("needle", false, true),
        ("test", false, false),
        ("test", true, false),
    ] {
        let opts = crate::editor::find::FindOptions {
            regex: force_regex,
            case_sensitive: false,
            whole_word,
            cap: Some(crate::editor::find::FIND_MATCH_CAP),
        };
        let mut walls = [0f64; 3];
        for (i, slot) in walls.iter_mut().enumerate() {
            let t0 = std::time::Instant::now();
            let mut walker = crate::editor::find::RopeLineWalker::new(&rope);
            let r = crate::editor::find::scan_matches_full(
                line_count,
                &mut walker,
                q,
                opts,
                crate::editor::find::FIND_BUCKETS,
            );
            *slot = t0.elapsed().as_secs_f64() * 1000.0;
            if i == 0 {
                eprintln!(
                    "[P8] q={q:?} whole_word={whole_word} force_regex={force_regex} \
                     matches={} total={} capped={}",
                    r.matches.len(),
                    r.total,
                    r.capped
                );
            }
        }
        walls.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[P8] q={q:?} ww={whole_word} re={force_regex} 3轮中位={:.1}ms 全量={:.1}/{:.1}/{:.1}",
            walls[1], walls[0], walls[1], walls[2]
        );
    }
}

// ---------------------------------------------------------------------------
// P8c：debug 内层扫描核心微基准（2026-12-05）——决定「debug 手写核」形态。
//   126MB 档 0 命中 memchr::memchr2 ≈ 1.98s（= ~65MB/s，debug 未经优化的全栈调用链）。
//   目标：测量 word-at-a-time（u64 SWAR）在 debug 下的吞吐，与 memchr2/朴素逐字节对照；
//   亦测 `\n` 计数（兜底换行簿记）。据此定 `#[inline(always)]` 手写核是否值得、能到多少。
// 运行：cargo test -p editor p8c_ -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------
#[test]
#[ignore = "128MB 合成缓冲墙钟探针"]
fn probe_p8c_debug_scan_kernel() {
    /// u64 SWAR 判零（处理 8 字节块是否含目标字节）。
    #[inline(always)]
    fn wa_zero(w: u64) -> bool {
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        (w.wrapping_sub(LO) & !w & HI) != 0
    }
    /// word-at-a-time 双字节查找：0 命中时一路扫到底。
    #[inline(always)]
    fn wa_find2(hay: &[u8], a: u8, b: u8) -> Option<usize> {
        let splat_a = (a as u64).wrapping_mul(0x0101_0101_0101_0101);
        let splat_b = (b as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if wa_zero(w ^ splat_a) || wa_zero(w ^ splat_b) {
                if (0..8).any(|j| hay[i + j] == a || hay[i + j] == b) {
                    let base = i;
                    let mut j = 0;
                    while j < 8 {
                        if hay[base + j] == a || hay[base + j] == b {
                            return Some(base + j);
                        }
                        j += 1;
                    }
                }
            }
            i += 8;
        }
        while i < len {
            if hay[i] == a || hay[i] == b {
                return Some(i);
            }
            i += 1;
        }
        None
    }
    /// word-at-a-time 单字节查找。
    #[inline(always)]
    fn wa_find1(hay: &[u8], b: u8) -> Option<usize> {
        let splat = (b as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if wa_zero(w ^ splat) {
                let base = i;
                let mut j = 0;
                while j < 8 {
                    if hay[base + j] == b {
                        return Some(base + j);
                    }
                    j += 1;
                }
            }
            i += 8;
        }
        while i < len {
            if hay[i] == b {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    const MB: usize = 1024 * 1024;
    let n: usize = 128 * MB;
    let time3 = |f: &mut dyn FnMut()| -> f64 {
        let mut v = [0f64; 3];
        for s in v.iter_mut() {
            let t = std::time::Instant::now();
            f();
            *s = t.elapsed().as_secs_f64() * 1000.0;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[1]
    };

    // 纯扫描（0 命中）：全 'a' 找 'x'/'X' / 'x'。
    let buf_a = vec![b'a'; n];
    let buf_a_mask = &buf_a[..];
    {
        let m_mem = time3(&mut || {
            assert!(memchr::memchr2(b'x', b'X', buf_a_mask).is_none());
        });
        let m_naive = time3(&mut || {
            let mut r = None;
            let mut i = 0;
            while i < buf_a_mask.len() {
                if buf_a_mask[i] == b'x' || buf_a_mask[i] == b'X' {
                    r = Some(i);
                    break;
                }
                i += 1;
            }
            assert!(r.is_none());
        });
        let m_iter = time3(&mut || {
            assert!(buf_a_mask
                .iter()
                .position(|&c| c == b'x' || c == b'X')
                .is_none());
        });
        let m_wa2 = time3(&mut || {
            assert!(wa_find2(buf_a_mask, b'x', b'X').is_none());
        });
        let m_wa1 = time3(&mut || {
            assert!(wa_find1(buf_a_mask, b'x').is_none());
        });
        eprintln!(
            "[P8c] 128MB 0命中 双字节扫: memchr2={m_mem:.1}ms 朴素逐字节={m_naive:.1}ms \
             iter.position={m_iter:.1}ms wa_find2={m_wa2:.1}ms 单字节 wa_find1={m_wa1:.1}ms"
        );
    }
    // `\n` 换行计数（约 3.2M 个 \n，每 40B 一个）：memchr 循环 vs wa 逐个找并用.
    {
        let mut buf_nl = vec![b'a'; n];
        let mut k = 0usize;
        while k < buf_nl.len() {
            buf_nl[k] = b'\n';
            k += 40;
        }
        let buf_nl = &buf_nl[..];
        // 每 40B 一个 \n：总数 = floor((len-1)/40)+1（k=0,40,… < len）。
        let nl_total = (buf_nl.len() - 1) / 40 + 1;
        let m_mem = time3(&mut || {
            let mut cnt = 0usize;
            let mut p = 0usize;
            while let Some(r) = memchr::memchr(b'\n', &buf_nl[p..]) {
                cnt += 1;
                p += r + 1;
            }
            assert_eq!(cnt, nl_total);
        });
        let m_wa = time3(&mut || {
            let mut cnt = 0usize;
            let mut p = 0usize;
            while let Some(r) = wa_find1(&buf_nl[p..], b'\n') {
                cnt += 1;
                p += r + 1;
            }
            assert_eq!(cnt, nl_total);
        });
        eprintln!(
            "[P8c] 128MB 换行计数(每40B一个\\n,共{nl_total}个): memchr循环={m_mem:.1}ms wa_find1循环={m_wa:.1}ms"
        );
    }
}

// ---------------------------------------------------------------------------
// P8b：find 整档**连续扫**（2026-12-05 新路径）——物化整档 String + 单遍扫墙钟。
//   对照 [P8]（旧逐行 `scan_matches_full`+`RopeLineWalker` B-tree 税）取 after 数字。
//   - 阶段 1（`scan_contiguous` collect+stop_at_cap=true）：常见词「i/200+」首屏延迟；
//   - 全程（collect=true, stop_at_cap=false）：扫到 EOF 收集+计数 = 阶段 1+2 合计；
//   - 物化（`rope.to_string()`）：缓存一次成本（编辑变版本才重付）。
// 运行：cargo test -p editor p8b_ -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------
#[test]
#[ignore = "126MB 真文件墙钟探针（release 运行）"]
fn probe_p8b_contiguous_126mb_wallclock() {
    use crate::editor::find::{
        rope_no_special_fold, scan_contiguous_rope, FindOptions, FIND_BUCKETS, FIND_MATCH_CAP,
    };
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[P8b] SKIP 读 {path:?} 失败：{e}");
            return;
        }
    };
    let rope = Rope::from_str(&text);
    drop(text);
    let rope_len = rope.len();
    let doc_lines = rope.len_lines(ropey::LineType::LF);
    let bytes_mib = rope_len as f64 / (1024.0 * 1024.0);

    // 「无 ſ/K」探针（仅 ByteFold 候选需要；零拷贝、发现即早停）——物化期判定的替代。
    let mut probe = [0f64; 3];
    let mut nsf = true;
    for slot in probe.iter_mut() {
        let t0 = std::time::Instant::now();
        nsf = rope_no_special_fold(&rope);
        *slot = t0.elapsed().as_secs_f64() * 1000.0;
    }
    probe.sort_by(|a, b| a.partial_cmp(b).unwrap());
    eprintln!(
        "[P8b] rope bytes={} MiB={:.1} lines={doc_lines} no_special_fold={nsf} \
         探针 rope_no_special_fold 3轮中位={:.1}ms 全量={:.1}/{:.1}/{:.1} \
         （终态：零拷贝 chunk 直扫、物化已退役，无全档 Arc<String> 副本/缓存）",
        rope_len,
        bytes_mib,
        probe[1],
        probe[0],
        probe[1],
        probe[2]
    );

    for (q, ww, re) in [
        ("needle", false, false), // literal ByteFold 快路径（0 命中，纯扫描成本）
        ("test", false, false),   // 含 's' 但档无 ſ/K → 解禁 ByteFold 快路径（195k 命中）
        ("test", false, true),    // 显式正则（逐 `\n` 段；对照旧 6.3s 残差）
        ("test1", false, false),  // 稀有词（命中 2 → 全程一阶段）
    ] {
        let opts = FindOptions {
            regex: re,
            case_sensitive: false,
            whole_word: ww,
            cap: Some(FIND_MATCH_CAP),
        };
        // 阶段 1（常见词首屏：collect+stop_at_cap）。
        let mut st1 = [0f64; 3];
        for (i, slot) in st1.iter_mut().enumerate() {
            let t0 = std::time::Instant::now();
            let r = scan_contiguous_rope(
                &rope,
                q,
                opts,
                FIND_MATCH_CAP,
                0,
                0,
                rope_len,
                doc_lines,
                FIND_BUCKETS,
                nsf,
                true,
                true,
            );
            if i == 0 {
                eprintln!(
                    "[P8b] q={q:?} ww={ww} re={re} 阶段1 at_cap={} matches={} total_pre={}",
                    r.at_cap,
                    r.matches.len(),
                    r.total
                );
            }
            *slot = t0.elapsed().as_secs_f64() * 1000.0;
        }
        st1.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[P8b] q={q:?} ww={ww} re={re} 阶段1(首屏) 3轮中位={:.1}ms",
            st1[1]
        );

        // 全程（阶段 1+2 合计：collect 到 cap 后继续数到 EOF）。
        let mut all = [0f64; 3];
        let mut all_total = 0usize;
        for (i, slot) in all.iter_mut().enumerate() {
            let t0 = std::time::Instant::now();
            let r = scan_contiguous_rope(
                &rope,
                q,
                opts,
                FIND_MATCH_CAP,
                0,
                0,
                rope_len,
                doc_lines,
                FIND_BUCKETS,
                nsf,
                true,
                false,
            );
            *slot = t0.elapsed().as_secs_f64() * 1000.0;
            if i == 0 {
                all_total = r.total;
                eprintln!(
                    "[P8b] q={q:?} 全程 matches={} total={}",
                    r.matches.len(),
                    r.total
                );
            }
        }
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[P8b] q={q:?} ww={ww} re={re} 全程(1+2) 3轮中位={:.1}ms total={all_total}",
            all[1]
        );
    }
}

// ---------------------------------------------------------------------------
// A7a：全部替换大档后台化（2026-12-05）——126MB「全部替换」同步扫描墙钟归因分账
//   （① 匹配扫描 = 重 → 移后台；② 单笔 Atomic 编辑 = 轻 → 主线程。K219 红线 =
//   用户动作同步路径不得大主线程 IO/重读，同步路径正把 ① 压在主线程上）。
// 运行：cargo test -p editor a7a_replace_all_126mb_scan_wallclock -- --ignored --nocapture
//   （release 语义探针例外：cargo test --release -p editor a7a_replace_all -- ...）
// ---------------------------------------------------------------------------

/// 126MB 档全量匹配扫描墙钟（cap=None 全部替换的①段成本）：同步路径（撤后台化）它
/// 就压在**主线程**上（秒-十秒级 = 卡死源）；后台路径它跑在后台线程，主线程只担②。
#[test]
#[ignore = "126MB 真文件墙钟探针（release 运行）"]
fn probe_a7a_replace_all_126mb_scan_wallclock() {
    use crate::editor::find::{
        rope_no_special_fold, scan_contiguous_rope, FindOptions, FIND_BUCKETS,
    };
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试126MB.rs");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[A7a] SKIP 读 {path:?} 失败：{e}");
            return;
        }
    };
    let rope = Rope::from_str(&text);
    drop(text);
    let rope_len = rope.len();
    let doc_lines = rope.len_lines(ropey::LineType::LF);
    let nsf = rope_no_special_fold(&rope);
    eprintln!(
        "[A7a] bytes={rope_len} MiB={:.1} lines={doc_lines} no_special_fold={nsf}",
        rope_len as f64 / (1024.0 * 1024.0)
    );

    // 常见词（test：~19 万命中）与罕见词（test1：2 命中）各测一次全档全量收集。
    for (q, re) in [("test1", false), ("test", false)] {
        let options = FindOptions {
            regex: re,
            case_sensitive: false,
            whole_word: false,
            cap: None, // 全部替换 cap=None 语义
        };
        let mut walls = [0f64; 3];
        let mut matches_n = 0usize;
        for (i, slot) in walls.iter_mut().enumerate() {
            let t0 = std::time::Instant::now();
            let r = scan_contiguous_rope(
                &rope,
                q,
                options,
                usize::MAX, // cap=None ⇔ 全量收集全部命中
                0,
                0,
                rope_len,
                doc_lines,
                FIND_BUCKETS,
                nsf,
                true,  // collect_matches
                false, // stop_at_cap：扫到 EOF
            );
            if i == 0 {
                matches_n = r.matches.len();
            }
            *slot = t0.elapsed().as_secs_f64() * 1000.0;
        }
        walls.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[A7a] q={q:?} 同步全量匹配扫描 3轮中位={:.1}ms 全量={:.1}/{:.1}/{:.1} \
             matches={matches_n}  ← 同步路径=主线程等待此量级（撤后台化=卡死源，K219）",
            walls[1], walls[0], walls[1], walls[2]
        );
    }
}


// ===========================================================================
// [WHP] 同词高亮 / 双击选词 · 大档（`target/大文档测试.rs` 6,418,166 B / 156,764 行
//   / 6.4MB）性能测量探针（2026-12-07，**改型后**）。纯测量：不改生产代码。
//   全部 #[ignore]；复用既有 open/focus/simulate_multi_click/Host/test_word_hl_*。
//
// 运行：cargo test -p editor whp_ -- --ignored --nocapture --test-threads=1
//
// 测量通道与归因口径（改型后 = 可见逻辑行即时扫，**无全文扫描**）：
//   - 真实「单击→高亮帧」墙钟：simulate_multi_click + refresh+park，**并验证** pin
//     的聚焦文本 == 目标词（headless 窗口很矮，越界行点击会被 clamp → 验证拒收，
//     识别 CLICK_MISS 后回落直连测：on_mouse_down 也只是 set_word_hl+notify）。
//   - 直连测：test_set_word_hl(真实词区间) = O(1) 无扫描；首帧渲染 = 逐可见逻辑行现扫。
//   - 行级扫成本：test_word_hl_line_runs(row) 直接暴露「单逻辑行该词整词 run」现扫核；
//     memo 命中态：test_word_hl_memo_hits()（row_word_layers 每命中一次 +1）。
//   - 词频（本档 = 96 块重复合成档，每 distinct token 每块 1 次；极值见报告）：
//     cx=75,456 / app=23,520 / let=19,200 / update=14,496 / _=11,616 / window=9,216 /
//     gpui=8,640 / fn=2,976 / use=768 / 单元测试=96 / hard_tabs=96（**无个位数词**，
//     低频对照用 96 档）。
// ===========================================================================
const WHP_FIXTURE: &str = "../../target/大文档测试.rs";

fn whp_read_fixture() -> Option<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(WHP_FIXTURE);
    std::fs::read_to_string(&path).ok()
}

fn whp_tri<F: FnMut() -> f64>(mut f: F) -> [f64; 3] {
    let mut v = [f(), f(), f()];
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}

fn whp_open_rust<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<Host>, &'a mut VisualTestContext) {
    let (host, cx) = open(cx, text);
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    settle(cx);
    (host, cx)
}

/// 绝对字节区间：text 中第一个「is_word_char 完整 run == word」的 [start, end)。
/// 逐 char 步进（UTF-8 安全、CJK 词字符一致），与 `scan_line_word_runs` 同口径。
fn whp_first_word_abs(text: &str, word: &str) -> Option<std::ops::Range<usize>> {
    use crate::editor::movement::is_word_char;
    let wb = word.as_bytes();
    let mut run_start: Option<usize> = None;
    let mut byte = 0usize;
    for ch in text.chars() {
        let w = ch.len_utf8();
        if is_word_char(ch) {
            if run_start.is_none() {
                run_start = Some(byte);
            }
        } else if let Some(rs) = run_start.take() {
            if byte - rs == wb.len() && text.as_bytes()[rs..byte] == *wb {
                return Some(rs..byte);
            }
        }
        byte += w;
    }
    if let Some(rs) = run_start.take() {
        if byte - rs == wb.len() && text.as_bytes()[rs..byte] == *wb {
            return Some(rs..byte);
        }
    }
    None
}

/// 绝对字节偏移 → (逻辑行, 行内字节列)（byte 扫描 \n；CRLF 的 \r 计入行内，与 rope 一致）。
fn whp_offset_to_pos(text: &str, abs: usize) -> (usize, usize) {
    let mut row = 0usize;
    let mut line_start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if i == abs {
            return (row, abs - line_start);
        }
        if b == b'\n' {
            row += 1;
            line_start = i + 1;
        }
    }
    (row, abs - line_start)
}

/// 当前 pin 聚焦词文本（验证点击确实钉到预期词；None = 无 pin）。
fn whp_pin_text(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    text: &str,
) -> Option<(std::ops::Range<usize>, String)> {
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        ed.test_word_hl_focus()
            .map(|r| (r.clone(), text[r].to_string()))
    })
}

/// 当前 pin 的行级即时扫 memo 命中计数（改型后「滚到同 pin 内复用行」可量化）。
fn whp_memo_hits(host: &Entity<Host>, cx: &mut VisualTestContext) -> u64 {
    cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits())
}

/// 直连钉（O(1)、无扫描）：`test_set_word_hl(真实词区间)`。
fn whp_direct_pin(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str, word: &str) {
    let range = whp_first_word_abs(text, word).expect("词应在文本中");
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| {
            e.test_set_word_hl(crate::editor::view::WordHlMode::Single, range)
        });
    });
}

/// 直连扫单行：`test_word_hl_line_runs(row)`（= 渲染 `row_word_layers` 同一现扫核，
/// 只读不写 memo），返回（该行整词 run 数, 墙钟 ms）。多行取总墙钟再平均。
fn whp_line_scan(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    rows: &[usize],
) -> (usize, f64) {
    let (n, wall) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| {
            let t0 = std::time::Instant::now();
            let mut n = 0usize;
            for &r in rows {
                n += e.test_word_hl_line_runs(r).len();
            }
            (n, ms(t0.elapsed()))
        })
    });
    (n, wall)
}

/// 真实单击/双击（count=1/2）→「点击→下一帧」墙钟；pin 验证不通过 → None（CLICK_MISS）。
/// 先 scroll_to_line(目标行)+refresh（headless 若生效则目标行进视口顶；不生效则仍点
/// 当前首行，靠 pin 验证识别）。y 用 content 坐标：offset_at_point 会加回 scroll_top_px。
fn whp_click_word_verify(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    text: &str,
    word: &str,
    count: usize,
) -> Option<f64> {
    let range = whp_first_word_abs(text, word)?;
    let (r, bc) = whp_offset_to_pos(text, range.start);
    let top_before = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.scroll_to_line(r));
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let top_after = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    let (_, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    // 目标行：scroll 生效（top_after≈r）→ 点视口顶即可；否则仍 r（仅当 r 在可视区内）。
    let mid_bc = bc + word.len() / 2;
    let x = cx.update(|window, cx| {
        gpui::px(gutter + host.read(cx).ed.read(cx).test_char_boundary_x(window, r, mid_bc))
    });
    let y = gpui::px(lh * ((r as f32) - (top_after as f32) + 0.5));
    let t0 = std::time::Instant::now();
    simulate_multi_click(&mut *cx, gpui::point(x, y), count);
    let _ = cx.refresh();
    cx.run_until_parked();
    let dt = ms(t0.elapsed());
    let pin = whp_pin_text(host, cx, text);
    let ok = matches!(&pin, Some((_, s)) if s == word);
    eprintln!(
        "[WHP-V] click {word:?} count={count} at(r={r},bc={mid_bc}) top {top_before}->{top_after} y={:.1}px 落帧={dt:.1}ms pin={pin:?} {}",
        y,
        if ok { "OK" } else { "CLICK_MISS" }
    );
    if ok {
        Some(dt)
    } else {
        None
    }
}

/// 直连「打开后首个高亮帧」：钉（O(1)）+ notify → 真实渲染帧被计时。
/// 天然内联掐表（钉与渲染同 ed.update 外另起表）——改型后首帧 =「逐可见逻辑行现扫」，
/// 与旧版「全文扫描 ~140-170ms」对照（见 WHP-⑦）。
fn whp_first_hl_frame(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    text: &str,
    word: &str,
) -> f64 {
    whp_direct_pin(host, cx, text, word);
    // 钉后渲染需先把 row 缓存/高亮踢到本帧——直接复用 whp_render_frame（notify 驱动）。
    whp_render_frame(host, cx)
}

/// 单帧渲染（先 notify 确保真实 re-render 被计时）：返回刷新帧墙钟 ms。
fn whp_render_frame(host: &Entity<Host>, cx: &mut VisualTestContext) -> f64 {
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx2| cx2.notify());
    });
    let t0 = std::time::Instant::now();
    let _ = cx.refresh();
    cx.run_until_parked();
    ms(t0.elapsed())
}

/// 滚动帧墙钟（scroll_to_line + notify + refresh + park），返回 (avg, max)。
fn whp_scroll_frames(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    start_line: usize,
    step: usize,
    frames: usize,
) -> (f64, f64) {
    let mut cur = start_line;
    let mut total = 0.0;
    let mut maxf = 0.0;
    for _ in 0..frames {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx2| {
                ed.scroll_to_line(cur);
                cx2.notify();
            });
        });
        let t0 = std::time::Instant::now();
        let _ = cx.refresh();
        cx.run_until_parked();
        let d = ms(t0.elapsed());
        total += d;
        if d > maxf {
            maxf = d;
        }
        cur += step;
    }
    (total / frames as f64, maxf)
}

// ---------------------------------------------------------------------------
// WHP-① 开档首帧：3 轮中位 open + set_text + set_language + 首帧（notify 驱动的真实
//   渲染帧）。阈值：首帧可交互 >3s 记「卡」。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_open_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP①] SKIP: 读 {WHP_FIXTURE} 失败（缺 6.4MB 夹具）");
        return;
    };
    eprintln!("[WHP①] bytes={} ulines={}", text.len(), text.split('\n').count());
    cx.update(crate::test_support::bind_local_keymaps);

    let mut wins = [0f64; 3];
    let mut sets = [0f64; 3];
    let mut firsts = [0f64; 3];
    let mut rope_rows = 0usize;
    for i in 0..3 {
        let t0 = std::time::Instant::now();
        let (host, cx) = cx.add_window_view(|_, cx| {
            let ed = cx.new(|cx| CodeEditor::new(cx));
            Host { ed }
        });
        wins[i] = ms(t0.elapsed());
        let t = std::time::Instant::now();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.set_text(&text));
        });
        sets[i] = ms(t.elapsed());
        rope_rows = cx.update(|_, cx| {
            host.read(cx)
                .ed
                .read(cx)
                .buffer_text()
                .len_lines(ropey::LineType::LF)
        });
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.set_language(Some("rust")));
        });
        // 真实首帧：notify → 强制 re-render 被计时（而非 0ms 空帧）。
        let t = std::time::Instant::now();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |_, cx2| cx2.notify());
        });
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
        firsts[i] = ms(t.elapsed());
    }
    wins.sort_by(|a, b| a.partial_cmp(b).unwrap());
    sets.sort_by(|a, b| a.partial_cmp(b).unwrap());
    firsts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let total = wins[1] + sets[1] + firsts[1];
    eprintln!(
        "[WHP①] rope_rows={rope_rows} open 中位={:.1}ms / set_text 中位={:.1}ms / 首帧 中位={:.1}ms / 合计中位={:.1}ms  判定: {}",
        wins[1], sets[1], firsts[1], total,
        if total > 3000.0 { "卡(>3s)" } else { "OK" }
    );
}

// ---------------------------------------------------------------------------
// WHP-② 滚动吞吐（无钉基线）：滚轮(+6/帧) 与大步(+48/帧) 各 3 轮 x12 帧；avg/max
//   中位。>16ms/帧持续记「不流畅」。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_scroll_baseline_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP②] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);
    for step in [6usize, 48] {
        let mut avgs = [0f64; 3];
        let mut maxs = [0f64; 3];
        for i in 0..3 {
            let (avg, mx) = whp_scroll_frames(&host, cx, 10, step, 12);
            avgs[i] = avg;
            maxs[i] = mx;
        }
        avgs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        maxs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[WHP②] baseline 无钉 step={step}/帧 avg中位={:.3}ms max中位={:.3}ms 判定: {}",
            avgs[1],
            maxs[1],
            if avgs[1] > 16.0 {
                "不流畅(avg>16ms)"
            } else {
                "OK"
            }
        );
    }
}

// ---------------------------------------------------------------------------
// WHP-③ 双击选词延时：真实双击（count=2）→ 落帧墙钟 + 选区/pin 验证；可验证的击
//   词作中位。>50ms 可感知 / >80ms 卡。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_dblclick_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP③] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);
    let mut walls: Vec<f64> = Vec::new();
    for w in ["单元测试", "cx", "gpui"] {
        focus(&host, cx);
        if let Some(dt) = whp_click_word_verify(&host, cx, &text, w, 2) {
            walls.push(dt);
        }
    }
    walls.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if walls.is_empty() {
        eprintln!("[WHP③] 全部 CLICK_MISS，无验证双击数据");
        return;
    }
    let med = walls[walls.len() / 2];
    eprintln!(
        "[WHP③] 双击落帧 中位={:.1}ms rounds={} 判定: {}",
        med,
        walls.len(),
        if med > 80.0 {
            "卡(>80ms)"
        } else if med > 50.0 {
            "可感知延迟(>50ms)"
        } else {
            "OK"
        }
    );
}

// ---------------------------------------------------------------------------
// WHP-④ 单击触发同词高亮（本轮最大风险）：高频 vs 低频 + 归因三段
//   （直连扫描 = on_mouse_down→首帧渲染的全文扫描同一函数；真实单击已验证作补充）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_singleclick_hl_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP④] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);

    // —— 真实性验证单击（end-to-end「单击→高亮帧」）——
    let mut real: Vec<f64> = Vec::new();
    for w in ["单元测试", "gpui", "cx"] {
        focus(&host, cx);
        if let Some(dt) = whp_click_word_verify(&host, cx, &text, w, 1) {
            real.push(dt);
        }
    }
    real.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !real.is_empty() {
        eprintln!(
            "[WHP④] 真实单击→高亮帧 中位={:.1}ms rounds={}（已验 pin==词；改型前全文扫描≈140-170ms）",
            real[real.len() / 2],
            real.len()
        );
    } else {
        eprintln!("[WHP④] 真实单击全部 CLICK_MISS（headless 窗口矮），改直连钉+首帧测（on_mouse_down 同款 set_word_hl）");
    }

    // —— 直连钉（O(1)）→ 首高亮帧（逐可见逻辑行现扫）—— 高频 vs 低频各 3 轮中位。
    eprintln!("[WHP④] 直连钉 + 首高亮帧（= on_mouse_down → 首帧渲染，无全文扫描）：");
    for w in ["cx", "app", "update", "hard_tabs"] {
        let frames = whp_tri(|| whp_first_hl_frame(&host, cx, &text, w));
        eprintln!(
            "[WHP④] pin {w:?} 首高亮帧 中位={:.3}ms 全量={:.3}/{:.3}/{:.3}（改型前 cx 全文扫描≈140-170ms）",
            frames[1], frames[0], frames[1], frames[2]
        );
    }

    // —— 行级现扫成本：钉 cx 后扫 N 个**不同**可见逻辑行（test_word_hl_line_runs 只读不写
    //    memo → 纯扫），报「行均」——单行 ≈41B，微秒级。
    whp_direct_pin(&host, cx, &text, "cx");
    let rows: Vec<usize> = (0..1000).collect();
    let (total_n, wall) = whp_line_scan(&host, cx, &rows);
    eprintln!(
        "[WHP④] 行级现扫 1000 异行(cx) 总={:.3}ms / 行均={:.6}ms runs={total_n}（≈41B/行）",
        wall,
        wall / 1000.0
    );
}

// ---------------------------------------------------------------------------
// WHP-⑤ 高亮下滚动（钉 cx）：滚轮/大步各 3 轮 x12 帧，与 ② 基线（无钉）对比逐帧
//   增量。逐帧增量 ≈0 = 钉不引入滚动回归（可见行现扫亚毫秒；memo 仅 wrap 段内复用，
//   本档短行 0 wrap 命中属常态，见 [WHP 口径]）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_scroll_pinned_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP⑤] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);
    // 钉 cx（O(1)），先渲一帧（填本帧 memo）再起算 memo 基线。
    whp_direct_pin(&host, cx, &text, "cx");
    let _ = whp_render_frame(&host, cx);
    let memo0 = whp_memo_hits(&host, cx);
    eprintln!("[WHP⑤] 钉 cx，memo 基线命中={memo0}");
    for step in [6usize, 48] {
        let mut avgs = [0f64; 3];
        let mut maxs = [0f64; 3];
        for i in 0..3 {
            let (avg, mx) = whp_scroll_frames(&host, cx, 10, step, 12);
            avgs[i] = avg;
            maxs[i] = mx;
        }
        avgs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        maxs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[WHP⑤] 钉cx step={step}/帧 avg中位={:.3}ms max中位={:.3}ms（对照②无钉 AVG/MAX；逐帧增量=本值-②值，应≈0）",
            avgs[1], maxs[1]
        );
    }
    let memo1 = whp_memo_hits(&host, cx);
    eprintln!(
        "[WHP⑤] 滚动后 memo 累计命中={memo1}（增量={}；本档短行 0 wrap 段 → 每行每帧消费 1 次不命中属常态）",
        memo1.wrapping_sub(memo0)
    );
}

// ---------------------------------------------------------------------------
// WHP-⑥ 逐词重钉 + 行级 memo 生命周期验证（改型后 = 无全文扫描）：
//   a) 逐词重钉（set_word_hl）= O(1) 纯设值，自身墙钟应 ≈0（无扫描）。
//   b) 重钉后「首高亮帧」逐词稳定（每帧只扫可见逻辑行，与词频无关）。
//   c) 同 pin 内重复渲染：memo 每帧 build_rows 开头清空 → 第 2/3 帧与第 1 帧同量级
//      （都逐行现扫；本档短行 0 wrap 段 → memo 不命中属常态，命中态由 wrap 线测试证）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_pin_accumulate_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP⑥] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);

    // 预读：无 pin 态（排除预置）。
    let pre_pin = whp_pin_text(&host, cx, &text).is_none();
    eprintln!("[WHP⑥] pre-pin none={pre_pin}（无 pin 应 true）");

    // a) 重钉自身（O(1) 无扫描）3 轮中位。
    let mut pin_ms = [0f64; 3];
    for i in 0..3 {
        let t0 = std::time::Instant::now();
        whp_direct_pin(&host, cx, &text, "cx");
        pin_ms[i] = ms(t0.elapsed());
    }
    pin_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    eprintln!(
        "[WHP⑥] 重钉 cx（O(1) 无扫描）3 轮中位={:.4}ms（改型前每次重钉=全文扫描 ~140-170ms 级）",
        pin_ms[1]
    );

    // b) 重钉后首高亮帧逐词（词频无关：可见行扫描成本恒定）。
    for (i, w) in ["cx", "app", "update", "hard_tabs"].iter().enumerate() {
        let f = whp_first_hl_frame(&host, cx, &text, w);
        eprintln!("[WHP⑥] re-pin#{i} {w:?} 首高亮帧={f:.3}ms（与词频无关：每帧只扫可见行）");
    }

    // c) 同 pin 内重复渲染：第 1/2/3 帧同量级。
    whp_direct_pin(&host, cx, &text, "cx");
    let frames = whp_tri(|| whp_render_frame(&host, cx));
    eprintln!(
        "[WHP⑥] 同 pin(cx) 重复渲染帧 中位={:.3}ms 全量={:.3}/{:.3}/{:.3}（memo 每帧清空 → 逐帧同量级，本档无 wrap 段不命中）",
        frames[1], frames[0], frames[1], frames[2]
    );
}

// ---------------------------------------------------------------------------
// WHP-⑦ 首次高亮帧归因（改型后）：fresh open → 直连钉（O(1)）→第 1 帧高亮墙钟 =
//   「逐可见逻辑行现扫」（还含整窗物化/高亮等既有帧成本，恰可对照旧版全文扫描
//   ~140-170ms 是**额外叠加**）。再测：不钉帧基线 + 钉后帧，二者应同量级 →
//   钉不引入文档规模相关的成本（156k 行也无感）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn whp_probe_first_scan_64mb(cx: &mut TestAppContext) {
    let Some(text) = whp_read_fixture() else {
        eprintln!("[WHP⑦] SKIP: 缺夹具");
        return;
    };
    let (host, cx) = whp_open_rust(cx, &text);
    focus(&host, cx);

    // 0) 未钉时渲染帧基线（同窗：既有整窗物化/高亮成本）。
    let base = whp_tri(|| whp_render_frame(&host, cx));
    eprintln!(
        "[WHP⑦] 不钉渲染帧 中位={:.3}ms（整窗基线）",
        base[1]
    );

    // 1) 直连钉 cx → 第 1 帧高亮（首次逐可见逻辑行现扫）→ 第 2/3 帧（memo 每帧清空，同量级）。
    whp_direct_pin(&host, cx, &text, "cx");
    let hl1 = whp_tri(|| whp_render_frame(&host, cx));
    eprintln!(
        "[WHP⑦] 钉 cx 渲染帧 中位={:.3}ms 全量={:.3}/{:.3}/{:.3}  ← 改型前「单击触发全文扫描 ≈140-170ms」整段消失；与不钉差≈基线+可见行现扫(亚毫秒)",
        hl1[1], hl1[0], hl1[1], hl1[2]
    );

    // 2) 换词 app：首帧同样量级（词频无关）。
    whp_direct_pin(&host, cx, &text, "app");
    let hl2 = whp_tri(|| whp_render_frame(&host, cx));
    eprintln!(
        "[WHP⑦] 钉 app 渲染帧 中位={:.3}ms（首帧，词频无关）",
        hl2[1]
    );
}


