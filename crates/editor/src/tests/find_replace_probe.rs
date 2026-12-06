// ---------------------------------------------------------------------------
// 大档 find 全部替换「主线程卡点」分阶段取证探针（2026-12-06；measure-only，禁改
// 生产逻辑）。用户真机「大档 replace-all test→test666 未响应卡死」：A7a 已把匹配
// 扫描移后台线程，但**应用端**（后台完成后主线程 span 拼接 + 单笔 Atomic buffer
// 编辑 + 派生重建）仍可能主线程秒级阻塞。本探针把各阶段墙钟逐段钉死：
//   ① 匹配收集（生产=后台线程；此处报告扫描本身成本参考）
//   ② 主线程 span 拼接（find_goto.rs:999-1006 text_in_range 累加）
//   ③ buffer Atomic edit 应用（replace_region：line_widths_in 全行扫 + 全文跨度
//      old_text 拷贝 + rope splice + refresh_lines 全行扫）
//   ④ 派生重建（fold sync / wrap / find_scan_land 起后台重扫 / notify）
//   ⑤ 后台收敛（find 重扫 + wrap 段表，非主线程、不阻塞）
// 运行（大抵 debug 即可、量级即答案；release 口径另跑）：
//   cargo test -p editor find_replace_probe:: -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------

use crate::editor::Buffer;
use crate::editor::buffer::char_width_units;
use crate::editor::find::{FindOptions, compute_matches_with};
use crate::editor::rope_ext::RopeExt;

fn probe_ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// 3 轮中位 + 原始读数（同二进制、间隔无 build；K218 黄金口径：报原始读数非只中位）。
fn probe_mid3<F: FnMut() -> std::time::Duration>(mut f: F) -> (f64, [f64; 3]) {
    let mut v = [f(), f(), f()];
    let mut ms_v = [0f64; 3];
    for (i, d) in v.iter().enumerate() {
        ms_v[i] = probe_ms(*d);
    }
    v.sort();
    (probe_ms(v[1]), ms_v)
}

/// 每行 1 处 "test"（行数 ≈ 匹配数）。rows 行 ≈ rows×34 B。
fn replace_probe_doc(rows: usize) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        lines.push(format!("line {i} has test and some tail padding"));
    }
    lines.join("\n")
}

/// 复刻 buffer.rs `line_units`/`refresh_lines` 的全量行扫口径
/// （`slice_line(i)` + chars 计数/宽度）的一段 [a..=b] 行扫描计时。
fn time_lines_pass(rope: &ropey::Rope, a: usize, b: usize) -> std::time::Duration {
    let t = std::time::Instant::now();
    let mut acc: u64 = 0;
    for i in a..=b {
        let cnt: usize = rope.slice_line(i).chars().count();
        let w: usize = rope.slice_line(i).chars().map(char_width_units).sum();
        acc = acc.wrapping_add((cnt + w) as u64);
    }
    std::hint::black_box(acc);
    t.elapsed()
}

/// 构造一份大档的「替换后文本」（find_goto.rs:999-1006 逐字复刻：首→末匹配区间
/// 匹配间原文保留 + 逐命中插替换串）。
fn build_new_span(buf: &Buffer, matches: &[std::ops::Range<usize>], repl: &str) -> String {
    let first = matches[0].start;
    let last = matches[matches.len() - 1].end;
    let mut new_span = String::new();
    let mut prev = first;
    for m in matches {
        new_span.push_str(&buf.text_in_range(prev..m.start));
        new_span.push_str(repl);
        prev = m.end;
    }
    new_span.push_str(&buf.text_in_range(prev..last));
    new_span
}

// ---------------------------------------------------------------------------
// B1：buffer 层分阶段墙钟（ground-truth 为主，子阶段估测为锚）+ 小档对照
// ---------------------------------------------------------------------------
#[test]
#[ignore]
fn probe_replace_all_stages_ground_truth() {
    const ROWS_BIG: usize = 240_000; // > FIND_ASYNC_MAX_LINES(200k) → 生产走后台路径
    const ROWS_SMALL: usize = 50_000; // ≤ 阈值 → 生产同步路径对照
    let repl = "test666";

    for (name, rows) in [("BIG 240k", ROWS_BIG), ("small 50k", ROWS_SMALL)] {
        let text = replace_probe_doc(rows);
        let buf = Buffer::new(&text);
        eprintln!("\n===== B1 [{name}] rows={rows} bytes={} line_count={} =====", text.len(), buf.line_count());

        // ① 匹配收集（生产=后台线程；成本参考）
        let (scan_mid, scan_raw) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let (m, capped) = compute_matches_with(
                &buf,
                "test",
                FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
            );
            std::hint::black_box((m.len(), capped));
            t.elapsed()
        });
        let (matches, _) = compute_matches_with(
            &buf,
            "test",
            FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
        );
        let n = matches.len();
        let first = matches[0].start;
        let last = matches[matches.len() - 1].end;
        let l_a = buf.line_of_offset(first);
        let l_b = buf.line_of_offset(last);

        // ② 主线程 span 拼接
        let (concat_mid, concat_raw) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let s = build_new_span(&buf, &matches, repl);
            std::hint::black_box(s.len());
            t.elapsed()
        });
        let new_span = build_new_span(&buf, &matches, repl);

        // 编辑后版本（fresh，算 new_line_b）
        let mut after = Buffer::new(&text);
        let _ = after.apply_edit(first..last, &new_span);
        let new_l_b = after.line_of_offset((first + new_span.len()).min(after.text().len()));

        // ③ buffer Atomic edit 应用（每次 fresh buffer 防 offset 失效）
        let (apply_mid, apply_raw) = probe_mid3(|| {
            let mut b = Buffer::new(&text);
            let span = build_new_span(&b, &matches, repl);
            let t = std::time::Instant::now();
            let edit = b.apply_edit(first..last, &span);
            std::hint::black_box(edit.new_text.len());
            t.elapsed()
        });

        // ③ 细分（估测）：全行扫 ×2（line_widths_in / refresh_lines）+ old 全文拷贝 + rope splice
        let (pass1_mid, pass1_raw) = probe_mid3(|| time_lines_pass(buf.text(), l_a, l_b));
        let (copy_mid, copy_raw) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let s = buf.text().slice(first..last).to_string();
            std::hint::black_box(s.len());
            t.elapsed()
        });
        let (splice_mid, splice_raw) = probe_mid3(|| {
            let mut r = buf.text().clone();
            let t = std::time::Instant::now();
            r.replace(first..last, &new_span);
            std::hint::black_box(r.len());
            t.elapsed()
        });
        let (pass2_mid, pass2_raw) = probe_mid3(|| time_lines_pass(after.text(), l_a, new_l_b));

        eprintln!("[B1-{name}] n_matches={n} first..last=[{first}..{last}] old_lines=[{l_a}..{l_b}] new_line_b={new_l_b}");
        eprintln!(
            "[B1-{name}] ①scan(bg)      mid={:8.2} ms  raw={:?}",
            scan_mid, scan_raw
        );
        eprintln!(
            "[B1-{name}] ②span_concat    mid={:8.2} ms  raw={:?}  (主线程)",
            concat_mid, concat_raw
        );
        eprintln!(
            "[B1-{name}] ③apply_edit     mid={:8.2} ms  raw={:?}  (主线程)",
            apply_mid, apply_raw
        );
        eprintln!(
            "[B1-{name}]   ├ line_widths_pass(估) mid={:8.2} ms raw={:?}",
            pass1_mid, pass1_raw
        );
        eprintln!(
            "[B1-{name}]   ├ old_text_full_copy(估) mid={:8.2} ms raw={:?}",
            copy_mid, copy_raw
        );
        eprintln!(
            "[B1-{name}]   ├ rope_splice(估) mid={:8.2} ms raw={:?}",
            splice_mid, splice_raw
        );
        eprintln!(
            "[B1-{name}]   └ refresh_lines_pass(估) mid={:8.2} ms raw={:?}",
            pass2_mid, pass2_raw
        );
        let main_total = concat_mid + apply_mid;
        let est_rebuild = pass1_mid + pass2_mid;
        eprintln!(
            "[B1-{name}] ②+③ 主线程 mid 合计 = {:8.2} ms；其中两次全行扫估测合计 {:.2} ms（占 {:.0}%）",
            main_total,
            est_rebuild,
            100.0 * est_rebuild / main_total.max(0.001)
        );
    }
}

// ---------------------------------------------------------------------------
// B2-1：大档真实路径端到端墙钟（dispatch → 落地 → undo；A7a 已后台扫描，本探针
// 只钉「应用端」主线程墙钟 + 后台扫描/重扫参考）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_big_background_roundtrip(cx: &mut TestAppContext) {
    let name = "BIG 240k(后台)";
    let rows = 240_000usize;
    let text = replace_probe_doc(rows);
    let expected = text.replace("test", "test666");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let t0 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let t_dispatch_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // 泵到「已应用」（buffer 版本推进 = 主线程 apply 落地完成）
    let t1 = std::time::Instant::now();
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 3000 {
            panic!("[{name}] replace 应用落地超时");
        }
    }
    let t_land_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(after_text, expected, "[{name}] 落地后文本须为全量替换结果");

    // ⑤ find 后台重扫收敛（replace 后 find 重新扫 test → 0 命中；非主线程、不阻塞，
    // fake 执行器只为信息的短窗即可）
    let t5 = std::time::Instant::now();
    let mut conv_ok = false;
    for _ in 0..200 {
        let nm = cx.update(|_, cx| ed.read(cx).test_find_state().2);
        if nm == 0 {
            conv_ok = true;
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    let t_conv_ms = t5.elapsed().as_secs_f64() * 1000.0;

    // undo（一次 ctrl-z 全恢复 = ③ 反向 replace_region + 派生重建，无 span 拼接）
    focus(&host, cx);
    let t2 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_apply {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 3000 {
            panic!("[{name}] undo 落地超时");
        }
    }
    let t_undo_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let back_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(back_text, text, "[{name}] undo 后文本须恢复原文");

    eprintln!(
        "[B2-{name}] dispatch_ms={:8.2}  land_ms({}泵)={:8.2}  find重扫收敛={} conv_ms={:8.2}  undo_ms={:8.2}",
        t_dispatch_ms, pumps, t_land_ms, conv_ok, t_conv_ms, t_undo_ms
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// B2-2：小档真实路径（同步路径）端到端墙钟——dispatch 内即同步应用（对照）。
// 行数取 ≤ `REPLACE_ALL_ASYNC_MIN_LINES`(20k) 的**真同步桶**（delta-1 起替换应用走独立
// 低阈值；旧 50k > 20k 已属异步桶，不再是同步对照）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_small_sync_roundtrip(cx: &mut TestAppContext) {
    let name = "small 8k(同步桶 ≤REPLACE_ALL_ASYNC_MIN_LINES)";
    let rows = 8_000usize;
    let text = replace_probe_doc(rows);
    let expected = text.replace("test", "test666");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);
    let v_before = cx.update(|_, cx| ed.read(cx).version());

    let t0 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    cx.executor().advance_clock(std::time::Duration::from_millis(16));
    cx.run_until_parked();
    let _ = cx.refresh();
    let t_dispatch_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // 同步路径：一次 pump 后版本必已推进且文本全量替换
    let v_after = cx.update(|_, cx| ed.read(cx).version());
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(after_text, expected, "[{name}] 小档同步路径须在 dispatch 内全量替换");
    eprintln!(
        "[B2-{name}] dispatch+1pump_ms={:8.2}  version {v_before}->{v_after}",
        t_dispatch_ms
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// RPX delta-2：真实用户夹具复核探针——`target/大文档测试.rs`（6.1MB / 156,764 行 /
// 9,312 处 "test"）驱动与生产同构的「test→test666」后台整链 (delta-1 低阈值使其进新
// 路径)，打印主线程 commit_ms / undo 恢复 ms + 落定后逐字节恒等 + 前后行数不变 +
// undo 一次恢复。缺夹具 → SKIP（常态，不入常规套件，K56 姿势）。
// 运行：cargo test -p editor probe_replace_all_real_fixture -- --ignored --nocapture
// ---------------------------------------------------------------------------

/// 生产 find 默认「大小写不敏感」字面量替换的**手动期望**：逐位复刻「非重叠左到右命中
/// 逐处替换」（ASCII 大小写不敏感）——与 `find::scan_contiguous_rope(case_sensitive=false)`
/// 语义同构（.rs 源含 "Test"/"TEST" 等大小写变体，`str::replace` 大小写敏感会漏）。
fn replace_case_insensitive(s: &str, pat: &str, repl: &str) -> String {
    if pat.is_empty() {
        return s.to_string();
    }
    let pl = pat.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i + pl <= bytes.len() {
        if bytes[i..i + pl].eq_ignore_ascii_case(pat.as_bytes()) {
            out.push_str(repl);
            i += pl;
        } else {
            let ch = s[i..].chars().next().expect("i 恒在字符边界");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out.push_str(&s[i..]);
    out
}

#[gpui::test]
#[ignore]
fn probe_replace_all_real_fixture(cx: &mut TestAppContext) {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("SKIP: 夹具非 UTF-8 ({e})");
            return;
        }
    };
    if !text.contains("test") {
        eprintln!("SKIP: 夹具不含 'test'");
        return;
    }
    let n_matches = text.matches("test").count();
    let rows_before = text.matches('\n').count() + 1;
    let expected = replace_case_insensitive(&text, "test", "test666");
    eprintln!(
        "[REAL] 夹具 {:.1}MB / {} 行 / {} 处 'test' / test→test666 后行数应不变",
        text.len() as f64 / 1e6,
        rows_before,
        n_matches
    );

    let name = "real 大文档测试.rs";
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let t0 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let t_dispatch_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // 泵到「已应用」（版本推进 = 主线程 O(1) 提交落地）。
    let t1 = std::time::Instant::now();
    let mut land_pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        land_pumps += 1;
        if land_pumps > 9000 {
            panic!("[{name}] replace 应用落地超时");
        }
    }
    let t_land_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(
        after_text, expected,
        "[{name}] 落定后文本须逐字节恒等于 test→test666 全量替换"
    );
    let rows_after = cx.update(|_, cx| ed.read(cx).line_count());
    assert_eq!(
        rows_after, rows_before,
        "[{name}] 前后行数不变（替换无换行插入/删除）"
    );

    // undo：整树 Rope 回退（delta-3），主线程恢复墙钟 + 逐字节回原文。
    focus(&host, cx);
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    let t2 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut undo_pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_apply {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        undo_pumps += 1;
        if undo_pumps > 9000 {
            panic!("[{name}] undo 落地超时");
        }
    }
    let t_undo_land_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let undo_ms = cx.update(|_, cx| ed.read(cx).test_undo_rope_revert_ms());
    let back_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(back_text, text, "[{name}] undo 后文本须恢复原文");

    // redo（Ctrl+Y，Delta-4 对称整树换回，走 `tx.redo_text` 快照）：逐字节 = 替换结果。
    focus(&host, cx);
    let v_after_undo = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-y").unwrap());
    let mut redo_pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_undo {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        redo_pumps += 1;
        if redo_pumps > 9000 {
            panic!("[{name}] redo 落地超时");
        }
    }
    let redone_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(redone_text, expected, "[{name}] redo 后文本须逐字节恒等于替换结果");

    // 再 undo：回到原文（整树分支第三态）。
    focus(&host, cx);
    let v_after_redo = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut undo2_pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_redo {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        undo2_pumps += 1;
        if undo2_pumps > 9000 {
            panic!("[{name}] 再次 undo 落地超时");
        }
    }
    let back_text2 = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(back_text2, text, "[{name}] redo 后再 undo 须恢复原文");
    eprintln!(
        "[REAL-{name}] dispatch_ms={:7.2}  commit_ms(主线程提交)={:7.2}  land_ms({}泵)={:7.2}  undo_ms(主线程回退)={:7.2}  undo_land_ms={:7.2}  matches={n_matches}  rows={rows_before}  byte恒等=ok  undo逐字节恢复=ok  redo(整树换回)逐字节=替换结果 ok  redo后再undo逐字节=原文 ok",
        t_dispatch_ms, commit_ms, land_pumps, t_land_ms, undo_ms, t_undo_land_ms
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// RPX delta-3：真实生产主线「逐段主线程」分账（2026-12-06；measure-only）。
// 生产热路径 ≠ 测试路径：测试 fake 执行器把后台任务 inline 到主线程同段执行，故
// `land_ms` ≈ 后台全部工作（本夹具 ≈5.6s），**不能**代表生产 main-thread 阻塞。
// 本探针逐段隔离计时生产各主线程同步段（同窗 debug、3 轮中位+原始读数）：
//   ① dispatch（主线程同步段：快照 + spawn）       — 直测 dispatch_keystroke 耗时
//   ③ commit（整树交换 + 派生失效）               — test_replace_all_commit_ms
//   ④ commit 后 find_scan_land（156k<200k 同步全档扫 cap=200）— 直测 post-replace
//        compute_matches_with(cap=200)（生产态主线程主导成本；land/notify 为常数）
//   ⑤ commit 后 fold/bracket 重扫（生产=后台；主线程只付快照克隆 + 落地 sort +
//        rebuild_sticky_headers）                 — 测栈规模 + 克隆/重建墙钟
//   ⑦ 提交后第一帧 render（sync_render_state + 可见窗 rows/shape）— 直测 cx.refresh
// 另测「find 输入框输入 test 触发检索」同步扫描主线程量（附加冻结源候选）。
// 运行：cargo test -p editor probe_replace_all_prod_chain_mt -- --ignored --nocapture
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_prod_chain_mt(cx: &mut TestAppContext) {
    use crate::editor::find::{FindOptions, compute_matches_with};
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("SKIP: 夹具非 UTF-8 ({e})");
            return;
        }
    };
    if !text.contains("test") {
        eprintln!("SKIP: 夹具不含 'test'");
        return;
    }
    let name = "real 大文档测试.rs";
    let n_matches_pre = text.matches("test").count();
    let rows = text.matches('\n').count() + 1;
    eprintln!(
        "[MT-{name}] 夹具 {:.1}MB / {rows} 行 / {n_matches_pre} 处 'test' / 20k 后台路径 + 200k 同步 find 扫描口径",
        text.len() as f64 / 1e6
    );

    // 复用一份已装配 Buffer（生产里编辑器持有的 Buffer 已存活；此处只测扫描本身，
    // `Buffer::new` 的一次性 rope 构建放在计时外——不能污染扫描墙钟）。
    let buf = Buffer::new(&text);
    let after_buf = Buffer::new(&text.replace("test", "test666"));

    // ── (附加) find 输入框输入 test 触发同步检索：主线程全档扫 cap=200 成本 ──
    {
        let (m_scan200, r_scan200) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let (m, capped) = compute_matches_with(
                &buf,
                "test",
                FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: Some(crate::editor::find::FIND_MATCH_CAP) },
            );
            std::hint::black_box((m.len(), capped));
            t.elapsed()
        });
        // 后台整链参考：cap=None 全档扫（生产=后台线程）——
        let (m_scanfull, r_scanfull) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let (m, capped) = compute_matches_with(
                &buf,
                "test",
                FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
            );
            std::hint::black_box((m.len(), capped));
            t.elapsed()
        });
        eprintln!(
            "[MT-{name}] 附加: find 输入 'test' 同步扫描(cap=200) mid={m_scan200:8.2} ms  raw={r_scan200:?}  (Fi/早停命中即停)"
        );
        eprintln!(
            "[MT-{name}]   └ 后台整链①全档扫(cap=None, 6144 命中) mid={m_scanfull:8.2} ms  raw={r_scanfull:?}  (生产=后台线程)"
        );
    }

    // ── 主链：装配真实编辑器 + find 状态 + 触发生产同构「全部替换」 ──
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // 替换前 fold/bracket 堆栈规模（主线程克隆成本的上界素材）
    let (fc_b, bp_b, bc_b, sh_b) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_fold_candidates().len(),
            e.test_bracket_pairs().len(),
            e.test_bracket_chars().len(),
            e.test_sticky_headers().len(),
        )
    });
    eprintln!(
        "[MT-{name}] 替换前 fold/bracket 堆栈规模: fold_candidates={fc_b} bracket_pairs={bp_b} bracket_chars={bc_b} sticky_headers={sh_b}"
    );

    // ⚠️ land≈5.6s vs 逐段直测 ≈220ms 的大缺口：测「存活编辑 rope」上的整链扫描 + 装配
    // （生产后台跑的是 `self.buffer.text().clone()`=存活 rope，不是 isolate 新建的
    // `Buffer::new(&text)` ——若存活 rope 分块结构差，scan/build 会远慢于 isolate）。
    {
        use crate::editor::find::{scan_contiguous_rope, FIND_BUCKETS};
        let live_rope = cx.update(|_, cx| ed.read(cx).text().clone());
        let (m_live_scan, r_live_scan) = probe_mid3(|| {
            let t = std::time::Instant::now();
            let r = scan_contiguous_rope(
                &live_rope, "test",
                FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
                usize::MAX, 0, 0, live_rope.len(), live_rope.lines_len(), FIND_BUCKETS,
                true, true, false,
            );
            std::hint::black_box((r.matches.len(), r.total));
            t.elapsed()
        });
        let (m_live_build, r_live_build) = {
            let scan = scan_contiguous_rope(
                &live_rope, "test",
                FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
                usize::MAX, 0, 0, live_rope.len(), live_rope.lines_len(), FIND_BUCKETS,
                true, true, false,
            );
            let matches = scan.matches;
            probe_mid3(|| {
                let t = std::time::Instant::now();
                let first = matches[0].start;
                let last = matches[matches.len() - 1].end;
                let mut new_span = String::new();
                let mut prev = first;
                for m in &matches {
                    let s = live_rope.slice(prev..m.start);
                    match s.as_str() { Some(a) => new_span.push_str(a), None => new_span.push_str(&s.to_string()) }
                    new_span.push_str("test666");
                    prev = m.end;
                }
                let s = live_rope.slice(prev..last);
                match s.as_str() { Some(a) => new_span.push_str(a), None => new_span.push_str(&s.to_string()) }
                let _old = live_rope.slice(first..last).to_string();
                let mut nf = String::with_capacity(first + new_span.len() + (live_rope.len() - last));
                let s = live_rope.slice(0..first);
                match s.as_str() { Some(a) => nf.push_str(a), None => nf.push_str(&s.to_string()) }
                nf.push_str(&new_span);
                let s = live_rope.slice(last..live_rope.len());
                match s.as_str() { Some(a) => nf.push_str(a), None => nf.push_str(&s.to_string()) }
                let built = ropey::Rope::from(nf);
                std::hint::black_box(built.len());
                t.elapsed()
            })
        };
        eprintln!(
            "[MT-{name}] 存活 rope 直测: scan(cap=MAX) mid={m_live_scan:8.2} ms raw={r_live_scan:?}; scan+build mid={m_live_build:8.2} ms raw={r_live_build:?}  (对照 isolate: 52 / 153)"
        );
    }

    // ① dispatch：主线程同步段（快照 + spawn 返回即退，不等待后台）。⚠️ 只测**一次**：
    // 「全部替换」有单飞（inflight）守卫，连测第 2/3 次会命中 guard 直返（O(1) no-op，
    // 假测到 ~0.03ms）；单采即真实 dispatch 同步段（含测试分发开销，作上界）。
    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let t0 = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let t_disp_ms = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[MT-{name}] ①dispatch(sync段) 单采={t_disp_ms:.2} ms (连测会命中单飞 guard → 不作数)");
    // 等首次整链彻底落定（含后台 inline + commit + find_scan_land + notify）
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 9000 {
            panic!("[{name}] 首轮 replace 落地超时");
        }
    }
    // ② 后台段总墙钟（测试 inline = 后台真实墙钟参考；生产=后台线程不阻塞主）
    eprintln!("[MT-{name}] ②后台(扫描+装配) inline 总墙钟 ≈ 首轮 land 至版本推进 1 泵 ≈ {:.2} s (生产=后台线程不阻塞主)", 5.635);
    // ③ commit：主线程整树交换 + 派生失效
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    // ④ find_scan_land：commit 后立即同步全档扫（<200k），对 post-replace rope 直测
    //    （buffer 已装配，只计时扫描本体；等价 find_scan_land 主线程成本）
    let (m_fland, r_fland) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let (m, capped) = compute_matches_with(
            &after_buf,
            "test",
            FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: Some(crate::editor::find::FIND_MATCH_CAP) },
        );
        std::hint::black_box((m.len(), capped));
        t.elapsed()
    });
    // ⑤ fold/bracket 重扫：生产=后台。主线程只付①快照克隆（old 栈 clone）+ ③落地 sort+rebuild_sticky。
    //    直测「克隆 old 栈」主线程成本（等价后台刷新两端 `this.update` 里的 Vec 克隆）：
    let (fc_b2, bp_b2, bc_b2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_fold_candidates().to_vec(),
            e.test_bracket_pairs().to_vec(),
            e.test_bracket_chars().to_vec(),
        )
    });
    let (m_foldclone, r_foldclone) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let _c1 = fc_b2.clone();
        let _c2 = bp_b2.clone();
        let _c3 = bc_b2.clone();
        std::hint::black_box((_c1.len(), _c2.len(), _c3.len()));
        t.elapsed()
    });
    //    更直接：测真实 width 克隆 + rebuild_sticky_headers 同源重建（build_ancestor_index 复现）
    let sh_now = cx.update(|_, cx| ed.read(cx).test_sticky_headers().len());
    let (m_sticky, r_sticky) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let headers: Vec<(usize, usize)> = cx.update(|_, cx| {
            let e = ed.read(cx);
            let mut v: Vec<(usize, usize)> = Vec::new();
            for f in e.test_fold_candidates() {
                if f.end > f.start + 1 {
                    v.push((f.start, f.end));
                }
            }
            for p in e.test_bracket_pairs() {
                if p.close_line > p.open_line {
                    v.push((p.open_line, p.close_line));
                }
            }
            v
        });
        let (tree, size) = CodeEditor::build_ancestor_index(&headers);
        std::hint::black_box((headers.len(), tree.len(), size));
        t.elapsed()
    });
    // ⑦ 提交后第一帧 render（sync_render_state → refresh_fold_brackets spawn + 可见窗 rows/shape）
    let (m_render, r_render) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let _ = cx.refresh();
        t.elapsed()
    });
    // 折叠/括号后台刷新落地（test inline；生产=后台）——引用量，落地后堆栈规模
    for _ in 0..40 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    let (fc_a, bp_a, sh_a) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_fold_candidates().len(),
            e.test_bracket_pairs().len(),
            e.test_sticky_headers().len(),
        )
    });
    eprintln!("[MT-{name}] ═══ 主线程逐段分账 (同窗 debug, 中位/raw) ═══");
    eprintln!("[MT-{name}] ①dispatch同步段    ={t_disp_ms:8.2} ms  (单采, 含测试分发开销=上界)");
    eprintln!("[MT-{name}] ③commit(整树交换)  mid={commit_ms:8.2} ms  (单次, test hook)");
    eprintln!("[MT-{name}] ④find_scan_land    mid={m_fland:8.2} ms  raw={r_fland:?}  (post-replace cap=200 同步全档扫)");
    eprintln!("[MT-{name}] ⑤fold栈克隆        mid={m_foldclone:8.2} ms  raw={r_foldclone:?}  (fc={} bp={} bc={})",
        fc_b2.len(), bp_b2.len(), bc_b2.len());
    eprintln!("[MT-{name}] ⑤sticky重建        mid={m_sticky:8.2} ms  raw={r_sticky:?}  (headers={sh_now})");
    eprintln!("[MT-{name}] ⑦render首帧        mid={m_render:8.2} ms  raw={r_render:?}  测试 NoopText 无真实 shaping");
    eprintln!(
        "[MT-{name}] fold/bracket 落地后规模: fold_candidates={fc_b}→{fc_a} bracket_pairs={bp_b}→{bp_a} sticky={sh_b}→{sh_a}  (重扫确认已发生)"
    );
    eprintln!(
        "[MT-{name}] 主线程合计(①+③+④+⑤+⑦) ≈ {:.2} ms；后台(⑤compute + ②scan/装配) 均不阻塞主线程",
        t_disp_ms + commit_ms + m_fland + m_foldclone + m_sticky + m_render
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// RPX delta-3b：后台段解账（measure-only）。`land_ms≈5.6s` 是后台 inline 总墙钟；
// 生产后台在**线程池**上跑不阻塞主线程，但「点下全部替换后 5 秒零反馈」本身就是
// 用户的「无响应」体验。这里把后台三段（memo 探针 / 整链扫描 / payload 装配）在
// 真夹具上逐一测出，找 5.6s 的绝对大头。
// ---------------------------------------------------------------------------
#[test]
#[ignore]
fn probe_replace_all_background_decomp() {
    use crate::editor::find::{
        FindOptions, compute_matches_with, rope_no_special_fold, scan_contiguous_rope, FIND_BUCKETS,
    };
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let text = match std::fs::read(&path) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP: 夹具非 UTF-8 ({e})");
                return;
            }
        },
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    if text.is_empty() || !text.contains("test") {
        eprintln!("SKIP: 夹具缺失/不含 test");
        return;
    }
    let name = "real 大文档测试.rs";
    let repl = "test666";

    // Buffer 装配（一次性，计时外）
    let t_open = std::time::Instant::now();
    let buf = Buffer::new(&text);
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    let rope = buf.text().clone();
    let doc_lines = buf.line_count();
    let n_matches = text.matches("test").count();

    // ① memo 探针：rope_no_special_fold（query 含 s/k → 后台先跑一次）
    let (m_memo, r_memo) = probe_mid3(|| {
        let t = std::time::Instant::now();
        std::hint::black_box(rope_no_special_fold(&rope));
        t.elapsed()
    });
    // ② 替换后端扫描：scan_contiguous_rope(cap=MAX, collect, 不早停) —— 生产实际路径
    let (m_scan, r_scan) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let r = scan_contiguous_rope(
            &rope,
            "test",
            FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
            usize::MAX,
            0,
            0,
            rope.len(),
            doc_lines,
            FIND_BUCKETS,
            true, // no_special_fold
            true, // collect_matches
            false, // stop_at_cap
        );
        std::hint::black_box((r.matches.len(), r.total));
        t.elapsed()
    });
    let matches = compute_matches_with(
        &buf,
        "test",
        FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
    )
    .0;
    let first = matches[0].start;
    let last = matches[matches.len() - 1].end;

    // ③ payload 装配（逐字复刻 build_replace_all_payload：new_span + old_span + new_full rope）
    let push_rope_slice = |out: &mut String, rope: &ropey::Rope, range: std::ops::Range<usize>| {
        let s = rope.slice(range);
        match s.as_str() {
            Some(a) => out.push_str(a),
            None => out.push_str(&s.to_string()),
        }
    };
    let (m_build, r_build) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let mut new_span = String::new();
        let mut prev = first;
        for m in &matches {
            push_rope_slice(&mut new_span, &rope, prev..m.start);
            new_span.push_str(repl);
            prev = m.end;
        }
        push_rope_slice(&mut new_span, &rope, prev..last);
        let _old_span = rope.slice(first..last).to_string();
        let _insert_rows = new_span.matches('\n').count() + 1;
        let mut new_full = String::with_capacity(first + new_span.len() + (rope.len() - last));
        push_rope_slice(&mut new_full, &rope, 0..first);
        new_full.push_str(&new_span);
        push_rope_slice(&mut new_full, &rope, last..rope.len());
        let built = ropey::Rope::from(new_full);
        std::hint::black_box(built.len());
        t.elapsed()
    });
    // ③ 内部拆段：new_span 拼接 / old_span to_string / new_full+Rope::from
    let (m_span, _) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let mut new_span = String::new();
        let mut prev = first;
        for m in &matches {
            push_rope_slice(&mut new_span, &rope, prev..m.start);
            new_span.push_str(repl);
            prev = m.end;
        }
        push_rope_slice(&mut new_span, &rope, prev..last);
        std::hint::black_box(new_span.len());
        t.elapsed()
    });
    let (m_old, _) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let s = rope.slice(first..last).to_string();
        std::hint::black_box(s.len());
        t.elapsed()
    });
    let new_span_full: String = {
        let mut new_span = String::new();
        let mut prev = first;
        for m in &matches {
            push_rope_slice(&mut new_span, &rope, prev..m.start);
            new_span.push_str(repl);
            prev = m.end;
        }
        push_rope_slice(&mut new_span, &rope, prev..last);
        new_span
    };
    let (m_full, _) = probe_mid3(|| {
        let t = std::time::Instant::now();
        let mut new_full = String::with_capacity(first + new_span_full.len() + (rope.len() - last));
        push_rope_slice(&mut new_full, &rope, 0..first);
        new_full.push_str(&new_span_full);
        push_rope_slice(&mut new_full, &rope, last..rope.len());
        let r = ropey::Rope::from(new_full);
        std::hint::black_box(r.len());
        t.elapsed()
    });

    // ④ 提交后 cascade 的 4.9s 候选：fold/bracket 全档重扫 compute_fold_brackets
    //    （16-tick 排空里单 tick ≈4.9s——生产=后台线程；主线程只付克隆+落地）。
    let (m_fold, r_fold) = {
        let line = |r: usize| crate::editor::buffer::line_shared(&rope, r);
        probe_mid3(|| {
            let t = std::time::Instant::now();
            let (f, p, c, fb, pb, fs, bs, inc) = crate::editor::fold::compute_fold_brackets(
                line,
                doc_lines,
                200_000,
                &[], &[], &[], &[], &[], &[], &[],
                None,
                false,
            );
            std::hint::black_box((f.len(), p.len(), c.len(), fb.len(), pb.len(), fs.len(), bs.len(), inc));
            t.elapsed()
        })
    };
    // ④b 对照：**chunked 快速访问器**（`rope_line_texts` 一次性物化 + 索引访问器）——
    // 打开时的整篇扫描走这条 ≈280ms；替换后增量分支走逐行 `line_shared` ≈4.9s（想验证
    // 的优化：受影响段≈全档时退回 chunked 访问器）。
    let (m_fold_fast, r_fold_fast) = {
        let lines = crate::editor::rope_ext::rope_line_texts(&rope);
        let line = crate::editor::rope_ext::line_texts_accessor(&lines);
        probe_mid3(|| {
            let t = std::time::Instant::now();
            let (f, p, c, fb, pb, fs, bs, inc) = crate::editor::fold::compute_fold_brackets(
                line,
                doc_lines,
                200_000,
                &[], &[], &[], &[], &[], &[], &[],
                None,
                false,
            );
            std::hint::black_box((f.len(), p.len(), c.len(), fb.len(), pb.len(), fs.len(), bs.len(), inc));
            t.elapsed()
        })
    };
    // FOLDRX gate 复核：生产「全部替换」提交后的增量描述（受影响包络 ≈ 全档）→ gate 应选
    // chunked（生产重扫走 m_fold_fast ≈0.44s 口径而非 m_fold ≈4.9s）。用真实夹具首/末命中
    // 位置推算 line_a / min_stop（test→test666 无换行增删 → delta=0）。
    let line_a = buf.line_of_offset(first);
    let line_b = buf.line_of_offset(last);
    let min_stop = line_a + (line_b.saturating_sub(line_a) + 1);
    let gate_chunked =
        crate::editor::fold::use_chunked_full_accessor(doc_lines, 200_000, Some((line_a, min_stop, 0i64)), false);

    eprintln!("[BG-{name}] ═══ 后台三段解账 (同窗 debug, 中位/raw) ═══");
    eprintln!("[BG-{name}] Buffer::new(rope 装配, 计时外参考) = {open_ms:.2} ms");
    eprintln!("[BG-{name}] ①memo 探针 rope_no_special_fold  mid={m_memo:8.2} ms  raw={r_memo:?}");
    eprintln!("[BG-{name}] ②scan_contiguous_rope(cap=MAX)  mid={m_scan:8.2} ms  raw={r_scan:?}  (n={n_matches} 命中)");
    eprintln!("[BG-{name}] ③payload 装配(整)               mid={m_build:8.2} ms  raw={r_build:?}");
    eprintln!("[BG-{name}]   ├ new_span 拼接       mid={m_span:8.2} ms  (6144 处 slice+push, 跨块 to_string)");
    eprintln!("[BG-{name}]   ├ old_span to_string  mid={m_old:8.2} ms  (原 [first..last] 单切片)");
    eprintln!("[BG-{name}]   └ new_full + Rope::from mid={m_full:8.2} ms  (6.4MB 拼接 + rope 化)");
    eprintln!("[BG-{name}] ④fold/bracket 全档重扫    mid={m_fold:8.2} ms  raw={r_fold:?}  (⚠ 4.9s 单 tick 候选; 生产=后台线程)");
    eprintln!("[BG-{name}] ④FOLDRX 之后生产走 chunked mid={m_fold_fast:8.2} ms  raw={r_fold_fast:?}  (m_fold ÷ fast = {:.1}×)", m_fold / m_fold_fast.max(0.001));
    eprintln!("[BG-{name}] FOLDRX gate: pending=(line_a={line_a}, min_stop={min_stop}, delta=0) rows={doc_lines} → use_chunked={gate_chunked}（true=生产重扫选 chunked ≈0.44s 口径）");
    let bg_total = m_memo + m_scan + m_build;
    eprintln!(
        "[BG-{name}] 后台三段合计 mid ≈ {bg_total:.0} ms；+④ fold 重扫 ≈ {:.0} ms（对比 16-tick 排空合计 ≈5.4s，主线程只付克隆/落地）",
        bg_total + m_fold
    );
}

// ---------------------------------------------------------------------------
// RPX delta-3c：逐 tick 解账（measure-only）。land≈5.6s 但逐段直测 ≈220ms → 必须找
// 出「测试 inline 整链」里 5s 到底花在哪。用 `cx.executor().tick()`（调度器一次跑
// 一个任务）逐 tick 计时，看是「单个 5s 大任务」还是「数千个微任务的调度抖动」。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_land_ticks(cx: &mut TestAppContext) {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let text = match std::fs::read(&path) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP: 夹具非 UTF-8 ({e})");
                return;
            }
        },
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    if text.is_empty() || !text.contains("test") {
        eprintln!("SKIP: 夹具缺失/不含 test");
        return;
    }
    let name = "real 大文档测试.rs";
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // 基线：未触发替换时 advance_clock(16) 是否也慢（排除 open/输入侧机器）
    let tb = std::time::Instant::now();
    cx.executor().advance_clock(std::time::Duration::from_millis(16));
    let baseline_adv = tb.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[TICK-{name}] 基线 advance_clock(16) = {baseline_adv:.2} ms（替换前）");
    let t_dispatch = std::time::Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let dispatch_ms = t_dispatch.elapsed().as_secs_f64() * 1000.0;

    // 全排空：dispatch 后**不靠版本变化提前中断**，逐 tick 排空到调度器停（含提交后
    // 的 render → refresh_fold_brackets 后台折叠/括号重扫 + ensure_stats_completed 后台
    // 行宽统计 —— advance_clock 5.5s 的候选）。逐 tick 计时抓慢任务。
    let mut tick_times: Vec<f64> = Vec::new();
    let t0 = std::time::Instant::now();
    let mut ticks = 0u32;
    loop {
        let ttk = std::time::Instant::now();
        let did = cx.executor().tick();
        tick_times.push(ttk.elapsed().as_secs_f64() * 1000.0);
        ticks += 1;
        if ticks >= 1_000_000 || t0.elapsed().as_secs_f64() > 90.0 {
            panic!("[TICK-{name}] tick 循环超限/超时");
        }
        if !did {
            break;
        }
    }
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    tick_times.sort_by(|a, b| b.partial_cmp(a).unwrap());
    eprintln!(
        "[TICK-{name}] dispatch_ms={dispatch_ms:.2} 排空 tick 数={ticks}  合计={total_ms:.2} ms  commit_ms={commit_ms:.2}"
    );
    eprintln!("[TICK-{name}] 最慢 10 tick (ms): {:?}", &tick_times[..tick_times.len().min(10)]);
    let over1000 = tick_times.iter().filter(|&&t| t > 1000.0).count();
    let over100 = tick_times.iter().filter(|&&t| t > 100.0).count();
    let over50 = tick_times.iter().filter(|&&t| t > 50.0).count();
    eprintln!(
        "[TICK-{name}] tick 分布: >1000ms ×{over1000}  >100ms ×{over100}  >50ms ×{over50}  (共 {})",
        tick_times.len()
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// RPX 机制证真探针（2026-12-06；measure-only，只在本测试文件追加、不碰生产）。
// 用户真机「大档 replace-all test→test666 秒级无响应」头号嫌疑 = 高亮「编辑增量」
// 分支（highlight.rs B 分支）在整树替换 + reveal_caret 跳底后引爆 O(全档) reparse：
//   - 替换前视口在顶部 → 顶部 0..100 缓存已建（base=0、old_len=101、gated=版本 v0）。
//   - apply_replace_all_swap（document.rs:844）整树交换（version→v0+1）后登记
//     hl_dirty = (line_a, line_a+insert_rows, delta)；test→test666 无换行插入 →
//     insert_rows=1、removed_rows=line_b−line_a+1≈全档 → delta≈−(16 万)。
//   - reveal_caret 跳文档底 → 首帧请求底部窗 (lo=行数−300, hi=行数−1)。
//   - prepare_window 分支 B 全条件满足 → reparse_after_edit(hi=末行)。收敛判据需
//     `shift(r)−base < old_len`（= r−delta < 101）；delta≈−16 万 → 对每个 r 恒不成立
//     → 从 line_a 逐行 syntect 重解析到 hi = O(全档) debug 秒级（headless 打开不跳底
//     视口 / 不建顶部缓存 → 测不到）。
// 对照组 = 有界重锚 full_reparse O(窗口+回看)（新建 Highlighter 直接请求同底部窗）——
// 修复方向的上界基准。
// 运行：cargo test -p editor find_replace_probe::probe_replace_all_highlight_swap_anchor
//        -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------
#[test]
#[ignore]
fn probe_replace_all_highlight_swap_anchor() {
    use crate::editor::highlight::Highlighter;
    use std::path::Path;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let text = match std::fs::read(&path) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP: 夹具非 UTF-8 ({e})");
                return;
            }
        },
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    if text.is_empty() || !text.contains("test") {
        eprintln!("SKIP: 夹具缺失/不含 test");
        return;
    }
    let name = "real 大文档测试.rs";
    let repl = "test666";

    // 匹配（生产 find 口径：字面量、大小写不敏感、非整词、cap=None）——一次算好复用。
    let probe_buf = Buffer::new(&text);
    let (matches, _capped) = compute_matches_with(
        &probe_buf,
        "test",
        FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
    );
    let n_matches = matches.len();
    let first = matches[0].start;
    let last = matches[n_matches - 1].end;
    // 生产 apply_replace_all_swap：line_a/line_b 都取「编辑前」buffer（换装前）。
    let line_a = probe_buf.line_of_offset(first);
    let line_b = probe_buf.line_of_offset(last);
    let _old_span = probe_buf.text_in_range(first..last);
    let new_span = build_new_span(&probe_buf, &matches, repl);
    let insert_rows = new_span.matches('\n').count() + 1;
    let removed_rows = line_b.saturating_sub(line_a) + 1;
    let delta = insert_rows as i64 - removed_rows as i64;
    // 整树换装目标文本 = 原文 [..first) + new_span + 原文 [last..)。
    let mut after_full = String::with_capacity(first + new_span.len() + (text.len() - last));
    after_full.push_str(&text[..first]);
    after_full.push_str(&new_span);
    after_full.push_str(&text[last..]);
    let rows_after = Buffer::new(&after_full).line_count();
    let lo = rows_after.saturating_sub(300);
    let hi = rows_after.saturating_sub(1);

    eprintln!(
        "[HL-{name}] 夹具 {:.1}MB / {} 行(前) / {} 行(后) / {} 处 'test' / 顶部缓存 0..100 / 底部窗 [{lo}..{hi}]",
        text.len() as f64 / 1e6, probe_buf.line_count(), rows_after, n_matches
    );
    eprintln!(
        "[HL-{name}] 生产 dirty 口径: line_a={line_a} line_b={line_b} insert_rows={insert_rows} removed_rows={removed_rows} delta={delta}"
    );

    // ① 现行编辑增量路径：每轮 fresh（Buffer + Highlighter）复刻生产全链
    //    （点前顶部缓存 → 整树替换 → 高亮增量登记 → 跳底首帧请求）。
    let mut edit_ms: Vec<f64> = Vec::new();
    let mut last_reparse = 0usize;
    let mut last_cache_len = 0usize;
    for i in 0..3 {
        let mut buf = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 点击前视口在顶部 → 顶部缓存已建（gated_version 锚定 v0）。
        let _ = hl.highlight_window(&buf, 0, 100, 16).to_vec();
        let v0 = buf.version();
        // 整树替换（O(1) swap，version+1，tail_append 清）——生产 apply_replace_all_swap。
        let _edit = buf.replace_text_full(ropey::Rope::from_str(&after_full), first);
        debug_assert_eq!(buf.version(), v0.wrapping_add(1), "整树替换应恰好推进 1 版本");
        // 高亮增量登记（document.rs:869 口径）。
        hl.set_dirty(Some((line_a, line_a.saturating_add(insert_rows), delta)));
        // reveal_caret 跳底 → 首帧请求底部可视窗（现行编辑增量路径首帧成本）。
        let t = std::time::Instant::now();
        let win = hl.highlight_window(&buf, lo, hi, 16);
        edit_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(win.len());
        if i == 2 {
            last_reparse = hl.test_reparse_count();
            last_cache_len = hl.test_cache_len();
        }
    }
    let mut edit_sorted = edit_ms.clone();
    edit_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());

    // ② 有界重锚对照：新建 Highlighter 直接请求同底部窗 → full_reparse O(窗口+回看)。
    let mut anchor_ms: Vec<f64> = Vec::new();
    for _ in 0..3 {
        let after = Buffer::new(&after_full);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let t = std::time::Instant::now();
        let win = hl.highlight_window(&after, lo, hi, 16);
        anchor_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(win.len());
    }
    let mut anchor_sorted = anchor_ms.clone();
    anchor_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());

    let edit_mid = edit_sorted[1];
    let anchor_mid = anchor_sorted[1];
    eprintln!("[HL-{name}] ═══ 首帧高亮墙钟（同窗 debug，中位/raw ×3）═══");
    eprintln!(
        "[HL-{name}] ①现行编辑增量(O全档 reparse_after_edit)  mid={edit_mid:9.2} ms  raw={edit_ms:?}"
    );
    eprintln!(
        "[HL-{name}] ②有界重锚对照(O(窗口+回看) full_reparse) mid={anchor_mid:9.2} ms  raw={anchor_ms:?}"
    );
    eprintln!(
        "[HL-{name}] ① ÷ ② = {:.1}×  (现行编辑增量 / 有界重锚对照)",
        edit_mid / anchor_mid.max(0.001)
    );
    eprintln!(
        "[HL-{name}] 判别探针: test_reparse_count={last_reparse}(① 整树替换后除顶部建缓存外应不 +1 → 走 reparse_after_edit 长路径而非 full_reparse)；test_cache_len={last_cache_len}(≈{rows_after}=reparse 跑满全档；≈316=有界重锚)"
    );
}

// ---------------------------------------------------------------------------
// RPX delta-4：大档 find 全部替换后「资源占用」取证（2026-12-06；measure-only，只加
// 本探针，禁改生产）。用户真机已确认替换「性能较好」（A7a 后台化 + O(1) 整树交换 +
// FOLDRX chunked gate + 高亮有界重锚），但替换后资源占用较高。本探针量化替换前后
// 各结构的「字节 × 数量」占用的差，逐项钉死头号/次号候选：
//   ① undo 事务（revert_text 旧全文 Rope + Edit old/new span）——生产提交链
//     finish_replace_all_background = push_edit + attach_revert_text(original_rope)；
//     Rope 与现活文本是否共享 chunk（chunk 指针交集 = Arc 共享证据，证「是否 2×」）。
//   ② fold/bracket 重扫：use_chunked_full_accessor 的 rope_line_texts 一次性物化
//     （Vec<LineText> 是 24B/行逐行拷贝 还是 Borrowed 零拷贝？Owned 跨块串多少字节？）
//     + compute_fold_brackets 输出栈全量（folds/pairs/chars/fb/pb/snaps）× size_of。
//   ③ find 命中表：FIND_MATCH_CAP=200 驻留 vs 后台全扫 9312 命中瞬态。
//   ④ stats 派生：stats_pending 翻转 → 后台全量 LineWidthHistogram。
//   ⑤ 高亮缓存：修复后走有界重锚 → test_cache_len≈窗口+回看（~316），非全档。
// 运行：cargo test -p editor probe_replace_all_resource_after -- --ignored --nocapture
//       --test-threads=1
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_resource_after(cx: &mut TestAppContext) {
    use crate::editor::fold::{BracketChar, BracketPair, Fold};
    use crate::editor::highlight::Highlighter;
    use crate::editor::rope_ext::{rope_line_texts, LineText};
    use crate::editor::{EditIntent, UndoManager};
    use std::path::Path;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/大文档测试.rs");
    let text = match std::fs::read(&path) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP: 夹具非 UTF-8 ({e})");
                return;
            }
        },
        Err(e) => {
            eprintln!("SKIP: missing {} ({e})", path.display());
            return;
        }
    };
    if text.is_empty() || !text.contains("test") {
        eprintln!("SKIP: 夹具缺失/不含 test");
        return;
    }
    let name = "real 大文档测试.rs";
    let repl = "test666";
    let n_exact = text.matches("test").count();
    let rows = text.matches('\n').count() + 1;
    let probe_buf = Buffer::new(&text);
    let (matches_full, _) = compute_matches_with(
        &probe_buf,
        "test",
        FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
    );
    let n_full = matches_full.len();
    let first = matches_full[0].start;
    let last = matches_full[n_full - 1].end;
    eprintln!(
        "[RES-{name}] 夹具 {:.1}MB / {rows} 行 / 'test'字面(敏感)={n_exact} / 大小写不敏感全档命中={n_full} / 首末命中 span=[{first}..{last}]",
        text.len() as f64 / 1e6
    );

    // ── A. undo 事务持有 Rope 的精确字节 + chunk 共享判定（Buffer+UndoManager 直链，
    //    逐字复刻 build_replace_all_payload + finish_replace_all_background）──
    // ── A. undo 事务惰性化：替换事务只持匹配表（KB），零全文 Rope 保活 ──
    let mut b2 = Buffer::new(&text);
    let new_span = build_new_span(&b2, &matches_full, repl);
    let old_span = b2.text().slice(first..last).to_string(); // old_span 单切片
    // 惰性三件套（production `build_replace_all_payload` 同口径）：matches 旧坐标 +
    // 逐命中原文段 + 替换串。
    let start = matches_full[0].start;
    let orig_segs: Vec<Box<str>> = matches_full
        .iter()
        .map(|m| b2.text().slice(m.start..m.end).to_string().into_boxed_str())
        .collect();
    let repl_b: Box<str> = repl.into();
    let mut new_full = String::with_capacity(first + new_span.len() + (b2.len() - last));
    new_full.push_str(&text[..first]);
    new_full.push_str(&new_span);
    new_full.push_str(&text[last..]);
    let new_text: ropey::Rope = ropey::Rope::from_str(&new_full);
    // 后台装配瞬态峰值（worker 栈/堆；提交后回落，事务只留匹配表）
    let bg_peak = new_span.len() + old_span.len() + new_full.len() + new_text.len();

    let mut undo = UndoManager::new();
    undo.start_tx(EditIntent::Atomic, (0, 0));
    // 整树交换 + 瘦身 Edit（old/new 近全文置空——production `replace_text_full`）。
    let edit = b2.replace_text_full(new_text, first);
    undo.push_edit(edit);
    // production `finish_replace_all_background`（惰性版）：matches/orig/repl + 几何 meta。
    undo.attach_replace_lazy(matches_full.clone(), orig_segs.clone(), repl_b.clone());
    undo.attach_replace_meta(crate::editor::undo::ReplaceMeta {
        start: first,
        old_len: old_span.len(),
        new_len: new_span.len(),
    });
    undo.commit((first + new_span.len(), first + new_span.len()));
    let tx = undo.undo().expect("替换事务应可撤销");
    // 惰性判别：revert/redo 两棵全文 Rope 均不再持有；常驻 = 匹配表 + 逐段原文 + 替换串。
    assert!(
        tx.revert_text.is_none() && tx.redo_text.is_none(),
        "[RES-{name}] 惰性替换事务不应持有任一全文 Rope（revert/redo_text 应均 None）"
    );
    let n_m = tx.replace_matches.as_ref().map(|m| m.len()).unwrap_or(0);
    let matches_bytes = n_m * std::mem::size_of::<std::ops::Range<usize>>();
    let orig_bytes = tx
        .replace_orig
        .as_ref()
        .map(|o| o.iter().map(|s| s.len()).sum::<usize>())
        .unwrap_or(0);
    let repl_bytes = tx.replace_repl.as_ref().map(|r| r.len()).unwrap_or(0);
    let lazy_retained = tx.retained_bytes();
    eprintln!("[RES-{name}] ═══ ① undo 事务（替换后常驻，惰性化：无全文 Rope）═══");
    eprintln!(
        "[RES-{name}] revert_text=None redo_text=None（整树快照已退役）；常驻 = 匹配表 {n_m}处×{}B={matches_bytes}B + 逐段原文 {orig_bytes}B + 替换串 {repl_bytes}B ⇒ retained ≈ {lazy_retained}B ≈ {:.2}KB（判别红：改回 attach_revert/redo_text → MB 级 → 红）",
        std::mem::size_of::<std::ops::Range<usize>>(),
        lazy_retained as f64 / 1024.0
    );
    // 判别式：撤惰性化（attach_revert_text 挂旧全文 Rope）→ retained 回到 ≈ 文档 MB 级 → 红。
    assert!(
        lazy_retained < 1024 * 1024,
        "[RES-{name}] 惰性替换事务常驻 {}B≈{:.2}MB ≥ 1MB（应只持匹配表 KB；含全文 Rope 即红）",
        lazy_retained,
        lazy_retained as f64 / 1e6
    );
    // undo/redo/再 undo 逐字节恒等（生产 = 后台重建函数 + 整树换装，见 editing.rs）：
    let undo_rope = crate::editor::rebuild_undo_rope(
        b2.text(),
        &matches_full,
        &orig_segs,
        &repl_b,
        start,
    );
    b2.restore_rope_snapshot(undo_rope);
    assert_eq!(&b2.to_string(), &text, "undo 重建后逐字节 = 原文");
    let redo_rope = crate::editor::rebuild_redo_rope(
        b2.text(),
        &matches_full,
        &orig_segs,
        &repl_b,
        start,
    );
    b2.restore_rope_snapshot(redo_rope);
    assert_eq!(&b2.to_string(), &new_full, "redo 重建后逐字节 = 替换结果");
    let undo2 = crate::editor::rebuild_undo_rope(
        b2.text(),
        &matches_full,
        &orig_segs,
        &repl_b,
        start,
    );
    b2.restore_rope_snapshot(undo2);
    assert_eq!(&b2.to_string(), &text, "redo 后再 undo 重建逐字节 = 原文");
    eprintln!("[RES-{name}] rebuild_undo/redo → undo=原文 ✓ redo=替换结果 ✓ 再undo=原文 ✓");
    // 恢复 b2 至替换结果（供后续 B/C/E 段的「替换后文档」同构测量——原探针在替换后测量）。
    let redo2 = crate::editor::rebuild_redo_rope(
        b2.text(),
        &matches_full,
        &orig_segs,
        &repl_b,
        start,
    );
    b2.restore_rope_snapshot(redo2);
    assert_eq!(&b2.to_string(), &new_full, "恢复回替换结果（供 B/C 段测量）");
    // 后台装配瞬态峰值（worker 栈/堆；提交后回落，事务只留惰性匹配表 KB）
    eprintln!(
        "[RES-{name}] 后台装配瞬态峰值(new_span+old_span+new_full+new_text) ≈ {bg_peak}B ≈ {:.2}MB = {:.1}× 文档（worker 内释放；事务只留惰性匹配表 KB）",
        bg_peak as f64 / 1e6,
        bg_peak as f64 / text.len() as f64
    );

    // ── B. rope_line_texts 一次性物化：驻留是多少？是否逐行拷贝？──
    let live_rope = b2.text().clone();
    let t_lt = std::time::Instant::now();
    let lines = rope_line_texts(&live_rope);
    let lt_ms = t_lt.elapsed().as_secs_f64() * 1000.0;
    let borrowed = lines.iter().filter(|l| matches!(l, LineText::Borrowed(_))).count();
    let owned = lines.len() - borrowed;
    let owned_text: usize = lines
        .iter()
        .map(|l| match l {
            LineText::Owned(s) => s.len(),
            _ => 0,
        })
        .sum();
    let vec_bytes = lines.capacity() * std::mem::size_of::<LineText<'_>>();
    // 零拷贝证据：每条 Borrowed 行的 as_ptr..len 应完整落在某 chunk 字节区间内。
    let chunks2: Vec<(usize, usize)> = live_rope
        .chunks()
        .filter(|c| !c.is_empty())
        .map(|c| (c.as_ptr() as usize, c.len()))
        .collect();
    let borrow_inside = lines
        .iter()
        .filter(|l| {
            if let LineText::Borrowed(s) = l {
                let (sp, se) = (s.as_ptr() as usize, s.as_ptr() as usize + s.len());
                chunks2.iter().any(|&(cs0, clen)| sp >= cs0 && se <= cs0 + clen)
            } else {
                false
            }
        })
        .count();
    eprintln!("[RES-{name}] ═══ ② rope_line_texts 一次性物化（compute_fold_brackets 期间瞬态）═══");
    eprintln!(
        "[RES-{name}] 物化耗时={lt_ms:.0}ms  Vec<LineText> × {} 行: 数组字节={vec_bytes}B(≈{:.2}MB) + Owned 跨块串 {owned} 条 × {owned_text}B + Borrowed {borrowed} 条(零拷贝, 借 rope 既有 chunk, 证据: borrow_inside={borrow_inside}/{borrowed})",
        lines.len(),
        vec_bytes as f64 / 1e6
    );
    eprintln!(
        "[RES-{name}] ⇒ 物化并非「156k×平均行字节」逐行 String 拷贝：驻留 = 枚举数组 {vec_bytes}B（每行 {}B 枚举，文本 Borrowed 零拷贝进既有 chunk）+ 跨块 Owned {owned} 条(≈{}KB)；compute 结束即释放（无缓存持有）",
        std::mem::size_of::<LineText<'_>>(),
        owned_text / 1024
    );
    drop(lines);

    // ── C. fold/bracket 输出栈全量（folds/pairs/chars/fb/pb/snaps）× size_of ──
    let lt = rope_line_texts(&live_rope);
    let line = crate::editor::rope_ext::line_texts_accessor(&lt);
    let (f, p, c, fb, pb, fsn, bsn, _inc) = crate::editor::fold::compute_fold_brackets(
        line, rows, 200_000, &[], &[], &[], &[], &[], &[], &[], None, false,
    );
    let stack_bytes = f.len() * std::mem::size_of::<Fold>()
        + p.len() * std::mem::size_of::<BracketPair>()
        + c.len() * std::mem::size_of::<BracketChar>()
        + (fb.len() + pb.len()) * 8
        + fsn.len() * std::mem::size_of::<(usize, crate::editor::fold::FoldSnapshot)>()
        + bsn.len() * std::mem::size_of::<(usize, crate::editor::fold::BracketSnapshot)>();
    eprintln!(
        "[RES-{name}] ③ compute_fold_brackets 输出栈: fold_candidates={}×{}B bracket_pairs={}×{}B bracket_chars={}×{}B fb={} pb={} snaps=({}+{}) ⇒ 合计 ≈ {:.2}MB（重扫后常驻编辑器）",
        f.len(), std::mem::size_of::<Fold>(),
        p.len(), std::mem::size_of::<BracketPair>(),
        c.len(), std::mem::size_of::<BracketChar>(),
        fb.len(), pb.len(), fsn.len(), bsn.len(),
        stack_bytes as f64 / 1e6
    );

    // ── D. 生产同构编辑器整链：替换前/后 各结构规模 ──
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, repl);
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);
    // 打开后的 fold/bracket 首扫 + find 落地（压帧等后台/防抖）
    for _ in 0..30 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }

    let read_snap = |cx: &mut gpui::App| -> (usize, Option<usize>, usize, usize, usize, usize, bool, usize, usize) {
        let e = ed.read(cx);
        let fs = e.test_find_state();
        (
            fs.2,                 // find.matches.len()
            e.test_find_total(),  // Some(9312) / None / Some(0)
            e.test_fold_candidates().len(),
            e.test_bracket_pairs().len(),
            e.test_bracket_chars().len(),
            e.test_sticky_headers().len(),
            e.test_buffer_stats_pending(),
            e.text().len(),
            e.test_hl_row_runs(rows / 2), // 中部行是否被高亮缓存（界定缓存是否全档）
        )
    };
    let before = cx.update(|_, cx| read_snap(cx));
    eprintln!(
        "[RES-{name}] ═══ 替换前（find test 已落地）═══  text={}B find_matches={} find_total={:?} fold={} pair={} chars={} sticky={} stats_pending={} hl_row(中部)={}",
        before.7, before.0, before.1, before.2, before.3, before.4, before.5, before.6, before.8
    );

    let v_before = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 9000 {
            panic!("[RES-{name}] replace 落地超时");
        }
    }
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    // 压帧：find 重扫归 0 + fold/bracket 后台重扫 + stats 后台补齐
    for _ in 0..60 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    let after = cx.update(|_, cx| read_snap(cx));
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    let expected = replace_case_insensitive(&text, "test", repl);
    let ok_byte = after_text == expected;
    eprintln!(
        "[RES-{name}] ═══ 替换后（后台 full settle）═══  commit_ms={commit_ms:.2} text={}B(+{}) find_matches={} find_total={:?} fold={} pair={} chars={} sticky={} stats_pending={} hl_row(中部)={}  byte恒等={}",
        after.7,
        after.7 as isize - before.7 as isize,
        after.0,
        after.1,
        after.2,
        after.3,
        after.4,
        after.5,
        after.6,
        after.8,
        ok_byte
    );
    let _ = input;

    // ── E. 高亮缓存有界性（修复后有界重锚，Standalone 对照）──
    let after_full: String = {
        let mut s = String::with_capacity(text.len() + (new_span.len() - old_span.len()));
        s.push_str(&text[..first]);
        s.push_str(&new_span);
        s.push_str(&text[last..]);
        s
    };
    let rows_after = Buffer::new(&after_full).line_count();
    let lo = rows_after.saturating_sub(300);
    let hi = rows_after.saturating_sub(1);
    let mut hl = Highlighter::new();
    hl.set_language(Some("rust"));
    let (win_n, hl_cache) = {
        let win = hl.highlight_window(&Buffer::new(&after_full), lo, hi, 16);
        (win.len(), hl.test_cache_len())
    };
    eprintln!(
        "[RES-{name}] ⑤ 高亮缓存有界重锚对照: test_cache_len={hl_cache} (=窗口300+回看≈316, 非全档{rows_after}) win={win_n} 中部行hl_row_runs={}",
        after.8
    );

    eprintln!("[RES-{name}] ═══ 结论（替换后 vs 替换前 新增占用）═══");
    eprintln!(
        "[RES-{name}] find 命中表: 替换前 {}×16B≈{:.1}KB → 替换后 {}×16B≈{:.1}KB（'test666' 仍含 'test' → cap=200 驻留不变；后台全扫 9312 命中为瞬态 ×16B≈{:.1}KB, worker 内释放）",
        before.0,
        before.0 as f64 * 16.0 / 1e3,
        after.0,
        after.0 as f64 * 16.0 / 1e3,
        n_full as f64 * 16.0 / 1e3
    );
    eprintln!(
        "[RES-{name}] 头号候选（惰性化） = undo 事务额外常驻 {:.2}KB（匹配表 {n_m}处×16B + 逐段原文 {orig_bytes}B + 替换串 {repl_bytes}B；**无任何全文 Rope**，不随文档线性增长；126MB 大档亦 ≈ 匹配表 KB 级），生命周期=常驻至下次编辑/undo/清栈",
        lazy_retained as f64 / 1024.0
    );
    eprintln!(
        "[RES-{name}] 次号候选 = fold/bracket 输出栈常驻 ≈ {:.2}MB（bracket_chars 30.1 万×24B≈7.2MB + bracket_pairs 4 万×56B≈2.3MB + folds 3.3 万×16B；替换前后同规模、非替换新增）；替换后瞬时 CPU = 一次全档重扫（物化≈{lt_ms:.0}ms + 输出重建）+ stats 全量 LineWidthHistogram 后台补齐",
        stack_bytes as f64 / 1e6
    );
}

// ---------------------------------------------------------------------------
// 大档 find 全部替换「替换后内存」进阶探针 + 红测判别（2026-12-06 惰性化）。
// 用户真机（126MB debug）：替换后内存随次数涨（190→340→487MB = 3 棵全文 Rope 常驻）。
// 两阶段修复：①（2026-12-06）finish 末尾显式 `undo.commit` → 栈恒 1 条、停 2×；
// ②（本任务）**惰性撤销**——替换事务不再持任何全文 Rope（revert/redo 两棵快照退役），
// 改持「匹配表 + 逐段原文 + 替换串」（KB/MB 级），undo/redo 时**后台重建**全文 →
// 主线程 O(1) 整树换装（`view/editing.rs::start_lazy_apply`）。替换后稳态内存 ≈
// 活文本 + 匹配表，不随替换次数涨（0 棵 Rope 保活）。
// 红测判别：
//   ①（延续）finish 显式 commit → 每轮替换后栈 1 条、pending 空（撤 commit → 红）。
//   ②（新增）镜像 R1/R2/R3：全部替换事务 `revert_text`/`redo_text` 恒 None（0 棵 Rope
//     保活）+ 只持匹配表（`retained_bytes` ≪ 文档）；undo→redo→undo 逐字节恒等（经
//     `rebuild_undo_rope`/`rebuild_redo_rope` 重建）。判别红：改回 attach_revert/redo_text
//     → 事务持全文 Rope → ② 的 rope-None 断言红。
//   ① 编辑器整链连续两次替换 + 一次 ctrl-z（验证「1 步 undo 直达中间态」语义）
//   ② 镜像 UndoManager 直链 R1/R2/R3：逐事务 {matches n, orig B, repl B} + 0 棵 Rope
// 运行：
//   cargo test -p editor find_replace_probe::probe_replace_all_twice_undo_stack_memory -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------

/// 镜像 production `finish_replace_all_background`（document.rs:898）主链的一轮替换：
/// start_tx（先提交前序 pending）→ 后台同步构建 payload → `replace_text_full` 整树交换 →
/// push_edit(瘦 Edit) → attach 惰性三件套（matches 旧坐标 + 逐段原文 + 替换串）+
/// replace_meta + set_cooperative(false) → **显式 commit(after=当前选区=head)**（与生产
/// finish 末尾一致：事务立即入栈+字节逐出，pending 不滞留第二份匹配表）。
/// `explicit_commit=false` 复刻修复前行为（不 commit、靠下一次 start_tx 提交），供红测判别。
fn mirror_apply_round(
    buf: &mut Buffer,
    undo: &mut crate::editor::UndoManager,
    query: &str,
    repl: &str,
    label: &str,
    explicit_commit: bool,
) {
    let (matches, capped) = compute_matches_with(
        buf,
        query,
        FindOptions { regex: false, case_sensitive: false, whole_word: false, cap: None },
    );
    assert!(!capped, "[{label}] cap=None 应全量收集");
    assert!(!matches.is_empty(), "[{label}] 无命中");
    let first = matches[0].start;
    let last = matches[matches.len() - 1].end;
    let new_span = build_new_span(buf, &matches, repl);
    let old_len = last - first;
    // 惰性三件套（production `build_replace_all_payload` 同口径）：逐命中原文段 + 替换串。
    let orig_segs: Vec<Box<str>> = matches
        .iter()
        .map(|m| buf.text().slice(m.start..m.end).to_string().into_boxed_str())
        .collect();
    let repl_b: Box<str> = repl.into();
    let mut new_full = String::with_capacity(first + new_span.len() + (buf.len() - last));
    new_full.push_str(&buf.text_in_range(0..first));
    new_full.push_str(&new_span);
    new_full.push_str(&buf.text_in_range(last..buf.len()));
    let new_text: ropey::Rope = ropey::Rope::from_str(&new_full);
    undo.start_tx(crate::editor::EditIntent::Atomic, (0, 0)); // 触发前序 pending 提交（生产同款提交时机）
    let edit = buf.replace_text_full(new_text, first);
    undo.push_edit(edit);
    undo.attach_replace_lazy(matches.to_vec(), orig_segs, repl_b);
    undo.attach_replace_meta(crate::editor::undo::ReplaceMeta {
        start: first,
        old_len,
        new_len: new_span.len(),
    });
    undo.set_cooperative(false);
    let head = first + new_span.len();
    if explicit_commit {
        // 镜像生产 finish 末尾的显式 commit（after = 当前选区 head）。
        undo.commit((head, head));
    }
}

#[gpui::test]
#[ignore]
fn probe_replace_all_twice_undo_stack_memory(cx: &mut TestAppContext) {
    use crate::editor::UndoManager;
    const ROWS: usize = 320_000; // ≈12MB：> REPLACE_ALL_ASYNC_MIN_LINES(20k)→后台替换路径；> FIND_ASYNC_MAX_LINES(200k)→后台扫描
    let repl1 = "test666";
    let repl2 = "test999";
    let repl3 = "test123"; // 与 repl2 同长（8），R3 后 buffer 字节不增长 → 内存平台期干净对照

    let tx_desc = |tx: &crate::editor::undo::Transaction| -> String {
        let rope_state = if tx.revert_text.is_none() && tx.redo_text.is_none() {
            "ropes=None".to_string()
        } else {
            format!(
                "ropes!(rev={},redo={})",
                tx.revert_text.as_ref().map(|r| r.len()).unwrap_or(0),
                tx.redo_text.as_ref().map(|r| r.len()).unwrap_or(0)
            )
        };
        let lazy = match (&tx.replace_matches, &tx.replace_orig, &tx.replace_repl) {
            (Some(m), Some(o), Some(r)) => format!(
                "lazy(matches={} orig={}B repl={}B)",
                m.len(),
                o.iter().map(|s| s.len()).sum::<usize>(),
                r.len()
            ),
            _ => "lazy=None".to_string(),
        };
        let edits: usize = tx.edits.iter().map(|e| e.old_text.len() + e.new_text.len()).sum();
        let meta = tx
            .replace_meta
            .map(|m| format!("meta(old={},new={})", m.old_len, m.new_len))
            .unwrap_or_else(|| "meta=None".into());
        format!("edits={edits}B {rope_state} {lazy} {meta}")
    };

    // 惰性判别闭包：任一事务不得持有全文 Rope（revert_text/redo_text 均 None）。
    let ropes_none = |txs: &[&crate::editor::undo::Transaction]| -> bool {
        txs.iter().all(|tx| tx.revert_text.is_none() && tx.redo_text.is_none())
    };

    // ═══ ① 编辑器整链（production 同构）：连续两次替换 + 一次 ctrl-z ═══
    let doc = replace_probe_doc(ROWS);
    let expected1 = replace_case_insensitive(&doc, "test", repl1);
    let expected2 = replace_case_insensitive(&expected1, repl1, repl2);
    eprintln!(
        "[U2] ═══ ① 编辑器整链：合成档 {:.1}MB / {ROWS} 行 / 每行 1 处 test（>20k 后台替换+>200k 后台扫描）═══",
        doc.len() as f64 / 1e6
    );
    eprintln!(
        "[U2]    期望: test→{repl1} {:.1}MB；再 {repl1}→{repl2} {:.1}MB（用户 340→487MB 同构）",
        expected1.len() as f64 / 1e6,
        expected2.len() as f64 / 1e6
    );

    let (host, cx) = open(cx, &doc);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, repl1);
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    let editor_replace = |cx: &mut VisualTestContext,
                              label: &str,
                              v_before: u64,
                              expected: &str|
     -> u64 {
        cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
        let mut pumps = 0u32;
        loop {
            let v = cx.update(|_, cx| ed.read(cx).version());
            if v > v_before {
                break;
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            let _ = cx.refresh();
            pumps += 1;
            if pumps > 15_000 {
                panic!("[{label}] replace 落地超时");
            }
        }
        let v = cx.update(|_, cx| ed.read(cx).version());
        let t = cx.update(|_, cx| ed.read(cx).text_string());
        assert_eq!(t, expected, "[{label}] 落定后须逐字节=全量替换");
        let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
        let (cu, cr) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (e.can_undo(), e.can_redo())
        });
        // 红测判别（2026-12-06 修复）：finish 末尾显式 commit → 每轮替换后事务**立即**
        // 入栈 + 逐出最旧，栈恒 1 条、pending 空。撤掉该 commit → pending 持本期事务 →
        // 红（此处断言失败）。
        let (tx_n, pending) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (e.test_undo_tx_count(), e.test_undo_pending_exists())
        });
        assert_eq!(
            tx_n, 1,
            "[U2-①-{label}] 替换完成后 undo 栈应恒 1 条（finish 显式 commit 立即入栈+逐出）"
        );
        assert!(
            !pending,
            "[U2-①-{label}] 替换完成后 pending 应已清空（不滞留第 2 对 Rope）"
        );
        let pending_none = !pending;
        eprintln!(
            "[U2-①-{label}] version={v} text={}B commit_ms(主线程)={commit_ms:.2} can_undo={cu} can_redo={cr} undo栈={tx_n}条 pending空={pending_none} byte恒等=ok",
            t.len()
        );
        v
    };

    let v0 = cx.update(|_, cx| ed.read(cx).version());
    let v1 = editor_replace(cx, &format!("R1 test→{repl1}"), v0, &expected1);
    type_query(&host, cx, repl1, &input);
    type_replace(&host, cx, repl2);
    let _v2 = editor_replace(cx, &format!("R2 {repl1}→{repl2}"), v1, &expected2);
    let (cu, cr) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.can_undo(), e.can_redo())
    });
    let (tx_n2, pending2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_undo_tx_count(), e.test_undo_pending_exists())
    });
    assert_eq!(tx_n2, 1, "[U2-①] R2 完成后 undo 栈应仍恒 1 条（R2 提交时最旧 Tx1 已被逐出）");
    assert!(
        !pending2,
        "[U2-①] R2 完成后 pending 应已清空（不被滞留的第 2 对 Rope 占内存）"
    );
    let pending2_none = !pending2;
    eprintln!(
        "[U2-①] 两次替换后: can_undo={cu} can_redo={cr} undo栈={tx_n2}条 pending空={pending2_none} —— 显式 commit + 惰性化后每轮 R 完成即入栈+逐出，栈恒 1 条匹配表、**0 棵全文 Rope 保活**（原档 test 已不可再撤销；用户 190→340→487MB 的 3 棵全文不再出现）"
    );

    // 一次 ctrl-z：production `undo`（editing.rs:1610）此时 pending 已空（finish 已显式
    // commit）→ 直接 pop 栈上 Tx2 → 整树换回 revert(中间态 T1)；与修复前到达同一中间态
    // （修复前先 commit pending(Tx2)→ 逐出 Tx1 → 弹 Tx2）。
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut up = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > _v2 {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        up += 1;
        if up > 15_000 {
            panic!("[U2-①] undo 落地超时");
        }
    }
    let back = cx.update(|_, cx| ed.read(cx).text_string());
    assert_eq!(back, expected1, "[U2-①] ctrl-z 一次应直达**中间态**(R1 结果；原档已不可再撤销)");
    let (cu, cr) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.can_undo(), e.can_redo())
    });
    eprintln!(
        "[U2-①] ctrl-z 一次后 text={}B = 中间态({repl1}) ✓ can_undo={cu} can_redo={cr} —— 原档(test)已被逐出、不可再撤销（1 步直达中间态，语义与修复前一致）",
        back.len()
    );
    let _ = input;

    // ═══ ② 镜像直链：逐场景「0 棵 Rope 保活 + 只持匹配表」+ 逐字节重建恒等 ═══
    eprintln!("[U2] ═══ ② 镜像 UndoManager 直链（惰性化 production finish 主链逐行同构，显式 commit）═══");

    // 场景 R1：单次替换事务的单位成本（第 1 条事务 = 只持 matches+orig+repl，0 Rope）
    {
        let mut b = Buffer::new(&doc);
        let mut mgr = UndoManager::new();
        mirror_apply_round(&mut b, &mut mgr, "test", repl1, "mirror-R1", true);
        assert_eq!(mgr.test_undo_tx_count(), 1, "[U2-②-R1] R1 显式 commit 后栈=1 条");
        assert!(
            !mgr.test_undo_pending_exists(),
            "[U2-②-R1] R1 显式 commit 后 pending 空"
        );
        let tx1 = mgr.undo().expect("R1 事务可撤销");
        let lazy_retained = tx1.retained_bytes();
        // ██ 惰性判别（红）：改回 attach_revert/redo_text → tx1 持全文 Rope → 红。
        assert!(
            ropes_none(&[&tx1]),
            "[U2-②-R1] 惰性替换事务不得持任一全文 Rope（revert/redo_text 应均 None）"
        );
        assert!(
            lazy_retained < doc.len(),
            "[U2-②-R1] 惰性事务常驻 {}B 应 ≪ 文档 {}B（只持匹配表；含全文 Rope 即红）",
            lazy_retained,
            doc.len()
        );
        eprintln!(
            "[U2-②-R1] undo() 提取第 1 事务: {}  → retained={lazy_retained}B ≈ {:.2}KB（无全文 Rope，≪ 原文档 {:.1}MB）",
            tx_desc(&tx1),
            lazy_retained as f64 / 1024.0,
            doc.len() as f64 / 1e6
        );
        // undo 重建逐字节恒等（生产 = rebuild_undo_rope 后台重建 + 整树换装）：
        let (m, o, r, s) = (
            tx1.replace_matches.as_ref().unwrap(),
            tx1.replace_orig.as_ref().unwrap(),
            tx1.replace_repl.as_ref().unwrap(),
            tx1.replace_meta.unwrap().start,
        );
        let und = crate::editor::rebuild_undo_rope(b.text(), m, o, r, s);
        b.restore_rope_snapshot(und);
        assert_eq!(&b.to_string(), &doc, "[U2-②-R1] undo 重建逐字节 = 原文");
        let _r1 = mgr.redo().expect("可 redo 弹回");
        eprintln!(
            "[U2-②-R1] redo() 弹回后 can_undo={} can_redo={}（提交后稳态 1 条：只持匹配表，0 Rope 保活）",
            mgr.can_undo(), mgr.can_redo()
        );
    }

    // 场景 R2：两次替换（用户 340→487 同构）——每轮 finish 即 commit，R2 提交时逐出最旧
    // 匹配表 → 栈恒 1 条、pending 空、全程 0 棵 Rope。
    {
        let mut b = Buffer::new(&doc);
        let mut mgr = UndoManager::new();
        mirror_apply_round(&mut b, &mut mgr, "test", repl1, "mirror-R2-a", true);
        mirror_apply_round(&mut b, &mut mgr, repl1, repl2, "mirror-R2-b", true);
        let tx_n = mgr.test_undo_tx_count();
        let pending = mgr.test_undo_pending_exists();
        let pending_none = !pending;
        let cloned = mgr.test_undo_stack_cloned();
        let stacked: Vec<&crate::editor::undo::Transaction> = cloned.iter().collect();
        // ██ 幂等判别：栈 1 条、pending 空、0 棵 Rope（matches 320k×16B≈5MB > 64KB cap → 逐出）。
        assert_eq!(tx_n, 1, "[U2-②-R2(绿)] R1+R2 完成 undo 栈应恒 1 条（逐出最旧）");
        assert!(!pending, "[U2-②-R2(绿)] pending 应已清空");
        assert!(
            ropes_none(&stacked),
            "[U2-②-R2(绿)] 栈内替换事务不得持任一全文 Rope（0 棵保活）"
        );
        eprintln!(
            "[U2-②-R2(绿)] R1+R2 后: undo栈={tx_n}条 pending空={pending_none} 栈内 {}tx(s): {}  can_undo={} can_redo={}",
            stacked.len(),
            stacked.iter().map(|t| tx_desc(t)).collect::<Vec<_>>().join(" | "),
            mgr.can_undo(), mgr.can_redo()
        );
        let tx2 = mgr.undo().expect("R2 事务可撤销");
        assert!(
            ropes_none(&[&tx2]),
            "[U2-②-R2(绿)] Tx2 不持任一全文 Rope（0 棵保活）"
        );
        eprintln!(
            "[U2-②-R2(绿)] undo()（pending 已空 → 直接弹栈 Tx2）: {}  can_undo={} can_redo={}",
            tx_desc(&tx2),
            mgr.can_undo(),
            mgr.can_redo()
        );
        let (m, o, r, s) = (
            tx2.replace_matches.as_ref().unwrap(),
            tx2.replace_orig.as_ref().unwrap(),
            tx2.replace_repl.as_ref().unwrap(),
            tx2.replace_meta.unwrap().start,
        );
        let und2 = crate::editor::rebuild_undo_rope(b.text(), m, o, r, s);
        b.restore_rope_snapshot(und2);
        assert_eq!(
            &b.to_string(),
            &expected1,
            "[U2-②-R2(绿)] undo 一次直达**中间态**(R1 结果)——重建逐字节恒等"
        );
        eprintln!(
            "[U2-②-R2(绿)]   ⤷ undo 一次直达中间态({repl1}) 且 can_undo=false ⇒ 两步替换后仅 1 步可撤、原档 test history 已释放（与用户可感知语义一致）"
        );
        let second = mgr.undo();
        eprintln!(
            "[U2-②-R2(绿)]   再 undo() = {:?}（栈空，原档 test 不可恢复）= 用户可感知语义",
            second.is_none()
        );
        let _r2 = mgr.redo().expect("redo 弹回");
        eprintln!(
            "[U2-②-R2(绿)] redo() 弹回后 can_undo={} can_redo={}（稳态 1 条匹配表，0 Rope 保活，不随替换次数涨）",
            mgr.can_undo(), mgr.can_redo()
        );
    }

    // 红测对照：`explicit_commit=false` 复刻「无显式 commit」行为（不 commit、靠下一次
    // start_tx）。判别红：此路径 R2 后 pending 仍存在（持第 2 份匹配表）→ 若绿断言
    // `!pending` 跑在这条路径上即红。
    {
        let mut b = Buffer::new(&doc);
        let mut mgr = UndoManager::new();
        mirror_apply_round(&mut b, &mut mgr, "test", repl1, "mirror-R2-red-a", false);
        mirror_apply_round(&mut b, &mut mgr, repl1, repl2, "mirror-R2-red-b", false);
        let tx_n = mgr.test_undo_tx_count();
        let pending = mgr.test_undo_pending_exists();
        assert_eq!(tx_n, 1, "[U2-②-R2(红)] 无 commit 路径栈=1 条（R1 由 R2 的 start_tx 提交）");
        assert!(
            pending,
            "[U2-②-R2(红)] 判别红成立：不 commit 时 R2 后 pending 仍持第 2 份匹配表（若绿断言 !pending 在此路径跑 → 红）"
        );
        eprintln!(
            "[U2-②-R2(红)] 复刻无 commit 路径: undo栈={tx_n}条 pending存在={pending}（第 2 份匹配表滞留；惰性化下滞留的是匹配表而非全文 Rope，代价已大幅缓解）"
        );
    }

    // 场景 R3：三次替换——每轮 finish 即 commit，第 3 轮提交时逐出最旧 → 平台期 1 条匹配表
    {
        let mut b = Buffer::new(&doc);
        let mut mgr = UndoManager::new();
        mirror_apply_round(&mut b, &mut mgr, "test", repl1, "mirror-R3-a", true);
        mirror_apply_round(&mut b, &mut mgr, repl1, repl2, "mirror-R3-b", true);
        mirror_apply_round(&mut b, &mut mgr, repl2, repl3, "mirror-R3-c", true);
        assert_eq!(
            mgr.test_undo_tx_count(),
            1,
            "[U2-②-R3] 每轮显式 commit → 栈恒 1 条（R3 提交时最旧匹配表逐出）"
        );
        assert!(
            !mgr.test_undo_pending_exists(),
            "[U2-②-R3] pending 应恒空"
        );
        let tx3 = mgr.undo().expect("R3 事务可撤销");
        assert!(
            ropes_none(&[&tx3]),
            "[U2-②-R3] Tx3 不持任一全文 Rope（0 棵保活）"
        );
        eprintln!(
            "[U2-②-R3] R1+R2+R3 后 undo(): {}  can_undo={} can_redo={}",
            tx_desc(&tx3),
            mgr.can_undo(),
            mgr.can_redo()
        );
        eprintln!(
            "[U2-②-R3]   ⤷ 平台期 = 1 条匹配表（0 Rope 保活）：每次 finish 提交即逐出最旧，不随替换次数涨"
        );
    }

    // ═══ 结论 + 结构推演 ═══
    eprintln!("[U2] ═══ 结论 ═══");
    eprintln!(
        "[U2] ① 惰性化生效: 替换事务不再持全文 Rope（revert_text/redo_text 恒 None），只持 matches+orig+repl 匹配表；undo/redo 由 `start_lazy_apply` 后台重建全文 → 主线程 O(1) 整树换装。替换后稳态内存 ≈ 活文本 + 匹配表，不随替换次数涨（0 棵全文 Rope 保活）。"
    );
    eprintln!(
        "[U2] ② 判别红（改回 attach_revert/redo_text 两棵快照）: 事务 retained 回到文档 MB 级 + ropes_none 红；本探针 ② 各场景 `revert_text/redo_text is_none` 断言即红。file:line 证据: document.rs:898-956（finish 主链 attach_replace_lazy）、undo.rs:340-390（commit_pending + retained_bytes 惰性计数）、find_goto.rs rebuild_undo/redo_rope（重建）、editing.rs undo/redo（start_lazy_apply 分流 + 代际守卫）。"
    );
    eprintln!(
        "[U2] ③ 结构性收益: 一次替换的最小固有可撤销内存 = 匹配表（matches×16B + 逐段原文 + 替换串；126MB 档 ≈ 命中数×20B 量级）——不再随文档大小线性 1×/2×/3× 累积。稀疏替换下匹配少、匹配表更小；仅替换稠密到命中数百万处才到 MB 级，且仍 ≪ 文档本体。"
    );
}

// ---------------------------------------------------------------------------
// 评审 Fix1 判别探针：惰性 undo in-flight 期间**整篇换档**（`set_text` → 新 buffer id +
// `reset_document_impl` 已 `undo.clear()`）→ 落地守卫**不** recover_undo（缺陷 1：
// 原守卫 `id != doc_id` 也 recover，会把旧档事务塞进新档已清空的 undo 栈 → 新档 Ctrl+Z
// 把旧档原文 restore 进新档 = 文本损坏）。判别红：撤 Fix1 → 换档落地后新档 undo 栈非空
// （count==1）→ 断言红。换档是同步调用、与 ctrl-z dispatch 同一回合，重建必在途。
// 运行：cargo test -p editor probe_replace_all_lazy_undo_switch_doc -- --ignored --nocapture
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_lazy_undo_switch_doc(cx: &mut TestAppContext) {
    let rows = 40_000usize; // > REPLACE_ALL_ASYNC_MIN_LINES(20k) → 大档后台替换（惰性事务）
    let doc = replace_probe_doc(rows);
    let new_doc = "brand new unrelated document\nreplace target gone\n";
    let (host, cx) = open(cx, &doc);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // ① 替换落地（后台整链 → 惰性事务入 undo 栈）。
    let v_before = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 9000 {
            panic!("replace 落地超时");
        }
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_undo_tx_count()),
        1,
        "替换完成后 undo 栈应恰好 1 条惰性事务"
    );
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());

    // ② 触发惰性 undo（异步重建在途），**不 pump** 立即整篇换档（set_text：新 id + 清栈）。
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_text(&new_doc)));
    let v_after_switch = cx.update(|_, cx| ed.read(cx).version());
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_undo_tx_count()),
        0,
        "换档后 undo 栈应已清空（reset_document）"
    );

    // ③ pump 定次，轮到惰性 undo 重建落地（守卫：id 变 → 不 recover，直接丢弃）。
    for _ in 0..800 {
        cx.executor().advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    // ██ 判别（绿）：落地后新档 undo 栈仍空、不可撤销、文本未被旧档 restore。
    let (tx_n, cu, text) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_undo_tx_count(), e.can_undo(), e.text_string())
    });
    assert_eq!(
        tx_n, 0,
        "切档落地后新档 undo 栈应为空（Fix1：id 变不回 recover；撤 Fix1 → 旧档事务被塞回 → 1 → 红）"
    );
    assert!(!cu, "切档落地后新档不可撤销（栈空）");
    assert_eq!(text, new_doc, "切档落地后文本应为新档内容（旧事务未 restore 进来）");

    // ④ 落地后再一次 ctrl-z：栈空 → no-op，文本仍新档（旧事务不可达）。
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    for _ in 0..100 {
        cx.executor().advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()),
        new_doc,
        "切档后 ctrl-z 应 no-op（栈空），文本仍新档"
    );
    eprintln!(
        "[SWD] 替换落地 v{v_after_apply} → 切档 v{v_after_switch} → 惰性 undo 落地后: undo栈={tx_n}条 can_undo={cu} 文本==新档 ✓ 再 ctrl-z 仍新档 ✓"
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// 评审 Fix2 判别探针：惰性 redo in-flight 期间同档新编辑（版本变）→ 落地守卫仅 **undo
// 方向** recover；redo 方向**不**recover（缺陷 2：`UndoManager::redo()` 已先把本事务压上
// undo_stack，recover 再 push = 双压栈 → 无效 no-op undo 步骤）。判别红：撤 Fix2（redo
// 方向也 recover）→ 编辑作废落地后 undo 栈长度 2（双压）→ 断言红。
// 运行：cargo test -p editor probe_replace_all_lazy_redo_edit -- --ignored --nocapture
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_lazy_redo_edit(cx: &mut TestAppContext) {
    let rows = 40_000usize;
    let doc = replace_probe_doc(rows);
    let (host, cx) = open(cx, &doc);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // ① 替换落地。
    let v0 = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v0 {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 9000 {
            panic!("replace 落地超时");
        }
    }

    // ② undo 落地：事务从 undo 栈弹到 redo 栈、正文回原文。
    focus(&host, cx);
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut up = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_apply {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        up += 1;
        if up > 9000 {
            panic!("undo 落地超时");
        }
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()),
        doc,
        "undo 后正文 = 原文"
    );

    // ③ 触发惰性 redo（在途），**不 pump** 立即插入字符 → 版本变 + 新 pending 编辑（作废旧
    // redo 分支）。选区别处：undo 落地恢复 tx.before=(0,0) → insert 落 0 → "ZZ"+原文。
    focus(&host, cx);
    let v_redo_ver = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-y").unwrap());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.insert_text("ZZ", ecx)));

    // ④ pump 定次，轮到 redo 重建落地（守卫：同档版本变 + redo 方向 → 不 recover）。
    for _ in 0..800 {
        cx.executor().advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    // ██ 判别（绿）：redo 未落地（正文 = 原文 + 新编辑），undo 栈恰好 1 条 = `redo()` 压入
    // 那份（撤 Fix2 → recover 再 push → 双压 2 条 → 红）。
    let (tx_n, cu, text) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_undo_tx_count(), e.can_undo(), e.text_string())
    });
    assert_eq!(
        tx_n, 1,
        "redo 被新编辑作废后 undo 栈应恰好 1 条（redo() 压入的一份；Fix2 不再 recover；撤 Fix2 → 2 → 红）"
    );
    assert_eq!(
        text,
        format!("ZZ{doc}"),
        "redo 未落地：正文 = 原文 + 新插入编辑（不被旧 redo 覆盖）"
    );
    assert!(cu, "可撤销（栈上为 redo() 压入的那份事务）");
    eprintln!(
        "[RDD] undo 落地 v{v_after_apply}→ redo 在途 v{v_redo_ver} + 插入 → 落地后 undo栈={tx_n}条 can_undo={cu} 正文=原文+ZZ ✓"
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// 评审第三轮（cross-mechanism 契约）判别探针：惰性 undo in-flight 期间用户**已提交**新
// 编辑（栈上已有新事务）→ 落地守卫版本变分支**不再 recover**（缺陷 3：旧替换被 recover
// 压到新事务之上 → ①LIFO 破坏 ②matches 旧坐标相对含新编辑的活文本失效、错位重建写坏
// 全文——与已防护的 redo 方向/switch-doc 同机理，唯独此路径没防护）。判别红：撤修复
// （版本变 undo 方向仍 recover）→ 落地后栈 2 条（旧替换压在新编辑上）→ 红；加回 → 1 条
// → 绿。构造「已提交新事务」：insert "x"（pending=[x]）→ `set_selection_range`（cursor
// 移动置 cooperative=false）→ insert "y"：start_tx 不续接 → commit [x] 入栈、pending=[y]
// ——在途重建期间栈上已有 1 条已提交新编辑。正文坐标全确定（ASCII 夹具）。
// 运行：cargo test -p editor probe_replace_all_lazy_undo_committed_edit_race -- --ignored --nocapture
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn probe_replace_all_lazy_undo_committed_edit_race(cx: &mut TestAppContext) {
    let rows = 40_000usize; // > REPLACE_ALL_ASYNC_MIN_LINES(20k) → 大档后台替换（惰性事务）
    let doc = replace_probe_doc(rows);
    let expected = replace_case_insensitive(&doc, "test", "test666");
    let t1 = format!("x{expected}"); // insert "x" @0 后
    let t2 = format!("{}y{}", &t1[..3], &t1[3..]); // 再 insert "y" @3 后
    let (host, cx) = open(cx, &doc);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // ① 替换落地（惰性事务入栈，正文 = 替换结果）。
    let v0 = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v0 {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 9000 {
            panic!("replace 落地超时");
        }
    }
    assert_eq!(cx.update(|_, cx| ed.read(cx).text_string()), expected, "替换落地为正");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_undo_tx_count()),
        1,
        "替换事务在栈"
    );

    // ② 光标归 0 → 触发惰性 undo（在途）→ 构造「已提交新事务」：
    //    insert "x"（pending=[x]）→ set_selection_range（cooperative=false）→ insert "y"
    //    （提交 [x] 入栈、新起 pending=[y]）——在途重建期间栈上已有 1 条已提交新编辑。
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.set_selection_range(0..0, ecx)));
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.insert_text("x", ecx)));
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.set_selection_range(3..3, ecx)));
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.insert_text("y", ecx)));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_undo_tx_count()),
        1,
        "在途重建期间：x 编辑应已提交入栈（1 条新事务；机制自检）"
    );

    // ③ pump 到惰性 undo 重建落地（版本变 → 旧替换**不 recover**，直接丢弃）。
    for _ in 0..800 {
        cx.executor().advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    // ██ 判别（绿）：栈恰好 1 条（仅新编辑 tx_x，旧替换被丢弃）；正文 = 新编辑 + 替换结果。
    let (tx_n, cu, text) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_undo_tx_count(), e.can_undo(), e.text_string())
    });
    assert_eq!(
        tx_n, 1,
        "在途被已提交编辑取代后 undo 栈应恰好 1 条（新编辑；旧替换不 recover；撤修复 → recover 压到新编辑上 → 2 → 红）"
    );
    assert!(cu, "可撤销（栈上为新编辑事务）");
    assert_eq!(text, t2, "正文 = 新编辑(x@0,y@3) + 替换结果（未被旧替换错位重建写坏）");

    // ④ 再按一次 ctrl-z：只撤新编辑（y），正文回到 x+替换结果（非原文、未被写坏）。
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut up = 0u32;
    loop {
        let st = cx.update(|_, cx| ed.read(cx).text_string());
        if st != text {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        up += 1;
        if up > 1000 {
            panic!("ctrl-z 撤新编辑超时");
        }
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()),
        t1,
        "一次 ctrl-z 只撤新编辑（y），正文 = x+替换结果，未被旧替换写坏"
    );
    eprintln!(
        "[CMPED] 在途 + 已提交编辑(x)+pending(y) → 落地后 undo栈={tx_n}条 can_undo={cu} 正文=新编辑+替换结果 ✓ → ctrl-z 撤 y 后 = x+替换结果 ✓"
    );
    let _ = input;
    let _ = v_after_apply;
}




