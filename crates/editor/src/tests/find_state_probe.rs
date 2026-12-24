// ---------------------------------------------------------------------------
// find 状态机 4 修复的**判别式回归测试**（2026-12-05；转正则）。
//
// 覆盖用户真机大档（超过 FIND_ASYNC_MAX_LINES=100k 行走后台）4 步状态机缺陷，修复均已落地：
//   1. 阶段 A 分块可打断（不再 ~18.9s 原子 A：阶段 A+B 合并同一条分块续扫循环，块间
//      查代际可毫秒打断）——结构改动，探针证据见 [`probe_atomic_stage_a_full_scan_cost`]；
//   2. 匹配新鲜度守卫（query/版本/开关与 matches 不一致 → status/highlight 不显旧结果）；
//   3. 显式清空清 last_query（清空→关→开 = 空框/空结果/不扫描）；
//   4. 同 query 重开免重扫（缓存零扫描恢复，不出「扫描中…」）。
//
// 判别：撤任一修复 → 对应断言红（4 步各自硬断言；A 分块为结构+探针证据）。
// 共用 tests/ 拼接模块内 helper（open/settle/focus/ed_of/open_find，来自 tests/view.rs find.rs）。
// ---------------------------------------------------------------------------

/// 大档：400k 行，`test` 每 4 行一次（~10 万命中 → cap 早停触发，大档后台真实），
/// `test1` 只在 300_000 / 390_000 两行出现（稀有词 → 整档扫途中块间可打断）。
fn probe_big_doc() -> String {
    let rows = 400_000usize;
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % 4 == 0 {
            lines.push("xxxx test".to_string());
        } else {
            lines.push("xxxxx".to_string());
        }
    }
    lines[300_000].push_str(" test1");
    lines[390_000].push_str(" test1");
    lines.join("\n")
}

/// 输入框文本（只读）。
fn snap_input(cx: &mut VisualTestContext, input: &Entity<ui::input::InputState>) -> String {
    cx.update(|_, cx| input.read(cx).value().to_string())
}

/// 泵满后台 + 刷帧（等同既有测试 run_until_parked×N）。
fn pump_all(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        let _ = cx.refresh();
    }
}

/// 泵到谓词成立（或超时报错）：大档后台扫在真实后台线程跑，多轮
/// `advance_clock + run_until_parked + refresh` 给足调度的同时保持确定性落定。
/// 若测试执行器在 advance_clock 即排空后台（探针实证：稀有词 test1 一次 advance 即落定）
/// → 首轮即返回；反之多轮真实时间让（debug ~2s 的 400k 全扫）有界完成。
fn pump_until(
    cx: &mut VisualTestContext,
    ed: &Entity<CodeEditor>,
    what: &str,
    pred: impl Fn(&CodeEditor) -> bool,
) {
    for _ in 0..60 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        if cx.update(|_, cx| pred(ed.read(cx))) {
            return;
        }
    }
    panic!("pump_until 超时：{what} 未在限定轮数内达成");
}

/// 判别式主测试（非 `#[ignore]`，常规套件运行）：大档 4 步状态机全修复断言。
#[gpui::test]
fn find_state_4_fixes_discriminant(cx: &mut TestAppContext) {
    let text = probe_big_doc();
    assert!(
        text.matches('\n').count() + 1 > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台路径）"
    );
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    // —— S0：输入 test（真实防抖 → 大档后台）→ 有结果 ——
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.executor().advance_clock(std::time::Duration::from_millis(250)); // 防抖到期 → 起扫
    pump_until(cx, &ed, "S0 test 落定", |e| {
        e.test_find_state().4 == "test" && !e.test_find_matches().is_empty()
    });
    let (_, _, n0, _, q0) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q0, "test");
    assert!(n0 > 0, "S0：test 应有命中（常见词 cap=200）");
    assert_ne!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "扫描中…",
        "S0 落定后不得停留「扫描中…」"
    );
    // 常见词精确 total 落地（A+B 合并循环到 EOF 后 land_detailed 升级）。
    pump_until(cx, &ed, "S0 精确 total 升级", |e| e.test_find_total().is_some());
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(100_002),
        "S0：test 精确 100002 命中"
    );

    // —— S1：续输入 test1 → 在途（pre-debounce）不显 test 旧结果 → 落定 test1 ——
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test1", window, scx));
    });
    settle(cx);
    let (_, _, n_stale, _, q1) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q1, "test1", "S1：query 已切到 test1");
    assert!(n_stale > 0, "S1：pre-debounce 时 matches 仍含旧 test 结果");
    // fix #2 判别：旧 test 结果（matches_query=test ≠ query=test1）不得显示为当前计数。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "扫描中…",
        "S1：在途/失效时不得显示旧 test 结果计数"
    );
    cx.executor().advance_clock(std::time::Duration::from_millis(250)); // 防抖到期 → 起 test1 后台扫
    pump_until(cx, &ed, "S1 test1 落定", |e| {
        e.test_find_state().4 == "test1" && e.test_find_matches().len() == 2
    });
    let (_, _, n2, cur2, q2) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q2, "test1");
    assert_eq!(n2, 2, "S1：test1 精确 2 命中（300000/390000）");
    assert_eq!(cur2, Some(0), "S1：稀有词落定定位首个");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/2",
        "S1：稀有词精确 total 显示 1/2"
    );

    // —— S2：关 → 开（同词 test1 重开）→ **零扫描恢复**（fix #4）：不出「扫描中…」——
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let (_, _, n_after_close, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(n_after_close, 0, "S2：关条清空 matches（既有语义）");
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find(window, ecx));
    });
    settle(cx);
    // 重开回显同词 → Change → 防抖到期 → find_scan_land **同步** restore_cached（免后台）。
    cx.executor().advance_clock(std::time::Duration::from_millis(250));
    settle(cx);
    let status_reopen = cx.update(|_, cx| ed.read(cx).test_find_status());
    let (_, _, n3, _, q3) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q3, "test1", "S2：同词重开 query 不变");
    assert_eq!(status_reopen, "1/2", "S2：同词重开缓存恢复 → 直接 1/2（不出「扫描中…」）");
    assert_eq!(n3, 2, "S2：同词重开零扫描恢复 → 直接出结果");
    // 也未丢精确 total/桶（缓存恢复含全扫产物；标签桶画像保留）。
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_total()), Some(2));

    // —— S3：清空 → 关 → 开 → 空框 + 无匹配 + 不扫描（fix #3）——
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().4),
        "test1",
        "S3 前置：S2 终态 query=test1"
    );
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("", window, scx));
    });
    settle(cx);
    // fix #3：显式清空 → last_query 同步清 + 立即落地空态（不排防抖 / 不扫描）。
    let (_, _, n_clr, _, q_clr) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q_clr, "", "S3：清空后 query 为空");
    assert_eq!(n_clr, 0, "S3：清空后无结果");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "S3：清空落地空态 → 无匹配"
    );
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find(window, ecx));
    });
    settle(cx);
    let input_now = snap_input(cx, &input);
    assert_eq!(input_now, "", "S3：清空→关→开 输入框保持空（last_query 已清，不复活旧词）");
    let (_, _, n4, _, q4) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q4, "", "S3：重开 query 为空（不复活）");
    assert_eq!(n4, 0, "S3：重开无结果");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "S3：重开空态 → 无匹配"
    );

    // —— S4：再次清空结束态 → 仍无匹配（幂等，断裂清空前进仍干净）——
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("", window, scx));
    });
    settle(cx);
    cx.executor().advance_clock(std::time::Duration::from_millis(250));
    pump_all(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "S4：清空结束态 → 无匹配"
    );
    let _ = input;
    drop(text);
}

/// 判别式补测（小档，纯 fix #3 状态复位，无大档后台时序参与）：清空 → 立即关 → 开
/// （防抖未触发的中间态）→ 空框/无匹配/不得复活旧词（前缺陷：open_bar 从 last_query 复活）。
#[gpui::test]
fn find_clear_reopen_stays_empty_small_doc(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    // 输入并落地（last_query 被 land 更新为 "aa"）。
    type_query(&host, cx, "aa", &input);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().4), "aa");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/2",
        "小档 aa 命中 2 处"
    );
    // 清空输入框（Change → query=""; fix #3 同步清 last_query + 落地空态）。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("", window, scx));
    });
    settle(cx);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().4), "", "清空后 query 为空");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "清空即落地空态 → 无匹配"
    );
    // 立即关 → 开（无需等防抖；last_query 已随清空清掉 → 不得复活）。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find(window, ecx));
    });
    settle(cx);
    let restored = snap_input(cx, &input);
    assert_eq!(restored, "", "清空→关→开：输入框必须为空（旧缺陷会复活 \"aa\"）");
    let (_, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, "", "重开 query 为空");
    assert_eq!(n, 0, "重开无结果");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "重开空态 → 无匹配"
    );
}

/// 证据探针（`#[ignore]`，不入常规套件）：单次**原子**全档 `scan_span` 的耗时（阶段 A
/// 修复前的形态）——439/1M/3.29M 行 debug ≈ 2.1/5.4/19s，正是修复动机。修复后阶段 A
/// 不再做此原子全扫（合并进分块续扫循环，块间可打断），本探针留作「before」证据 +
/// 防回归（若未来把 A 退化成原子全扫，真机上该成本即复活）。
#[test]
#[ignore]
fn probe_atomic_stage_a_full_scan_cost() {
    use std::time::Instant;
    let be_rows = [400_000usize, 1_000_000, 3_292_023];
    for &rows in &be_rows {
        let mut s = String::with_capacity(rows * 5);
        for _ in 0..rows {
            s.push_str("xxxxx\n");
        }
        let rope = ropey::Rope::from_str(&s);
        // 与 find_goto.rs 旧阶段 A 同形状：全档无早停（稀有词）扫描。
        let mut walker = crate::editor::find::RopeLineWalker::new(&rope);
        let t = Instant::now();
        let out = crate::editor::find::scan_span(
            &mut walker,
            0,
            rows,
            rows,
            "zzzz_none",
            crate::editor::find::FindOptions {
                regex: false,
                case_sensitive: false,
                whole_word: false,
                cap: Some(crate::editor::find::FIND_MATCH_CAP),
            },
            crate::editor::find::FIND_MATCH_CAP,
            true,
            true,
            crate::editor::find::FIND_BUCKETS,
        );
        let scan_ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "[A-cost-before] rows={rows} atomic_full_scan_ms={scan_ms:.1} total={} matches={}",
            out.total,
            out.matches.len()
        );
        drop(s);
    }
}

/// 证据探针（`#[ignore]`，不入常规套件）：159k 行/≈7MB 档查找耗时分账——
/// `rope_no_special_fold` 探针、同步 ByteFold（公开入口自动 memo）、旧 matcher
/// (`no_special_fold=false` 强制 regex) 对照、后台阶段 1 / 全量扫描。真夹具
/// `target/大文档测试.rs` 缺失时退化为 159,350 行合成档。
#[test]
#[ignore]
fn probe_find_large_doc_scan_breakdown() {
    use crate::editor::find::{
        FIND_BUCKETS, FIND_MATCH_CAP, FindOptions, compute_matches_with,
        compute_matches_with_no_special_fold, rope_no_special_fold, scan_contiguous_rope_collect,
    };
    use crate::editor::Buffer;
    use config::limits::FIND_FULL_COLLECT_MAX_MATCHES;
    use std::time::Instant;

    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let (name, text) = match std::fs::read_to_string(&fixture) {
        Ok(t) => ("real 大文档测试.rs".to_string(), t),
        Err(e) => {
            eprintln!("[FIND-PROBE] fixture missing ({e}); fallback synthetic 159,350 lines");
            const ROWS: usize = 159_350;
            const FILLER: &str = "    let value = compute_something(index);";
            let mut s = String::with_capacity(ROWS * (FILLER.len() + 1));
            for i in 0..ROWS {
                if i == ROWS / 2 {
                    s.push_str("pub fn test_desired_scroll_px() {}");
                } else {
                    s.push_str(FILLER);
                }
                if i + 1 < ROWS {
                    s.push('\n');
                }
            }
            ("synthetic 159,350 lines".to_string(), s)
        }
    };
    let mut buf = Buffer::new(&text);
    let rows = buf.line_count();
    let bytes = text.len();

    let t = Instant::now();
    let nsf = rope_no_special_fold(buf.text());
    let probe_ms = t.elapsed().as_secs_f64() * 1000.0;
    buf.set_find_no_special_fold(nsf);
    eprintln!(
        "[FIND-PROBE] {name}: bytes={bytes} rows={rows} no_special_fold={nsf} probe={probe_ms:.2}ms"
    );

    for q in ["test_desired_scroll_px", "pub fn"] {
        let opts = FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: Some(FIND_MATCH_CAP),
        };
        let t = Instant::now();
        let (sync, capped) = compute_matches_with(&buf, q, opts);
        let sync_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let (legacy, _) = compute_matches_with_no_special_fold(&buf, q, opts, false);
        let legacy_ms = t.elapsed().as_secs_f64() * 1000.0;

        let rope = buf.text().clone();
        let t = Instant::now();
        let part = scan_contiguous_rope_collect(
            &rope,
            q,
            opts,
            FIND_MATCH_CAP,
            FIND_FULL_COLLECT_MAX_MATCHES,
            0,
            0,
            rope.len(),
            rows,
            FIND_BUCKETS,
            nsf,
            true,
            true,
        );
        let async_a_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let full = scan_contiguous_rope_collect(
            &rope,
            q,
            opts,
            usize::MAX,
            usize::MAX,
            0,
            0,
            rope.len(),
            rows,
            FIND_BUCKETS,
            nsf,
            false,
            false,
        );
        let async_full_ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "[FIND-PROBE] q={q:?} sync_memo_selector={sync_ms:.2}ms n={} capped={capped}; legacy_regex={legacy_ms:.2}ms n={}; async_stage_a={async_a_ms:.2}ms n={} total={} at_cap={} next_byte={}; async_full_scan={async_full_ms:.2}ms total={}",
            sync.len(),
            legacy.len(),
            part.matches.len(),
            part.total,
            part.at_cap,
            part.next_byte,
            full.total
        );
    }
    drop(text);
}

/// 证据探针（`#[ignore]`，不入常规套件）：真夹具 159k 行/7.1MB 的应用级查找墙钟——
/// 主线程同步调用耗时（`test_find_scan_now` 返回）、立即状态、后台落地总墙钟与结果。
#[gpui::test]
#[ignore]
fn probe_find_large_doc_ui_wall_clock(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};

    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let (name, text) = match std::fs::read_to_string(&fixture) {
        Ok(t) => ("real 大文档测试.rs".to_string(), t),
        Err(e) => {
            eprintln!("[FIND-UI-PROBE] fixture missing ({e}); fallback synthetic 159,350 lines");
            const ROWS: usize = 159_350;
            const FILLER: &str = "    let value = compute_something(index);";
            let mut s = String::with_capacity(ROWS * (FILLER.len() + 1));
            for i in 0..ROWS {
                if i == ROWS / 2 {
                    s.push_str("pub fn test_desired_scroll_px() {}");
                } else {
                    s.push_str(FILLER);
                }
                if i + 1 < ROWS {
                    s.push('\n');
                }
            }
            ("synthetic 159,350 lines".to_string(), s)
        }
    };
    let bytes = text.len();
    let rows = text.matches('\n').count() + 1;
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    for q in ["test_desired_scroll_px", "pub fn"] {
        cx.update(|window, cx| {
            input.update(cx, |s, scx| s.set_value(q, window, scx));
        });
        settle(cx);
        let t0 = Instant::now();
        cx.update(|window, cx| {
            ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
        });
        let call_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let immediate_status = cx.update(|_, cx| ed.read(cx).test_find_status());
        let mut landed = false;
        for _ in 0..600 {
            if cx.update(|_, cx| {
                let e = ed.read(cx);
                e.test_find_state().4 == q
                    && e.test_find_status() != "扫描中…"
                    && e.test_find_total().is_some()
            }) {
                landed = true;
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            let _ = cx.refresh();
        }
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let total = cx.update(|_, cx| ed.read(cx).test_find_total());
        let hits = cx.update(|_, cx| ed.read(cx).test_find_state().2);
        eprintln!(
            "[FIND-UI-PROBE] {name}: rows={rows} bytes={bytes} q={q:?} call_block={call_ms:.2}ms immediate_status={immediate_status:?} landed={landed} wall_to_land={wall_ms:.2}ms total={total:?} matches={hits}"
        );
    }
    drop(text);
}
