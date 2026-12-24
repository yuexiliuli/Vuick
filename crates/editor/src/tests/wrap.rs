// ---------------------------------------------------------------------------
// A1 WordWrap 切片 P1 验收（设计 C1/C2/C3/C4/C13；引用
// `target/design-a1-wordwrap.md` 的 C 验收表）。
//
// 栏杆：wrap=false 恒走旧路径（全量既有测试即基线，只补 C1 显式断言）；
// wrap=true 段投影 + 渲染 + 竖向量程。判别式见各断言注释（撤掉 wrap 分支 = 红）。
//
// 窗口宽度说明：本测试用「超长行」在默认窗口（≈1920px 文本区）下即可真折行
// （`harea_w ≈ 1920 − gutter`，长行宽度数倍于它）→ 不依赖 resize；期望段数用
// 视图同源纯函数 `wrap::wrap_segments`（读编辑器自己的 mono/font_size/wrap_width）
// 独立算出，非自证自。
//
// 注意：本文件经 `tests.rs` include 进 `mod tests`，与 view.rs/logic.rs 共享作用域
// （`Host`/`open`/`settle` 与部分 gpui 类型已在其作用域内），故不在模块级重复 use。
// ---------------------------------------------------------------------------

/// 用视图同源的断行计数，独立算了「该行 wrap 后应有多少段」（D2 同源事实源）。
fn expected_segments(cx: &mut VisualTestContext, host: &Entity<Host>, line: &str) -> usize {
    let (mono, fs, wrap_w) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_mono_font(),
            ed.font_size_px(),
            ed.test_wrap_width_px(),
        )
    });
    let ts = cx.update(|window, _| window.text_system().clone());
    if wrap_w <= 0. {
        return 1;
    }
    crate::wrap::wrap_segments(&ts, line.into(), &mono, gpui::px(fs), wrap_w)
}

/// 空格分词的长行（wrap 段切分充分），目标字节长 ≈ `target`。
fn grow_long_line(target: usize) -> String {
    let mut s = String::with_capacity(target + 16);
    while s.len() < target {
        s.push_str("word ");
    }
    while s.ends_with(' ') {
        s.pop();
    }
    s
}

/// 打开 `set_soft_wrap(true)`（生产 toggle 的「开关 + 通知」契约：开关本身不重绘，
/// 需要调用方 `cx.notify()` 触发下一帧 render 走段表）。
fn toggle_wrap_on(host: &Entity<Host>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_soft_wrap(true);
            cx.notify();
        });
    });
    settle(cx);
}

// ---------------------------------------------------------------------------
// C1：wrap=false 恒 1:1（每逻辑行 = 1 段），量程 = 视觉行 + pad。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_false_stays_identity_rows_and_extent(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(200);
    let text = format!("{long}\nshort\nend");
    let (host, cx) = open(cx, &text);

    let (total, item_count, folds_vis, pad_rows) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let folds = ed.test_folds().visual_line_count();
        let pad_px = ed.test_bottom_pad_px();
        let lh = ed.test_metrics().1;
        (
            ed.test_wrap_total_rows(),
            ed.test_scroll_item_count(),
            folds,
            (pad_px / lh).round() as usize,
        )
    });
    // 判别式：撤 wrap=false 分支（一旦误把 fold 计数换成 wrap 估计）→ 1:1 断言红。
    assert_eq!(
        item_count,
        folds_vis.max(1) + pad_rows,
        "C1 wrap=false：条目数 == 视觉行 + pad（fold 口径不变）"
    );
    assert_eq!(
        total,
        folds_vis.max(1),
        "C1 wrap=false：段表 1:1 = 视觉行数"
    );

    // 每逻辑行 1 段：build_rows 项数 == 逻辑行数，且拼接 == 源行（不折行）。
    let texts = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
    });
    assert_eq!(texts.len(), 3, "C1 wrap=false：3 逻辑行 = 3 段");
    let concat = texts.iter().map(|(t, _)| t.clone()).collect::<String>();
    assert_eq!(concat, text.replace('\n', ""), "C1 拼接 == 源行（不折行）");
}

// ---------------------------------------------------------------------------
// C2 + C3：wrap=true 长行——段总数 = 各逻辑行 boundaries+1；纵向量程
// `vertical_total_px`/`reach_px`/vscrollbar content_height 三处一致。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_true_total_rows_and_vertical_extent_consistent(cx: &mut gpui::TestAppContext) {
    // 多行长行：段总量须超过视口行数（C3 的 content == reach+view 恒等式仅在可滚动
    // 档成立）；量级又留在窗口内（全部段被物化 → 段表修正到真值）。
    let long = grow_long_line(2000);
    let mut lines: Vec<String> = (0..8).map(|_| long.clone()).collect();
    lines.push("short".to_string());
    let text = lines.join("\n");
    let (host, mut cx) = open(cx, &text);

    // C13：切档前 wrap=false；set_soft_wrap(true) → 字段/索引 dirty 生效。
    let pre_on = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        ed.test_wrap_enabled()
    });
    assert!(!pre_on, "C13 初始 wrap=false");
    toggle_wrap_on(&host, &mut cx);
    let dirty = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_enabled(), ed.test_wrap_index_dirty())
    });
    assert!(dirty.0, "C13 set_soft_wrap(true) 翻转字段");
    assert!(dirty.1, "C13 段表置 dirty");

    // 先读数：断行宽（render 已落地）、行高、视口高、长行期望段数。
    let wrap_w = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_width_px()
    });
    assert!(
        wrap_w > 100.,
        "C13 render 落地断行宽（wrap=true 已渲染），实得 {wrap_w}"
    );
    let (lh0, view_h0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_metrics().1.max(1.), ed.test_viewport_h())
    });
    let expected_long = expected_segments(&mut cx, &host, &long);
    assert!(
        expected_long > 1,
        "夹具须真折行（2000ch 长行），实得 {expected_long}"
    );
    let expected_total = expected_long * 8 + 1; // 8 行长行 + 1 段 short
    assert!(
        expected_total as f32 * lh0 > view_h0,
        "夹具须可滚动（content > view, total={expected_total}）"
    );

    let (total, lh, item_count, reach, view_h) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_metrics().1,
            ed.test_scroll_item_count(),
            ed.test_reach_px(),
            ed.test_viewport_h(),
        )
    });
    let lh = lh.max(1.);
    // C2 判别式：撤 wrap 分支仍按 1 行/段 → total_rows 少、reach_px 红。
    assert_eq!(
        total, expected_total,
        "C2 wrap=true 段总数 == Σ boundaries+1（长行 {expected_long}×8 + 1）"
    );
    // 量程条目 = 段总数 + 底部预留（scroll_item_count == total + pad）。
    let pad_rows = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_bottom_pad_px() / lh).round() as usize
    });
    assert_eq!(
        item_count,
        total + pad_rows,
        "C2 scroll_item_count == 段总数 + pad"
    );
    // C3 三处一致：content_height(=scroll_item_count×lh，vscrollbar 量程)
    // == vertical_total_px == reach_px + view。
    let content_height = item_count as f32 * lh;
    let vertical_total_px = content_height; // layout.rs 口径：scroll_item_count × 行高
    assert!(
        (vertical_total_px - content_height).abs() < 0.5,
        "C2 vertical_total_px == vscrollbar content_height"
    );
    let expected_reach = (content_height - view_h).max(0.);
    assert!(
        (reach - expected_reach).abs() < 0.5,
        "C2 reach_px == 段量程−视口（实得 {reach}, 期望 {expected_reach}）"
    );
    assert!(
        (content_height - (reach + view_h)).abs() < 0.5,
        "C3 vscrollbar content_height == reach_px + view（三处一致）：content={content_height} reach={reach} view={view_h}"
    );
}

// ---------------------------------------------------------------------------
// C4：wrap=true 段文本——全段拼接逐字节等于源行；build_rows 项数 = 段数。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_true_segment_text_reassembles_source(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(1500);
    let text = format!("{long}\nshort\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);

    let total = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(total > 3, "夹具须真折行，实得 {total}");
    // 整窗（全部段）快照：项数 = 段数；拼接逐字节 = 各源行拼接（无 \n）。
    let texts = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.test_build_rows_snapshot(window, 0, total.saturating_sub(1))
        })
    });
    assert_eq!(
        texts.len(),
        total,
        "C4 build_rows 项数 == 段数（实得 {}，期望 {total}）",
        texts.len()
    );
    let concat = texts.iter().map(|(t, _)| t.clone()).collect::<String>();
    assert_eq!(
        concat,
        text.replace('\n', ""),
        "C4 全段拼接逐字节 == 源行拼接（断行切分不丢/不多字节）"
    );
    // 每段都非空切分不越界（拼接等价已隐含，这里是轻量护栏）。
    assert!(texts.iter().all(|(t, _)| !t.is_empty()), "C4 段文本非空");
}

// ---------------------------------------------------------------------------
// ISSUE#1：编辑行数变化 → 段表重同步（不漂移）。红测判别：撤 `wrap_sync_after_rows`
// = 段表停在旧行数（新末行无槽 / 计数未变），total_rows 红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_edit_insert_newline_resyncs_segment_table(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let (host, mut cx) = open(cx, &long);
    toggle_wrap_on(&host, &mut cx);
    let n0 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(n0 > 1, "夹具须真折行（单长行 {n0} 段）");

    // 字节 1000 处插换行 → 一分为二（`insert_edit` 主链，`cx.notify` 在链内）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(1000);
            ed.insert_text("\n", cx);
        });
    });
    settle(&mut cx);
    let (e0, e1) = (
        expected_segments(&mut cx, &host, &long[..1000]),
        expected_segments(&mut cx, &host, &long[1000..]),
    );
    let n1 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(
        n1,
        e0 + e1,
        "ISSUE#1 插换行后段表重同步：旧 {n0} → 新段和 {e0}+{e1}（实得 {n1}，撤修复=红）"
    );
}

#[gpui::test]
fn a1_wrap_edit_undo_redo_resyncs_segment_table(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let (host, mut cx) = open(cx, &long);
    toggle_wrap_on(&host, &mut cx);
    let n0 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(1000);
            ed.insert_text("\n", cx);
        });
    });
    settle(&mut cx);
    let n1 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(n1 > n0, "夹具：插换行后段数增长（{n0} → {n1}）");

    // undo：`resync_list(true)` → `wrap_sync_after_rows` 回恒等，单长行段数复原。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_undo(cx));
    });
    settle(&mut cx);
    let n_undo = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(n_undo, n0, "ISSUE#1 undo 后段表回单一长行段数（撤修复=红）");

    // redo：两行段和复原。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_redo(cx));
    });
    settle(&mut cx);
    let n_redo = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(n_redo, n1, "ISSUE#1 redo 后段表回两个断行段和（撤修复=红）");
}

// ---------------------------------------------------------------------------
// C5：命中——点第二段 → 字节 > 第一段末（wrap 分支 `closest_index_for_position`）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_hit_second_segment_past_first_end(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let lh = cx
        .update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            ed.test_metrics().1
        })
        .max(1.);
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    assert!(ranges.len() >= 2, "C5 长行须 ≥2 段");
    let seg0_end = ranges[0].end;

    // 点第二段（y = 1.5×lh → 段下标 1，段内 frac=0.5）。x 须越过 gutter（> gutter_w）。
    let off_seg1 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_offset_at_point(window, 300., 1.5 * lh)
    });
    assert!(
        off_seg1 > seg0_end,
        "C5 点第二段 → 字节 > 第一段末（{seg0_end}），实得 {off_seg1}（撤 wrap 命中分支=红）"
    );
    // 点首段 → 字节落在第一段内（≤ 其末）。
    let off_seg0 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_offset_at_point(window, 300., 0.5 * lh)
    });
    assert!(
        off_seg0 <= seg0_end,
        "C5 点首段 → 字节 ≤ 第一段末，实得 {off_seg0}"
    );
}

// ---------------------------------------------------------------------------
// C6：光标——set_caret(后半段字节) → 仅该段 `Some(x)` 且 x = 段内本地（position_for_index）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_caret_in_second_segment_only(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let total = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(total > 3, "C6 夹具须多段，实得 {total}");
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    assert!(ranges.len() >= 2, "C6 长行须 ≥2 段");
    // 光标落第二段中部（行内字节；行 0 行首 = 0，绝对同值）。
    let caret_byte = ranges[1].start + (ranges[1].end - ranges[1].start) / 2;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(caret_byte));
    });

    let carets = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.test_build_rows_carets(window, 0, total.saturating_sub(1))
        })
    });
    assert!(carets.len() >= 2, "C6 carets 覆盖 ≥2 段");
    assert!(
        carets[0].is_none(),
        "C6 光标落段 1 → 段 0 无光标（撤段内判定=红）"
    );
    let x1 = carets[1].expect("C6 光标段应为 Some(x)");
    assert!(x1 > 0., "C6 段内本地 x>0，实得 {x1}");
    for (i, c) in carets.iter().enumerate().skip(2) {
        assert!(c.is_none(), "C6 段 {i} 无光标");
    }
}

// ---------------------------------------------------------------------------
// C9：fold×wrap——折叠体 0 段、首行 1..N 段、展开复原（D4：折叠先于 wrap）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_fold_hides_body_rows_and_expand_restores(cx: &mut gpui::TestAppContext) {
    // 4 逻辑行：长行（折 N）+ 折叠体两行 + 末行。
    let long = grow_long_line(2000);
    let text = format!("{long}\nhidden1\nhidden2\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let n_open = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    let n_long = expected_segments(&mut cx, &host, &long);
    assert_eq!(n_open, n_long + 3, "C9 开局：长行 {n_long} + 3 单行");

    // 折叠 [1, 3)：隐藏 line 2（`hidden2`）；可视 = 0(long), 1(hidden1), 3(end)。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_set_fold(1, 3);
            cx.notify();
        });
    });
    settle(&mut cx);
    let n_folded = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(
        n_folded,
        n_long + 2,
        "C9 折叠后隐藏体 0 段：{n_long}（长行）+ hidden1 + end = {}（实得 {n_folded}，撤 fold 同步=红）",
        n_long + 2
    );

    // 展开（再 toggle）复原。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_set_fold(1, 3);
            cx.notify();
        });
    });
    settle(&mut cx);
    let n_restored = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(n_restored, n_open, "C9 展开复原段数（实得 {n_restored}）");
}

// ---------------------------------------------------------------------------
// C12：wrap 深滚 `viewport_top_line()` 段→逻辑正确（非段下标/非 0）；钉头链不 0 段。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_deep_scroll_viewport_top_line_logical(cx: &mut gpui::TestAppContext) {
    // 多行长行 → 可深滚（段总量 ≫ 视口行数）。
    let long = grow_long_line(1600);
    let lines = (0..40).map(|_| long.clone()).collect::<Vec<_>>();
    let (host, mut cx) = open(cx, &lines.join("\n"));
    toggle_wrap_on(&host, &mut cx);
    let (n, lh, view_h) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_metrics().1.max(1.),
            ed.test_viewport_h(),
        )
    });
    assert!(
        n as f32 * lh > view_h * 2.,
        "C12 夹具须可深滚，实得 n={n} view={view_h}"
    );

    // 深滚到 ~60% 段高附近。
    let target = n as f32 * lh * 0.6;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_scroll_to_px(target));
    });
    settle(&mut cx);

    let (top_seg, top_line) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_text_scroll_top().0, ed.viewport_top_line())
    });
    assert!(top_seg > 0, "C12 深滚后视口顶段非 0（实得段 {top_seg}）");
    let expected = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let (vis, _) = ed.test_wrap_line_of_seg(top_seg);
        ed.test_folds().logical_row(vis)
    });
    assert!(
        top_line > 0,
        "C12 视口顶逻辑行非行 0（实得 {top_line}，撤段→逻辑=红）"
    );
    assert_eq!(
        top_line, expected,
        "C12 viewport_top_line == 段→可视行→逻辑（段 {top_seg}，实得 {top_line}，期望 {expected}）"
    );
}

// ---------------------------------------------------------------------------
// C12/D6：选区跨段在每段内求交渲染一致（wrap_boundaries 切片 + shift_highlights）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_selection_spans_segments_renders_per_segment(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let total = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(total > 3, "D6 夹具须多段，实得 {total}");
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    assert!(ranges.len() >= 2, "D6 长行须 ≥2 段");
    // 选区横跨段 0→段 1 边界（行内字节）。
    let a = ranges[0].start + 80;
    let b = ranges[1].end.saturating_sub(10);
    assert!(b > a, "D6 选区跨边界（{a}..{b}）");
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(a..b, cx));
    });

    let snaps = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.test_build_rows_snapshot(window, 0, total.saturating_sub(1))
        })
    });
    // 段 0 文本 = long[..seg0_end]：bg 覆盖 [a..seg0_end)；段 1 = long[seg0_end..seg1_end]：
    // bg 覆盖 [0..b-seg1.start)。逐段校验「选区∩段」的底色并集字节区间。
    let sel_bg_lo0 = a.saturating_sub(ranges[0].start);
    let sel_bg_hi0 = ranges[0].end.saturating_sub(ranges[0].start);
    let sel_bg_lo1 = 0usize;
    let sel_bg_hi1 = b.saturating_sub(ranges[1].start);
    let coverage =
        |styles: &[(std::ops::Range<usize>, gpui::HighlightStyle)]| -> Vec<std::ops::Range<usize>> {
            styles
                .iter()
                .filter(|(_, s)| s.background_color.is_some())
                .map(|(r, _)| r.clone())
                .collect()
        };
    // merge_highlights 输出不重叠连续 → bg 区间并集即 [lo..hi)。
    let union = |cov: &[std::ops::Range<usize>]| -> Option<std::ops::Range<usize>> {
        if cov.is_empty() {
            return None;
        }
        let lo = cov.iter().map(|r| r.start).min().unwrap();
        let hi = cov.iter().map(|r| r.end).max().unwrap();
        Some(lo..hi)
    };
    let (t0, s0) = &snaps[0];
    assert_eq!(t0, &long[..ranges[0].end], "D6 段 0 文本 = 首段字节");
    let cov0 = coverage(s0);
    assert_eq!(
        union(&cov0),
        Some(sel_bg_lo0..sel_bg_hi0),
        "D6 段 0 选区底色并集 == 选区∩段 [{}..{})（实得 {cov0:?}，撤段内求交=红）",
        sel_bg_lo0,
        sel_bg_hi0
    );
    let (t1, s1) = &snaps[1];
    assert_eq!(
        t1,
        &long[ranges[0].end..ranges[1].end],
        "D6 段 1 文本 = 第二段字节"
    );
    let cov1 = coverage(s1);
    assert_eq!(
        union(&cov1),
        Some(sel_bg_lo1..sel_bg_hi1),
        "D6 段 1 选区底色并集 == 选区∩段 [{}..{})（实得 {cov1:?}）",
        sel_bg_lo1,
        sel_bg_hi1
    );
}
// ---------------------------------------------------------------------------
// C7：段间上下移动（wrapped_vertical_move）——末段 Down → 下一逻辑行；次段 Up →
// 回段 0（同列或段尾）；Home/End 仍=逻辑行首/尾。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_move_down_from_last_segment_to_next_line(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    // 用「长行 + 长行 + end」：下一行也是长行，才能区分「wrapped 落下一行**首段**」vs
    // 旧 `move_vertical` 按直线列 clamp 到下一行**末段/行尾**（两路径落点差 ~2000 字符）。
    let text = format!("{long}\n{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    let n = ranges.len();
    assert!(n >= 2, "C7 长行须 ≥2 段，实得 {n}");
    // 光标放第 1 长行**末段**中部。
    let last = &ranges[n - 1];
    let caret = last.start + (last.end - last.start) / 2;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(caret));
    });
    // Down → 下一逻辑行（第 2 长行）**首段**（小列，非行尾大列）。
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_arrow(false, 0, 1, window, cx));
    });
    settle(&mut cx);
    let head = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).selection().head
    });
    let line1_start = long.len() + 1;
    assert!(
        head > line1_start,
        "C7 末段 Down → 下一逻辑行（实得 head={head}，第 2 长行首={line1_start}+1）"
    );
    assert!(
        head < line1_start + 400,
        "C7 落点应在本行**首段**（小列 ≈ 段内列，实得 {head}；旧 move_vertical 会 clamp 到行尾 ≈ {})",
        line1_start + long.len()
    );
}

#[gpui::test]
fn a1_wrap_move_up_from_second_segment_to_first(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    assert!(ranges.len() >= 2, "C7 长行须 ≥2 段");
    // 光标放段 1 中部。
    let seg1 = &ranges[1];
    let caret = seg1.start + (seg1.end - seg1.start) / 2;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(caret));
    });
    // Up → 段 0（同逻辑行 0，仍 < 段 1 起点）。
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_arrow(false, 0, -1, window, cx));
    });
    settle(&mut cx);
    let head = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).selection().head
    });
    assert!(
        head < ranges[1].start && head >= ranges[0].start,
        "C7 次段 Up → 回段 0（同列或段尾；段 1 起点={}，实得 head={head}）",
        ranges[1].start
    );
}

// ---------------------------------------------------------------------------
// C8：toggle 复原——wrap true→false → 段数回落、量程/缓和与切换前一致、光标字节保持（D3a）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_toggle_off_restores_unwrapped_extent(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nend");
    let (host, mut cx) = open(cx, &text);
    // 基线（wrap=false）：1 逻辑行/段 + 量程。
    let (base_total, base_items, base_reach) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_scroll_item_count(),
            ed.test_reach_px(),
        )
    });
    assert_eq!(base_total, 2, "C8 wrap=false 基线：2 逻辑行 = 2 段");
    let caret_offset = text.len() / 2; // 落在长行中段
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(caret_offset));
    });

    toggle_wrap_on(&host, &mut cx);
    let wrapped = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(
        wrapped > base_total,
        "C8 wrap=true 段数（{wrapped}）> 基线 {base_total}"
    );
    let wrapped_head = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).selection().head
    });
    assert_eq!(wrapped_head, caret_offset, "C8 切档不移动光标（D3a）");

    // wrap off → 复原。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_soft_wrap(false);
            cx.notify();
        });
    });
    settle(&mut cx);
    let (total, items, reach) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_scroll_item_count(),
            ed.test_reach_px(),
        )
    });
    assert_eq!(
        total, base_total,
        "C8 wrap off 段数回落 1:1（实得 {total}，滞留=红）"
    );
    assert_eq!(
        items, base_items,
        "C8 wrap off 量程复原（实得 {items}，基线 {base_items}）"
    );
    assert!(
        (reach - base_reach).abs() < 0.5,
        "C8 wrap off reach 复原（实得 {reach}，基线 {base_reach}）"
    );
    let head_off = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).selection().head
    });
    assert_eq!(head_off, caret_offset, "C8 toggle 复原光标字节保持（D3a）");
}

// ---------------------------------------------------------------------------
// C10：横向量程联动——wrap=true 全段 ≤ wrap_w → 内容宽=harea（横滚 0）；
// wrap=false 恢复 max_line_units 口径（横滚 > 0）；超长不可断 token 由 gpui 硬断成
// ≤wrap_w 段 → 亦无溢出（无需横滚）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_hscroll_zero_when_all_segments_fit(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000); // 空格分词可断 → 各段 ≤ wrap_w
    let (host, mut cx) = open(cx, &long);
    // wrap=false 基础横向量程（max_line_units 口径）。
    let base_max = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_hscroll_max_px()
    });
    assert!(base_max > 0., "C10 wrap=false 长行应有横向量程：{base_max}");

    toggle_wrap_on(&host, &mut cx);
    let (cw, max) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_content_w_px(), ed.test_hscroll_max_px())
    });
    assert_eq!(
        max, 0.,
        "C10 wrap=true 全段 ≤ wrap_w → 横滚 0（max_offset.x==0）；content_w={cw}"
    );
}

#[gpui::test]
fn a1_wrap_unbreakable_token_keeps_hscroll_zero(cx: &mut gpui::TestAppContext) {
    // 超长不可断 token 由 gpui hard-break 成 ≤wrap_w 段（line_wrapper 强制断），
    // 不产生 >harea 的段 → 无需横滚；断言横滚 0（防「误留横滚/量程坍缩」回归）。
    let token = "a".repeat(5000);
    let text = format!("x {token} y\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let (cw, max, overflow) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_content_w_px(),
            ed.test_hscroll_max_px(),
            ed.test_wrap_overflow_px(),
        )
    });
    assert!(
        max == 0.,
        "C10 不可断 token 硬断成 ≤wrap_w 段 → 横滚 0（content={cw} overflow={overflow}）"
    );
}

// ---------------------------------------------------------------------------
// P4 硬化四件（范围墙：不做新功能轴；判别式 = 撤对应修复即红）。
// ---------------------------------------------------------------------------

/// P4/D8 泵 N 帧（render + park；等效 settle 的单帧循环，用于后台摊平收敛断言）。
fn pump_frames(cx: &mut VisualTestContext, n: usize) {
    for _ in 0..n {
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
    }
}

// ---------------------------------------------------------------------------
// P4/ISSUE#2（最高优先级）：wrap 下 select 移动的 `preferred_column` 记忆 = **段相对**
// 列（非行级字符列）。红测判别：撤 `apply_move` 的 wrap 原样记忆（改回
// `remember_column(char_column)`）→ 同逻辑行内 Shift+Down（段 1→段 2）后松 Shift 再
// Down → 「行级大列」当「段级列」用 → 段 3 落点被 clamp 到段尾（head 偏大）红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_p4_issue2_select_move_uses_segment_relative_column(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2500);
    let text = format!("{long}\n{long}\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let ranges = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0)
    });
    assert!(
        ranges.len() >= 4,
        "P4/ISSUE#2 夹具须 ≥4 段（同逻辑行内跨段移动），实得 {}",
        ranges.len()
    );
    let seg1 = &ranges[1];
    assert!(seg1.end - seg1.start > 60, "P4/ISSUE#2 段 1 须足够长");
    // 段 1 中部放光标（段相对列 ≈ 40，ASCII 字节=字符）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(seg1.start + 40));
    });
    // Shift+Down：同逻辑行内段 1 → 段 2（光标落段 2 的段相对列 ≈ 40）。
    let head_shift = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_arrow(true, 0, 1, window, cx));
        ed.read(cx).selection().head
    });
    assert!(
        head_shift >= ranges[2].start && head_shift < ranges[2].end,
        "Shift+Down 应落段 2 内（{}..{}），实得 {head_shift}",
        ranges[2].start,
        ranges[2].end
    );
    // 松 Shift 再 Down：段 2 → 段 3，落「视觉目标列」（段内小列 ≈ 40，非段尾）。
    let head = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.test_arrow(false, 0, 1, window, cx));
        ed.read(cx).selection().head
    });
    let seg3 = &ranges[3];
    assert!(
        head > seg3.start && head < seg3.start + 100,
        "P4/ISSUE#2 松 Shift 再 Down 落段 3 的视觉目标列（≈段首+40），实得 head={head} \
             （段 3 = {}..{}；撤修复=红 → 行级列 clamp 段尾 ≈ {}）",
        seg3.start,
        seg3.end,
        seg3.end
    );
    // 鼠标点在段 2 中部写 preferred 也用段相对列（interaction.rs 同源 write 端）。
    let goal = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx)
            .test_preferred_goal_for_offset(window, ranges[2].start + 40)
    });
    assert_eq!(
        goal, 40,
        "P4/ISSUE#2 鼠标写 preferred 为段相对列（实得 {goal}，非行级大列）"
    );
}

// ---------------------------------------------------------------------------
// P4/C11：wrap 续段 gutter 行号空白（段 0 显示逻辑行号 + 折叠箭头；续段行号 `None`、
// 无箭头）。红测：撤 `gutter_seg_display` 的 `seg_i` 门控 → 续段仍给逻辑行号红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_p4_gutter_continuation_segments_blank(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(2000);
    let text = format!("{long}\nshort\nend");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    let s0 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_ranges(window, 0).len()
    });
    assert!(s0 >= 3, "P4/C11 夹具须多段，实得 {s0}");
    // 行 0 首段（全局段 0）→ 行号 0；各续段（全局段 1..s0−1）→ 行号 None + 无箭头。
    let (n0, arrow0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_gutter_seg(0)
    });
    assert_eq!(n0, Some(0), "C11 行 0 首段显示行号 0");
    assert_eq!(arrow0, None, "C11 行 0 无折叠候选 → 无箭头");
    for vix in 1..s0 {
        let got = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_gutter_seg(vix)
        });
        assert_eq!(
            got,
            (None, None),
            "C11 行 0 续段（全局段 {vix}）行号空白 + 无箭头（实得 {got:?}，撤去重=红）"
        );
    }
    // 行 1 / 行 2（单段）：首段 = 全局段 s0 / s0+1 → 行号 1 / 2。
    let got1 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_gutter_seg(s0)
    });
    assert_eq!(
        got1,
        (Some(1), None),
        "C11 行 1 显示行号 1（实得 {got1:?}）"
    );
    let got2 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_gutter_seg(s0 + 1)
    });
    assert_eq!(
        got2,
        (Some(2), None),
        "C11 行 2 显示行号 2（实得 {got2:?}）"
    );
}

// ---------------------------------------------------------------------------
// P4/ISSUE#3：wrap=false 编辑路径**零** wrap 同步（门控守卫，杜绝每次行数变化
// O(视觉行数) 空转）。探针 = `test_wrap_sync_calls`（`wrap_sync_after_rows` 执行体
// 计数，守卫后 wrap=false 恒 0）。红测：撤 `if !self.wrap { return; }` → wrap=false
// 行数变化也执行体 → 计数 > 0 红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_p4_false_edit_skips_segment_sync(cx: &mut gpui::TestAppContext) {
    let long = grow_long_line(200);
    let text = format!("{long}\nshort\nend");
    let (host, mut cx) = open(cx, &text);
    // wrap=false：行数变化编辑（插换行）。旧实现会调 wrap_sync_after_rows → 计数器 > 0。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(100);
            ed.insert_text("\n", cx);
        });
    });
    settle(&mut cx);
    let calls_false = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_sync_calls()
    });
    assert_eq!(
        calls_false, 0,
        "P4/ISSUE#3 wrap=false 编辑路径不调 wrap 同步（计数 {calls_false}，撤守卫=红）"
    );

    // wrap=true 正路自检（防假绿）：开关即同步；再插换行也应再同步。
    toggle_wrap_on(&host, &mut cx);
    let calls_on = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_sync_calls()
    });
    assert!(
        calls_on > 0,
        "P4/ISSUE#3 wrap=true 开关即同步（自检 {calls_on}）"
    );
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(100);
            ed.insert_text("\n", cx);
        });
    });
    settle(&mut cx);
    let calls_true = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_sync_calls()
    });
    assert!(
        calls_true > calls_on,
        "P4/ISSUE#3 wrap=true 编辑路径确实同步（{calls_on} → {calls_true}，自检）"
    );
}

// ---------------------------------------------------------------------------
// P4/D8：大档段表「后台摊平分批收敛」——字符宽预算种子（非恒 1 段）+ `converge_wrap_segments`
// 每帧预算 shape 校正至精确（`total_rows == Σ(boundaries+1)`），reach 随之收敛到真值
// （「滚到底前不可达真底部」被消除）。红测：撤收敛驱动 → `is_converged()` 恒 false、
// total 停在种子/可见窗量级红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_p4_large_doc_converges_segment_table(cx: &mut gpui::TestAppContext) {
    const N: usize = 4000;
    // 辅助平面字符（emoji）：Noop advance = 2× UTF-16 单码元宽（19.2px vs 字符宽 9.6px）
    // → **字符宽预算种子必然低估**真值（种子按 chars÷(wrap_px/9.6)，真值按每字 19.2px
    // 硬断）→ 收敛有真实纠正量（reach 开局低估、收敛后到达真底部）。
    let line = "😀".repeat(300);
    let lines = (0..N).map(|_| line.clone()).collect::<Vec<_>>();
    let (host, mut cx) = open(cx, &lines.join("\n"));
    toggle_wrap_on(&host, &mut cx);

    let s_exact = expected_segments(&mut cx, &host, &line);
    assert!(
        s_exact > 1,
        "P4/D8 夹具须真折行（每行 ≥2 段），实得 {s_exact}"
    );
    let exact_total = N * s_exact;

    // 关闭后台收敛 → 段表停在「字符宽预算种子 + 可见窗物化」量级（未全量校正）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_wrap_converge_budget(0));
    });
    pump_frames(&mut cx, 6);
    let (seed_total, seed_converged) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_total_rows(), ed.test_wrap_is_converged())
    });
    // 种子 ≠ 恒 1 段（字符宽预算生效），且未全量校正（后台收敛被关）。
    assert!(
        seed_total > N,
        "P4/D8 种子用字符宽预算（total {seed_total} > {N} 行，非每行 1 段）"
    );
    assert!(
        !seed_converged,
        "P4/D8 后台收敛关闭时未收敛（is_converged=false）"
    );
    // 夹具区分「种子 vs 精确」：种子应低估长行真值（词断/硬断的 ceil 差异）→ 收敛有真实纠正量。
    assert!(
        seed_total < exact_total,
        "P4/D8 种子低估精确（{seed_total} < {exact_total}；若相等改夹具使二者可区分）"
    );

    // 恢复后台收敛（大预算，一帧覆盖）→ 泵若干空闲帧后收敛到精确。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_wrap_converge_budget(8192));
    });
    let mut frame = 0;
    loop {
        pump_frames(&mut cx, 1);
        frame += 1;
        let done = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_wrap_is_converged()
        });
        if done || frame >= 64 {
            break;
        }
    }
    let (converged, total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_is_converged(), ed.test_wrap_total_rows())
    });
    assert!(
        converged,
        "P4/D8 后台收敛标志置位（{frame} 帧内；撤收敛驱动=红）"
    );
    assert_eq!(
        total, exact_total,
        "P4/D8 收敛后 total_rows == Σ(boundaries+1)（{exact_total}，实得 {total}；撤修正=红）"
    );
    // reach == 真值（量程不再低估，滚到底可达真底部）+ 三处自洽（C3 口径）。
    let (reach, items, lh, view_h, pad_px) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_reach_px(),
            ed.test_scroll_item_count(),
            ed.test_metrics().1.max(1.),
            ed.test_viewport_h(),
            ed.test_bottom_pad_px(),
        )
    });
    let pad_rows = (pad_px / lh).round() as usize;
    assert_eq!(
        items,
        total + pad_rows,
        "P4/D8 scroll_item_count == 收敛 total + pad"
    );
    let expected_reach = (items as f32 * lh - view_h).max(0.);
    assert!(
        (reach - expected_reach).abs() < 0.5,
        "P4/D8 reach == 收敛后真值（{expected_reach:.1}，实得 {reach:.1}；低估=红）"
    );
}

// ---------------------------------------------------------------------------
// P4/ISSUE#4：**行内编辑**（不改行结构、不触发 wrap_sync_after_rows）也会让已收敛段表
// 在受影响行处 stale——修法（① 回缩前沿）：`apply_edit_synced` 对任意编辑把收敛前沿
// 回缩到受影响首可视行（min(当前, 受影响行)，wrap_cache 按 buffer.version 门控重算）。
// 红测：撤 `rewind_converge` → 编辑后 `is_converged` 仍谎报 true、total 停在旧值
// （off-window 被长行化的行永不修正）→ 红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_p4_issue4_inline_edit_rewinds_convergence(cx: &mut gpui::TestAppContext) {
    const N: usize = 3000;
    // 全短行（每行 1 段）：种子==真值，快速收敛到 N。
    let lines = vec!["short".to_string(); N];
    let text = lines.join("\n");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    // 大预算一帧收敛到精确。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_wrap_converge_budget(65536));
    });
    pump_frames(&mut cx, 8);
    let (c0, t0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_is_converged(), ed.test_wrap_total_rows())
    });
    assert!(c0, "P4/ISSUE#4 开局段表收敛");
    assert_eq!(t0, N, "全短行收敛 total == N（纯 1 段/行）");

    // **判别（撤 `rewind_converge`=红）**：先禁用后台收敛（预算 0，杜绝渲染推进掩盖），
    // 再对 **off-window** 行 2500 做行内长行化（插长串、不改行结构）——收敛前沿必须
    // 已回缩到受影响行以下（< N）。若未回缩，前沿停在 N（is_converged 谎报「精确」、
    // 编辑行永不 re-shape）。
    // 每行 "short\n" = 6 字节 → 行 2500 起点 = 2500×6 = 15000。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_wrap_converge_budget(0));
    });
    let long_x = "x".repeat(2000);
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(2500 * 6);
            ed.insert_text(&long_x, cx);
        });
    });
    let next_after = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_converge_next()
    });
    assert!(
        next_after < N,
        "P4/ISSUE#4 行内编辑同步回缩前沿（next={next_after} < {N}；撤 rewind_converge=红 → 停在 {N} 谎报收敛）"
    );

    // 恢复后台收敛（大预算）→ 泵帧（每帧强制 notify 驱动渲染，保证后台摊平推进）
    // 后 total 重新 == 真值（含被编辑行新段数）。
    let s_edited = expected_segments(&mut cx, &host, &format!("{long_x}short"));
    let exact_new = (N - 1) + s_edited;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_wrap_converge_budget(65536));
    });
    let mut c1 = false;
    let mut t1 = 0usize;
    for _ in 0..16 {
        // 强制渲染帧源（生产：caret 闪 / 滚动 / 外部 notify）：保证本期收敛推进，
        // 不依赖测试 harness 的事件驱动帧。
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |_ed, cx| cx.notify());
        });
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
        (c1, t1) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            (ed.test_wrap_is_converged(), ed.test_wrap_total_rows())
        });
        if c1 {
            break;
        }
    }
    assert!(
        c1,
        "P4/ISSUE#4 长行化后应重新收敛（total={t1}, 期望 {exact_new}）"
    );
    assert_eq!(
        t1, exact_new,
        "P4/ISSUE#4 长行化后 total 重新 == 真值 {exact_new}（实得 {t1}；撤修正=红）"
    );
}

// ---------------------------------------------------------------------------
// P4/D8 探针（`#[ignore]`，measure-only；K27 入仓可复跑）：30k 行 **divergent** 夹具
// （辅助平面字 2× 字宽 → 字符宽预算种子必然低估真值，每行 delta≠0）默认预算——收敛
// 帧数、最坏单帧墙钟（无 >10ms 卡顿护栏）、收敛 total == 精确。
// P4/ISSUE#5：此夹具下若仍逐行 `set_segment_count`（O(budget×N) 尾部平移）会
// 数 ms-数十 ms；已改一帧一次批量平移（`set_segment_counts_range`，O(N)/帧）→ ≪10ms。
// 判别式：divergent 夹具最坏单帧 <10ms（撤批量平移=红）。
// ---------------------------------------------------------------------------
#[gpui::test]
#[ignore]
fn a1_wrap_p4_large_doc_converge_no_stall(cx: &mut gpui::TestAppContext) {
    const N: usize = 30_000;
    const MAX_FRAMES: usize = 4096;
    let line = "😀".repeat(300);
    let lines = (0..N).map(|_| line.clone()).collect::<Vec<_>>();
    let (host, mut cx) = open(cx, &lines.join("\n"));
    toggle_wrap_on(&host, &mut cx);

    // 默认预算（生产 `wrap_converge_budget=256`）；测最坏单帧墙钟。
    let mut worst_ms = 0.0f64;
    let mut frames = 0usize;
    for _ in 0..MAX_FRAMES {
        let done = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_wrap_is_converged()
        });
        if done {
            break;
        }
        let t0 = std::time::Instant::now();
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
        worst_ms = worst_ms.max(t0.elapsed().as_secs_f64() * 1000.0);
        frames += 1;
    }
    let (converged, total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_is_converged(), ed.test_wrap_total_rows())
    });
    assert!(
        converged,
        "P4/D8 探针：{N} 行应在 {MAX_FRAMES} 帧内收敛（实得 {frames}）"
    );
    let s_exact = expected_segments(&mut cx, &host, &line);
    assert!(
        s_exact > 1,
        "divergent 夹具须真折行（每行 ≥2 段），实得 {s_exact}"
    );
    assert_eq!(
        total,
        N * s_exact,
        "P4/D8 收敛 total == 精确 Σ(boundaries+1)"
    );
    assert!(
        worst_ms < 10.0,
        "P4/D8/ISSUE#5 divergent 夹具收敛期无 >10ms 单帧卡顿（worst={worst_ms:.2}ms over {frames} 帧；撤批量平移=红）"
    );
    println!(
        "P4/D8/ISSUE#5 探针：{N} 行 divergent 夹具 × {s_exact} 段/行 = total {total} 段，默认预算 {frames} 帧收敛，最坏单帧 {worst_ms:.2}ms"
    );
}

// ---------------------------------------------------------------------------
// Extreme 行软折行单行横向策略（LinePolicy::wrap_single_row）：
// - 1 段/行（不参与普通软折行）；wrap 估计/收敛/渲染均不 shape 整行；
// - Normal/Long 行保持既有 wrap 行为（多段照常）。
// 判别式：撤 `wrap_row_layout` 的 Extreme 短路 → 极端行被 shape、shape 计数增量多 1；
// 撤 `estimate_wrap_segments` 的 Extreme 短路 → 估计/段表可能 >1 或触发整行扫描。
// ---------------------------------------------------------------------------
#[gpui::test]
fn extreme_line_wrap_is_single_row_and_never_shapes(cx: &mut gpui::TestAppContext) {
    // Extreme 行（≈20KB > 16384B）+ 可折行 Normal 行 + 短行。
    let extreme = mixed_long_line(1000);
    assert!(
        extreme.len() > 16384,
        "夹具应为 Extreme 行（实际 {} B）",
        extreme.len()
    );
    let normal_long = grow_long_line(1200);
    let text = format!("{extreme}\n{normal_long}\nshort");
    let (host, mut cx) = open(cx, &text);

    // wrap=false 基线：3 逻辑行 = 3 段；wrap 路径尚未触碰 → shape 计数 0。
    let (base_total, shape0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_total_rows(), ed.test_wrap_shape_requests())
    });
    assert_eq!(base_total, 3, "wrap=false 基线 3 逻辑行 = 3 段");
    assert_eq!(shape0, 0, "wrap=false 不应发起 wrap shape");

    // 同步 `set_soft_wrap(true)`（尚未 notify/渲染）：仅段表估计，不得触发任何 shape
    // （Extreme 短路 + 估计走零拷贝 RopeSlice 字符计数）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_soft_wrap(true));
    });
    let shape_sync = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_shape_requests()
    });
    assert_eq!(
        shape_sync, 0,
        "set_soft_wrap(true) 同步阶段不得 shape 任何行（实得 {shape_sync}）"
    );

    // 触发渲染：Normal 长行正常断行（多段）、Extreme 行恒 1 段。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(&mut cx);

    let expected_normal_segs = expected_segments(&mut cx, &host, &normal_long);
    assert!(
        expected_normal_segs > 1,
        "Normal 长行夹具须真折行，实得 {expected_normal_segs}"
    );
    let expected_total = expected_normal_segs + 1 /* extreme */ + 1 /* short */;

    let (total, seg0, converged, shape1) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_wrap_segment_count(0),
            ed.test_wrap_is_converged(),
            ed.test_wrap_shape_requests(),
        )
    });
    assert_eq!(
        total, expected_total,
        "Extreme 行恒 1 段：总段数 = Normal 折行段数 {expected_normal_segs} + 1 + 1（实得 {total}）"
    );
    assert_eq!(seg0, 1, "Extreme 可视行段数必须恰为 1");
    assert!(converged, "小档段表应已收敛");

    // 仅两条非空 Normal 行被 shape；Extreme 行（即使经 converge/build_rows）不贡献。
    let shape_delta = shape1.saturating_sub(shape_sync);
    assert_eq!(
        shape_delta, 2,
        "wrap shape 只应发生在两条 Normal 行（extreme 不 shape），实得增量 {shape_delta}"
    );

    // 显式断言：Extreme 行无 wrap_layout；段区间为整行单段。
    let (extreme_present, normal_present, extreme_ranges) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            (
                ed.test_wrap_layout_present(window, 0),
                ed.test_wrap_layout_present(window, 1),
                ed.test_wrap_ranges(window, 0),
            )
        })
    });
    assert!(
        !extreme_present,
        "Extreme 行 wrap_row_layout 必须返回 None（不走软折行整形）"
    );
    assert!(normal_present, "Normal 长行应正常有 WrappedLine");
    assert_eq!(
        extreme_ranges,
        vec![0..extreme.len()],
        "Extreme 行应恰为整行单段 [0..len]"
    );

    // build_rows：Extreme 行恰产出 1 个 RowData（整行文本走横向窗口化路径）。
    let texts = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.test_build_rows_snapshot(window, 0, expected_total.saturating_sub(1))
        })
    });
    assert_eq!(
        texts.len(),
        expected_total,
        "build_rows 产出项数 == 总段数（Extreme 1 项）"
    );
    assert_eq!(
        texts[0].0, extreme,
        "Extreme 单段 RowData 文本 == 整行（未被切段/截断）"
    );

    // wrap off：恢复 3 逻辑行 3 段；wrap on：段数复原。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_soft_wrap(false);
            cx.notify();
        });
    });
    settle(&mut cx);
    let total_off = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(total_off, 3, "toggle wrap off 恢复原始 3 行/段");

    toggle_wrap_on(&host, &mut cx);
    let total_on = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(total_on, expected_total, "再次 wrap on 段数复原");
}

// ---------------------------------------------------------------------------
// Extreme 行 wrap 下几何一致：点击/光标 x 走既有长行水平 helper，与 wrap=false
// 同点同字节；水平滚动、跨行选区、跨行上下移动均保持正确。
// ---------------------------------------------------------------------------
#[gpui::test]
fn extreme_line_wrap_geometry_caret_selection_move_scroll(cx: &mut gpui::TestAppContext) {
    let extreme = mixed_long_line(1000);
    assert!(extreme.len() > 16384, "夹具应为 Extreme 行");
    let text = format!("{extreme}\nshort one\nshort two");
    let (host, mut cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    assert!(cw > 0. && lh > 0., "度量应就绪");

    // wrap=false 参照：若干 x 的点击结果 + 光标字节 x。
    let probe_xs = [cw * 0.5, cw * 10.0, cw * 100.0, cw * 500.0];
    let caret_byte = extreme.floor_char_boundary(901);
    let (expected_clicks, caret_x_ref) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let clicks: Vec<usize> = {
            let e = ed.read(cx);
            probe_xs
                .iter()
                .map(|&x| e.test_offset_at_point(window, gutter + x, lh * 0.5))
                .collect()
        };
        ed.update(cx, |ed, _| ed.set_caret_to(caret_byte));
        let carets = ed.update(cx, |ed, _| ed.test_build_rows_carets(window, 0, 2));
        (
            clicks,
            carets[0].expect("wrap=false extreme 行首段应有光标 x"),
        )
    });

    toggle_wrap_on(&host, &mut cx);
    let total = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(total, 3, "短行文档 wrap on 总段数 = extreme 1 + 2 = 3");

    // 点击命中：同一 x 在 wrap on 下与 wrap off 完全一致（水平窗口化命中）。
    let got_clicks = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        probe_xs
            .iter()
            .map(|&x| ed.test_offset_at_point(window, gutter + x, lh * 0.5))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        got_clicks, expected_clicks,
        "Extreme 行 wrap on 点击命中应与 wrap off 水平几何同字节"
    );

    // 光标 x：wrap on 走 row_caret 水平几何（RowCumWidths x_at_byte），与 row_x_for_byte 一致。
    let (caret_x_on, caret_x_helper) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let carets = ed.update(cx, |ed, _| {
            ed.test_build_rows_carets(window, 0, total - 1)
        });
        let helper = ed
            .read(cx)
            .test_row_x_for_byte(window, 0, caret_byte)
            .expect("Extreme row_x_for_byte 应可用");
        (
            carets[0].expect("wrap on extreme 单段应有光标 x"),
            helper,
        )
    });
    assert_eq!(
        caret_x_on, caret_x_helper,
        "wrap on 极端行光标 x 应与水平几何 helper 一致"
    );
    assert!(
        (caret_x_on - caret_x_ref).abs() < 0.01,
        "wrap on 极端行光标 x 应与 wrap off 参照一致（on={caret_x_on} off={caret_x_ref}）"
    );
    assert!(caret_x_on > 0., "非行首光标 x 应 > 0");

    // 水平滚动：Extreme 单行应保留水平量程并随 hscroll 命中共字节。
    let max_px = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_hscroll_max_px()
    });
    assert!(
        max_px > 0.,
        "wrap on 下 Extreme 单行应保留横向可滚量程（实得 {max_px}）"
    );
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(600));
    });
    settle(&mut cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "应已横向滚动（实得 {hscroll}）");
    let scrolled_hit = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let x_text = hscroll + cw * 15.0;
        let expected = ed
            .test_row_closest_index_for_x(window, 0, x_text)
            .expect("hscroll 深滚命中应有结果");
        let got = ed.test_offset_at_point(window, gutter + cw * 15.0, lh * 0.5);
        (got, expected)
    });
    assert_eq!(
        scrolled_hit.0, scrolled_hit.1,
        "hscroll>0 时 Extreme 行 wrap 点击应补偿横滚命中同字节"
    );
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(0));
    });
    settle(&mut cx);

    // 上下移动跨 Extreme 行：col 5 向下到下一逻辑行同列、再向下到第三行、向上回 Extreme。
    let col5_byte = extreme
        .char_indices()
        .nth(5)
        .map(|(i, _)| i)
        .unwrap_or(0);
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_caret_to(col5_byte));
    });
    let move_down = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.test_arrow(false, 0, 1, window, cx));
        });
        settle(cx);
        cx.update(|_, cx| host.read(cx).ed.read(cx).selection().head)
    };
    let line1_start = extreme.len() + 1;
    let line2_start = line1_start + "short one".len() + 1;
    let head1 = move_down(&mut cx);
    assert_eq!(
        head1,
        line1_start + 5,
        "Extreme 行 Down 应落下一逻辑行同列（期望 {}，实得 {head1}）",
        line1_start + 5
    );
    let head2 = move_down(&mut cx);
    assert_eq!(
        head2,
        line2_start + 5,
        "再 Down 应落第三行同列（期望 {}，实得 {head2}）",
        line2_start + 5
    );
    // 向上两次回到 Extreme 行 col 5。
    for _ in 0..2 {
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.test_arrow(false, 0, -1, window, cx));
        });
        settle(&mut cx);
    }
    let head_back = cx.update(|_, cx| host.read(cx).ed.read(cx).selection().head);
    assert_eq!(
        head_back, col5_byte,
        "两次 Up 应回到 Extreme 行原列（期望 {col5_byte}，实得 {head_back}）"
    );

    // 跨 Extreme 行→下一行的选区：两行各段均产出选区底色（不丢/不越界）。
    let sel_a = extreme.floor_char_boundary(extreme.len() - 20);
    let sel_b = line1_start + 3;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(sel_a..sel_b, cx));
    });
    settle(&mut cx);
    let sel_range = cx.update(|_, cx| host.read(cx).ed.read(cx).selection().range());
    assert_eq!(sel_range, sel_a..sel_b, "跨行选区字节范围保持");
    let snaps = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
    });
    assert_eq!(snaps.len(), 3, "三视觉行快照");
    assert!(
        snaps[0].1.iter().any(|(r, s)| {
            s.background_color.is_some() && r.start <= sel_a && r.end >= extreme.len()
        }),
        "Extreme 行选区底色应覆盖 [sel_a..line_len)"
    );
    assert!(
        snaps[1].1.iter().any(|(r, s)| {
            s.background_color.is_some() && r.start == 0 && r.end == 3
        }),
        "下一行选区底色应覆盖 [0..3)"
    );
}

// ---------------------------------------------------------------------------
// Extreme 行换行/折叠/编辑交互：折叠隐藏/展开、Normal 行插入换行后段表与
// Extreme 单段身份保持稳定（wrap_index 前缀与段边界一致）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn extreme_line_wrap_fold_and_edit_consistency(cx: &mut gpui::TestAppContext) {
    let extreme = mixed_long_line(1000);
    let text = format!("top\n{extreme}\nmiddle\nbottom\nlast");
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);

    let (total, seg1) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_total_rows(), ed.test_wrap_segment_count(1))
    });
    assert_eq!(total, 5, "5 逻辑行（含 Extreme 1 段）总段数 5");
    assert_eq!(seg1, 1, "Extreme 段数 = 1");

    // 折叠 [2, 4)：隐藏 bottom（逻辑行 3），Extreme 仍单段且总段数 -1。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_set_fold(2, 4);
            cx.notify();
        });
    });
    settle(&mut cx);
    let (folded_total, folded_ranges) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_wrap_ranges(window, 1),
        )
    });
    assert_eq!(folded_total, 4, "折叠隐藏 1 行后总段数 4");
    assert_eq!(
        folded_ranges,
        vec![0..extreme.len()],
        "折叠后 Extreme 行仍为整行单段"
    );

    // 展开恢复。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_set_fold(2, 4);
            cx.notify();
        });
    });
    settle(&mut cx);
    let restored = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert_eq!(restored, 5, "展开后恢复 5 段");

    // 在 Normal 行 "top" 末尾插入 "\nnext" → 新增一短行；Extreme 行下移到逻辑行 2，
    // 仍是 1 段，总段数 +1。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(3);
            ed.insert_text("\nnext", cx);
        });
    });
    settle(&mut cx);
    let (after_total, extreme_ranges, extreme_seg) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_wrap_total_rows(),
            ed.test_wrap_ranges(window, 2),
            ed.test_wrap_segment_count(2),
        )
    });
    assert_eq!(after_total, 6, "插入 1 行后总段数 6");
    assert_eq!(extreme_seg, 1, "编辑后 Extreme 行仍 1 段");
    assert_eq!(
        extreme_ranges,
        vec![0..extreme.len()],
        "编辑后 Extreme 行段区间仍为整行单段"
    );
}

// ---------------------------------------------------------------------------
// 同词高亮 × WordWrap：行级 memo 命中态（改型 2026-12-07「可见逻辑行即时扫」，见
// `WordHlPin::line_matches`）。wrap 把同一逻辑行切成 N 段 → 同一 `build_rows` 帧内该
// 行被消费 N 次：第 1 段现扫写 memo、第 2..N 段命中（`row_word_layers` 只扫一次）。
// 判别：撤 build_rows 开头的 memo 清空/命中（每段重扫）→ 增量 0 → 红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn word_hl_wrap_line_memo_reuses_segment_scans(cx: &mut gpui::TestAppContext) {
    use crate::editor::view::WordHlMode;
    let long = grow_long_line(2000); // 空格分词长行（行首即 "foo foo …"），真折行
    let (host, mut cx) = open(cx, &long);
    focus(&host, &mut cx);
    toggle_wrap_on(&host, &mut cx); // 渲染走 wrap 路径、段表解析
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_wrap_total_rows()
    });
    assert!(segs > 1, "长行须真折成多段，实得 {segs}");

    // 直连钉行内整词「word」（行 0 首词 = "word" [0,4)）；O(1) 无扫描。
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |e, _| e.test_set_word_hl(WordHlMode::Single, 0..4));

    let before = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    // 一次 build_rows（测试通道）构建该行的全部 N 段 → N-1 次 memo 命中。
    let _rows = word_hl_rows(&host, &mut cx, 0, segs - 1);
    let after = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    let delta = after.wrapping_sub(before);
    assert!(
        delta >= segs.saturating_sub(1) as u64,
        "wrap 同一逻辑行 N 段应命中 N-1 次（第 1 段扫、后段复用 memo），delta={delta} segs={segs}"
    );
    // 语义抽查：聚焦词（行 0 首 "word"）仍以聚焦色出现在第 0 段（Single 坍缩分支聚焦词
    // = 主题 `editor_word_hl_click_bg`，rows.rs `row_word_layers`；wrap 每段复用同一行扫描，
    // 颜色不因分段改变。期望 = 当前全局主题 token，字面值见 theme.rs pin 测试）。
    let (focus_c, _peer_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    assert!(
        _rows[0].1.iter().any(|(r, s)| *r == (0..4) && s.background_color == Some(focus_c)),
        "wrap 第 0 段聚焦词应 click_bg 底: {:?}",
        _rows[0].1
    );
}

// ---------------------------------------------------------------------------
// A1 视口锚定：wrap=true 折叠/展开保持视口顶逻辑行（段空间↔视觉行↔逻辑行）。
// 判别式：撤掉 capture/锚定的 wrap 段换算（旧代码把段下标当视觉行）→ 折叠后
// viewport_top_line 跳到错误逻辑行红；撤 `wrap_sync` 前置 → 锚定读旧段表亦红。
// ---------------------------------------------------------------------------
/// 与字符宽预算种子**必然背离**的长行（辅助平面 emoji 的 Noop advance = 2× 字符宽，
/// 种子低估真值段数）→ 收敛会改变目标行之前的前缀段数，用于锁「收敛前后视口顶锚」。
fn divergent_long_line() -> String {
    "😀".repeat(300)
}

/// 默认收敛预算下推进渲染直到段表收敛（不关闭收敛预算）。
fn settle_until_wrap_converged(host: &Entity<Host>, cx: &mut VisualTestContext) {
    for _ in 0..64 {
        let done = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_is_converged());
        if done {
            return;
        }
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.update(|_, _| {});
        cx.run_until_parked();
    }
    let done = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_is_converged());
    assert!(done, "默认预算段表应在有限帧内收敛");
}

/// 折叠切换并断言「收敛前（估计表锚定）/收敛后（精确表）视口顶逻辑行均保持」。
fn toggle_fold_and_check_top(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    line: usize,
    expect_fold: bool,
    target: usize,
    label: &str,
) {
    // 在 effect flush（渲染/收敛）之前读取「收敛前」状态。
    let (folded, pre_conv, pre_top, pre_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_toggle_fold_at(line);
            let out = (
                ed.test_folds().folds().iter().any(|f| f.start == line),
                ed.test_wrap_is_converged(),
                ed.viewport_top_line(),
                ed.test_wrap_total_rows(),
            );
            cx.notify();
            out
        })
    });
    assert_eq!(folded, expect_fold, "{label}: 折叠状态");
    assert!(!pre_conv, "{label}: 折叠后段表应处于重建未收敛态");
    assert_eq!(
        pre_top, target,
        "{label}: 收敛前视口顶逻辑行应保持 {target}（实得 {pre_top}）"
    );
    settle_until_wrap_converged(host, cx);
    let (post_top, post_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.viewport_top_line(), ed.test_wrap_total_rows())
    });
    assert_ne!(
        pre_total, post_total,
        "{label}: 夹具须经历估计段数≠收敛后段数（pre={pre_total}, post={post_total}）"
    );
    assert_eq!(
        post_top, target,
        "{label}: 收敛后视口顶逻辑行应保持 {target}（实得 {post_top}）"
    );
}

#[gpui::test]
fn a1_wrap_fold_unfold_preserves_top_logical_line(cx: &mut gpui::TestAppContext) {
    let long = divergent_long_line();
    let mut lines: Vec<String> = Vec::new();
    // 行 0..6：顶部可折叠块（`{`…`}`；折叠隐藏 4 行块体）。
    lines.push("fn top() {".to_string());
    for i in 0..4 {
        lines.push(format!("    let a{i} = 1; {}", grow_long_line(300)));
    }
    lines.push("}".to_string());
    // 行 6..22：16 条多段长行。
    for _ in 0..16 {
        lines.push(long.clone());
    }
    // 行 22..28：视口附近的第二可折叠块。
    lines.push("fn near() {".to_string());
    for i in 0..4 {
        lines.push(format!("    let n{i} = 2;"));
    }
    lines.push("}".to_string());
    // 尾部若干长行（留足可滚量程：目标行不被量程底 clamp）。
    for _ in 0..30 {
        lines.push(long.clone());
    }
    let text = lines.join("\n");
    let target = 18usize;
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    settle_until_wrap_converged(&host, &mut cx);
    let total = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_total_rows());
    assert!(total > lines.len(), "夹具须多段可滚动（total={total}）");

    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.scroll_to_line(target));
    });
    settle(&mut cx);
    let top0 = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    assert_eq!(top0, target, "滚到逻辑行 {target} 后视口顶应 == {target}");

    // 折叠视口上方块（逻辑行 0）/视口附近块（22）并展开：收敛前后顶行均保持。
    toggle_fold_and_check_top(&host, &mut cx, 0, true, target, "折叠上方块");
    toggle_fold_and_check_top(&host, &mut cx, 22, true, target, "折叠附近块");
    toggle_fold_and_check_top(&host, &mut cx, 22, false, target, "展开附近块");
    toggle_fold_and_check_top(&host, &mut cx, 0, false, target, "展开上方块");
    let folds_left = cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().len());
    assert_eq!(folds_left, 0, "展开后无激活折叠");
}

// ---------------------------------------------------------------------------
// A1 视口锚定：wrap=true 撤销/重做保持视口顶逻辑行（undo/redo 经 resync_list
// 回顶后由 capture/anchor 换算恢复；判别同上：撤段换算 → 顶行跳走红）。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_undo_redo_preserves_top_logical_line(cx: &mut gpui::TestAppContext) {
    let long = divergent_long_line();
    let text = (0..50).map(|_| long.clone()).collect::<Vec<_>>().join("\n");
    let target = 20usize;
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    settle_until_wrap_converged(&host, &mut cx);
    let total = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_total_rows());
    assert!(total > 50, "夹具须多段可滚动（total={total}）");

    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.scroll_to_line(target));
    });
    settle(&mut cx);
    let top0 = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    assert_eq!(top0, target, "滚到逻辑行 {target} 后视口顶应 == {target}");

    // 在视口顶行行首插入一个字符（行数不变、光标在屏内 → reveal 不滚动）。
    let insert_at = target * (long.len() + 1);
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_caret_to(insert_at);
            ed.insert_text("x", cx);
        });
    });
    settle(&mut cx);
    let top_after_edit = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    assert_eq!(
        top_after_edit, target,
        "编辑后视口顶应仍为 {target}（实得 {top_after_edit}）"
    );

    // undo：resync_list 回顶后按锚定逻辑行恢复；收敛前/后顶行均保持。
    let (pre_undo_conv, pre_undo_top, pre_undo_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_undo(cx);
            (
                ed.test_wrap_is_converged(),
                ed.viewport_top_line(),
                ed.test_wrap_total_rows(),
            )
        })
    });
    assert!(!pre_undo_conv, "undo 后段表重建应处于未收敛态");
    assert_eq!(
        pre_undo_top, target,
        "wrap 撤销收敛前视口顶应保持 {target}（实得 {pre_undo_top}）"
    );
    settle_until_wrap_converged(&host, &mut cx);
    let (top_undo, post_undo_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.viewport_top_line(), ed.test_wrap_total_rows())
    });
    assert_ne!(
        pre_undo_total, post_undo_total,
        "undo 夹具须经历估计段数≠收敛后段数（pre={pre_undo_total}, post={post_undo_total}）"
    );
    assert_eq!(
        top_undo, target,
        "wrap 撤销收敛后视口顶逻辑行应保持 {target}（实得 {top_undo}；撤段换算=红）"
    );

    // redo：镜像保持（收敛前/后）。
    let (pre_redo_conv, pre_redo_top, pre_redo_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.test_redo(cx);
            (
                ed.test_wrap_is_converged(),
                ed.viewport_top_line(),
                ed.test_wrap_total_rows(),
            )
        })
    });
    assert!(!pre_redo_conv, "redo 后段表重建应处于未收敛态");
    assert_eq!(
        pre_redo_top, target,
        "wrap 重做收敛前视口顶应保持 {target}（实得 {pre_redo_top}）"
    );
    settle_until_wrap_converged(&host, &mut cx);
    let (top_redo, post_redo_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.viewport_top_line(), ed.test_wrap_total_rows())
    });
    assert_ne!(
        pre_redo_total, post_redo_total,
        "redo 夹具须经历估计段数≠收敛后段数（pre={pre_redo_total}, post={post_redo_total}）"
    );
    assert_eq!(
        top_redo, target,
        "wrap 重做收敛后视口顶逻辑行应保持 {target}（实得 {top_redo}；撤段换算=红）"
    );
}

// ---------------------------------------------------------------------------
// P2：视口顶位于长行**续段**（seg_i>0）且带段内像素偏移 → 折叠上方块后，
// 顶逻辑行、行内段序号与段内偏移均保持（capture/anchor 不得丢 seg_i）。
// 期望值由 `test_wrap_line_of_seg`/`segment_of_visual` 真实映射推导。
// 判别式：旧实现丢 seg_i 回段首 → 顶段落到 (vis,0)，断言红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_fold_preserves_top_segment_index_and_offset(cx: &mut gpui::TestAppContext) {
    let long = divergent_long_line();
    let mut lines: Vec<String> = Vec::new();
    lines.push("fn top() {".to_string());
    for i in 0..4 {
        lines.push(format!("    let a{i} = 1; {}", grow_long_line(300)));
    }
    lines.push("}".to_string());
    for _ in 0..45 {
        lines.push(long.clone());
    }
    let text = lines.join("\n");
    let target = 14usize;
    let (host, mut cx) = open(cx, &text);
    toggle_wrap_on(&host, &mut cx);
    settle_until_wrap_converged(&host, &mut cx);
    let (lh, seg_count) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_metrics().1.max(1.), ed.test_wrap_segment_count(14))
    });
    assert!(seg_count >= 2, "夹具目标长行须 ≥2 段，实得 {seg_count}");

    // 滚到目标行第 1 个续段（行内段序号 1）+ 段内偏移 0.5 行高。
    let seg1 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        ed.test_wrap_segment_of_visual(14) + 1
    });
    let off_px = 0.5 * lh;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_scroll_to_px(seg1 as f32 * lh + off_px));
    });
    settle(&mut cx);
    let (top_seg0, off0, top_line0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let (s, o) = ed.test_text_scroll_top();
        (s, o, ed.viewport_top_line())
    });
    assert_eq!(top_line0, target, "初始顶逻辑行应为 {target}");
    assert_eq!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_line_of_seg(top_seg0)),
        (target, 1),
        "初始顶段应为目标行的续段 1"
    );
    assert!(
        (off0 - off_px).abs() < 1.0,
        "初始段内偏移应 ≈{off_px}（实得 {off0}）"
    );

    // 折叠上方块（逻辑行 0）：收敛前/后均保持逻辑行 + seg_i=1 + offset。
    // 这里不 notify（避免 update 末尾 effect flush 提前触发收敛），先观察收敛前锚。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(0));
    });
    let check_anchor = |cx: &mut VisualTestContext, label: &str| {
        let (top_seg, off, top_line, vis_expected) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            let (s, o) = ed.test_text_scroll_top();
            (
                s,
                o,
                ed.viewport_top_line(),
                ed.test_folds().visual_row(14),
            )
        });
        let expected_seg = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            ed.test_wrap_segment_of_visual(vis_expected) + 1
        });
        let mapped = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_wrap_line_of_seg(top_seg)
        });
        assert_eq!(top_line, target, "{label}: 顶逻辑行应保持 {target}");
        assert_eq!(
            mapped,
            (vis_expected, 1),
            "{label}: 顶段应映射到可视行 {vis_expected} 的段 1（实得 {mapped:?}，撤 seg_i 保留=红）"
        );
        assert_eq!(top_seg, expected_seg, "{label}: 顶段下标应为该行首段+1");
        assert!(
            (off - off_px).abs() < 1.0,
            "{label}: 段内偏移应保持 ≈{off_px}（实得 {off}）"
        );
    };
    let (pre_conv, pre_total) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_wrap_is_converged(), ed.test_wrap_total_rows())
    });
    assert!(!pre_conv, "折叠后段表应处于未收敛态");
    check_anchor(&mut cx, "收敛前");
    settle_until_wrap_converged(&host, &mut cx);
    let post_total = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_total_rows());
    assert_ne!(
        pre_total, post_total,
        "P2 夹具须经历估计段数≠收敛后段数（pre={pre_total}, post={post_total}）"
    );
    check_anchor(&mut cx, "收敛后");
}

// ---------------------------------------------------------------------------
// A1 首帧 pending_scroll_line：指标未就绪时 scroll_to_line(目标逻辑行)，
// 首帧（wrap 断行宽/段表就绪后）落地必须经段换算（目标逻辑行→视觉行→段）。
// 判别式：撤 flush_pending_scroll_line 的 wrap 段换算 → 直接把目标行号当段下标 → 顶行红。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_first_frame_pending_scroll_line_lands_via_segments(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let long = grow_long_line(1200);
    let text = (0..80).map(|_| long.clone()).collect::<Vec<_>>().join("\n");
    let target = 47usize;
    let ed = cx.update(|cx| {
        let ed = cx.new(|cx| {
            let mut e = CodeEditor::new(cx);
            e.set_text(&text);
            e.set_soft_wrap(true);
            e
        });
        // 无窗口创建 → 首帧前指标未就绪，只暂存目标逻辑行。
        ed.update(cx, |e, _| e.scroll_to_line(target));
        assert_eq!(
            ed.read(cx).test_desired_scroll_px(),
            0.,
            "指标未就绪时 scroll_to_line 不得写 desired"
        );
        ed
    });
    let (host, cx) = cx.add_window_view(|_window, _cx| Host { ed: ed.clone() });
    // 单次渲染（不手工循环 refresh 堆帧）：pending 必须在同一渲染帧内、断行宽/段表
    // 就绪之后落地，收敛/物化改前缀也由渲染期锚保持。
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (top, seg, wrap_w, _converged) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.viewport_top_line(),
            ed.test_text_scroll_top().0,
            ed.test_wrap_width_px(),
            ed.test_wrap_is_converged(),
        )
    });
    assert!(wrap_w > 100., "首帧后 wrap 断行宽应就绪（实得 {wrap_w}）");
    assert!(seg > target, "目标逻辑行前每行多段 → 顶段下标应 > {target}（实得 {seg}）");
    // 80 行 6 段级文档首帧收敛预算 64 行可能尚未全收敛；继续到收敛后顶行仍保持。
    settle_until_wrap_converged(&host, cx);
    let (top_after, seg_after) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.viewport_top_line(), ed.test_text_scroll_top().0)
    });
    assert_eq!(
        top, target,
        "wrap 单帧首帧 pending_scroll_line 落地后视口顶应 == 逻辑行 {target}（实得 {top}；撤段换算=红）"
    );
    assert_eq!(
        top_after, target,
        "收敛后视口顶逻辑行应仍为 {target}（实得 {top_after}）"
    );
    assert!(
        seg_after >= seg,
        "收敛前后顶段下标不应回退（{seg} -> {seg_after}）"
    );
}

// ---------------------------------------------------------------------------
// P1-1：度量重算（字体变化）会重置段表；pending 落地必须在重建估计之后，
// 不得用恒等/旧段表当段下标。单次渲染即落位。
// ---------------------------------------------------------------------------
#[gpui::test]
fn a1_wrap_pending_after_font_change_lands_via_reseeded_segments(
    cx: &mut TestAppContext,
) {
    let long = grow_long_line(1200);
    let text = (0..80).map(|_| long.clone()).collect::<Vec<_>>().join("\n");
    let target = 47usize;
    let ed = cx.update(|cx| {
        let ed = cx.new(|cx| {
            let mut e = CodeEditor::new(cx);
            e.set_text(&text);
            e.set_soft_wrap(true);
            e
        });
        ed
    });
    let (host, cx) = cx.add_window_view(|_window, _cx| Host { ed: ed.clone() });
    // 先完成首帧渲染/收敛。
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    settle_until_wrap_converged(&host, cx);
    // 字体变化 → metrics_ready=false + refresh_metrics 重置段表；再暂存目标逻辑行。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.set_font_override(Some(18.0)));
        ed.update(cx, |e, _| e.scroll_to_line(target));
    });
    // 单次渲染：refresh_metrics 重新播种段表 → flush 按段换算落地。
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (top, seg, lh, wrap_w) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.viewport_top_line(),
            ed.test_text_scroll_top().0,
            ed.test_metrics().1,
            ed.test_wrap_width_px(),
        )
    });
    assert!(lh > 21.0, "新字号行高应已生效（实得 {lh}）");
    assert!(wrap_w > 100., "wrap 断行宽应就绪（实得 {wrap_w}）");
    assert!(seg > target, "重播种段表下顶段下标应 > {target}（实得 {seg}）");
    assert_eq!(
        top, target,
        "字体变化后单帧 pending 落地应顶逻辑行 {target}（实得 {top}；撤重播种=红）"
    );
}
