// ---------------------------------------------------------------------------
// B1e1：edit_invalidation 基础回归（hl_dirty 精确发布 / 批量留空 / 折叠零副作用）
// 独立子模块使测试路径为 tests::edit_invalidation::*，便于按模块前缀过滤运行。
// ---------------------------------------------------------------------------
mod edit_invalidation {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    /// 单编辑（多行插入、跨行替换删除）在渲染前发布精确 `hl_dirty` 三元组，
    /// 渲染后走高亮增量路径（不触发 full_reparse 回落）。
    #[gpui::test]
    fn single_edit_publishes_exact_hl_dirty_and_incremental(cx: &mut TestAppContext) {
        let text = "fn a() {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n}\nfn b() {\n    let p = 4;\n    let q = 5;\n}";
        let (host, cx) = open(cx, text);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_language(Some("rust"))));
        settle(cx);

        // 基线：首屏渲染已消费高亮增量槽；记录高亮解析/重解析计数。
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "settle 渲染后 hl_dirty 槽应已消费为空"
        );
        let (reparse0, parse0) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });

        // —— 子用例 1：行 1 行尾插入多行文本（含 1 个换行）——
        // 手算：line_a = line_b = 1（插入点行 1 行尾，位于其换行符之前）；
        // insert_rows = 1('\n') + 1 = 2；removed_rows = 1 - 1 + 1 = 1；
        // delta = 2 - 1 = +1；tail_new = line_a + insert_rows = 1 + 2 = 3
        // ⇒ 精确三元组 (min_row=1, tail_new=3, delta=1)。
        let insert_at = text.find("\n    let y").expect("定位行 1 行尾");
        ed.update(cx, |ed, _| ed.set_caret_to(insert_at));
        let typed = "\n    let added = 0;";
        // 测试模式 flush_effects 会在 update 闭包返回后同步 draw（消费 hl_dirty）；
        // 故在编辑同一 update 闭包内、渲染前读取待发布槽。
        let pending_after_insert = ed.update(cx, |ed, cx| {
            ed.insert_text(typed, cx);
            ed.test_pending_hl_dirty()
        });
        assert_eq!(
            pending_after_insert,
            Some((1, 3, 1)),
            "多行插入后（渲染前）hl_dirty 应等于公式手算精确三元组"
        );

        settle(cx);
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "渲染后单编辑增量槽应已消费"
        );
        let (reparse1, parse1) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });
        assert_eq!(
            reparse1, reparse0,
            "单编辑增量不得触发 full_reparse 回落（{reparse0} → {reparse1}）"
        );
        let parsed_after_insert = parse1.saturating_sub(parse0);
        assert!(
            parsed_after_insert <= 4,
            "多行插入应仅局部重解析（实际解析 {parsed_after_insert} 行）"
        );
        assert!(
            cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()) > 0,
            "rust 语言下应有真实解析计数，确保上述断言有判别力"
        );

        // —— 子用例 2：跨两行替换为单行（净删 1 行）——
        // 当前行布局：0 "fn a() {" / 1 "    let x = 1;" / 2 "    let added = 0;"
        // / 3 "    let y = 2;" / 4 "    let z = 3;" / ...
        let cur = cx.update(|_, cx| ed.read(cx).text_string());
        let mut line_starts = vec![0usize];
        for (i, b) in cur.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let range_start = line_starts[2];
        let range_end = line_starts[4] - 1;
        assert_eq!(
            &cur[range_start..range_end],
            "    let added = 0;\n    let y = 2;",
            "夹具前提：替换区间恰覆盖行 2/3 内容（不含行 3 尾换行）"
        );
        ed.update(cx, |ed, cx| {
            ed.set_selection_range(range_start..range_end, cx)
        });
        let replacement = "    let merged = 9;";
        // 手算：line_a = 2（区间起点行）、line_b = 3（区间终点所在行，行 3 行尾换行符前）；
        // insert_rows = 1（无换行）；removed_rows = 3 - 2 + 1 = 2；
        // delta = 1 - 2 = -1；tail_new = 2 + 1 = 3 ⇒ 精确三元组 (2, 3, -1)。
        let pending_after_replace = ed.update(cx, |ed, cx| {
            ed.insert_text(replacement, cx);
            ed.test_pending_hl_dirty()
        });
        assert_eq!(
            pending_after_replace,
            Some((2, 3, -1)),
            "跨行删除替换后（渲染前）hl_dirty 应等于公式手算精确三元组"
        );

        settle(cx);
        let (reparse2, parse2) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });
        assert_eq!(
            reparse2, reparse0,
            "跨行替换删除也不得触发 full_reparse 回落（{reparse0} → {reparse2}）"
        );
        let parsed_after_replace = parse2.saturating_sub(parse1);
        assert!(
            parsed_after_replace <= 4,
            "跨行删除替换应仅局部重解析（实际解析 {parsed_after_replace} 行）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "渲染后增量槽应已消费"
        );
    }

    /// 多 hunk 批量路径（apply_replaces / apply_live_replay）不得发布伪归并的
    /// `hl_dirty`（留空走版本跳变回落），并清空顶部过扫待补；干跑失败路径不得
    /// 修改 buffer 或任何高亮槽。
    #[gpui::test]
    fn multi_hunk_replace_and_live_replay_publish_none(cx: &mut TestAppContext) {
        let mut text = String::new();
        let mut line_starts = Vec::with_capacity(1001);
        for i in 0..1_000 {
            line_starts.push(text.len());
            text.push_str(&format!("let v{i}: u32 = {i}; // c{i}\n"));
        }
        line_starts.push(text.len());
        let (host, cx) = open(cx, &text);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_language(Some("rust"))));
        settle(cx);

        // 先制造顶部过扫待补登记（复用既有 Partial 渲染序列）。
        cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
        let _ = cx.update(|window, cx| {
            ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 400, 500))
        });
        let _ = cx.update(|window, cx| {
            ed.update(cx, |e, _| {
                e.test_build_rows_window_unwarmed(window, 380, 480, 410)
            })
        });
        assert!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
                .is_some(),
            "夹具前提：Partial 渲染后应存在顶部过扫待补登记"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "Partial 渲染后 hl_dirty 槽应为空"
        );

        // 干跑失败（越界 op）不得改 buffer，也不得清理 top-fill/高亮槽。
        let before_fail = cx.update(|_, cx| ed.read(cx).text_string());
        let pending_before_fail = cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty());
        let top_before_fail = cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending());
        let ops_bad = vec![(999_999usize..1_000_000usize, gpui::SharedString::from("x"))];
        assert!(
            !cx.update(|_, cx| ed.update(cx, |e, _| e.apply_live_replay(&ops_bad, "x"))),
            "越界 op 应被干跑护栏拒绝"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            before_fail,
            "干跑失败不得改动 buffer 文本"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            pending_before_fail,
            "干跑失败不得改动 hl_dirty 槽"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
            top_before_fail,
            "干跑失败不得改动 top-fill pending（判别：失败前清理槽则红）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()),
            None,
            "失败后 denied 仍应为空"
        );

        // (a) 多 hunk apply_replaces（2 hunk，从后往前应用）：
        let hunk1_range = line_starts[10]..line_starts[11] - 1;
        let hunk2_range = line_starts[900]..line_starts[901] - 1;
        cx.update(|_, cx| {
            ed.update(cx, |e, _| {
                e.apply_replaces(&[
                    (hunk1_range.clone(), "let hunk_one = 1;".to_string()),
                    (hunk2_range.clone(), "let hunk_two = 2;".to_string()),
                ])
            })
        });
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "多 hunk apply_replaces 应发布 None（旧伪归并 Some → 红）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
            None,
            "多 hunk apply_replaces 末尾应清 top-fill pending"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()),
            None,
            "多 hunk apply_replaces 末尾应清 top-fill denied"
        );
        let after_hunks = cx.update(|_, cx| ed.read(cx).text_string());
        assert!(
            after_hunks.contains("let hunk_one = 1;") && after_hunks.contains("let hunk_two = 2;"),
            "两处 hunk 应已写入文本"
        );

        // (b) 先以单 hunk 编辑令 hl_dirty 非空，再验证失败路径幂等 + 多 op 重放发布 None。
        cx.update(|_, cx| {
            ed.update(cx, |e, _| {
                e.apply_replaces(&[(0..0, "// marker\n".to_string())]);
            })
        });
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            Some((0, 2, 1)),
            "单 hunk 编辑应发布精确增量 (0, 2, 1)"
        );
        let before_drift = cx.update(|_, cx| ed.read(cx).text_string());
        let pending_before_drift = cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty());
        let top_before_drift = cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending());
        let ops_drift = vec![(0..0usize, gpui::SharedString::from("Z"))];
        assert!(
            !cx.update(|_, cx| {
                ed.update(cx, |e, _| e.apply_live_replay(&ops_drift, "长度不符的终态"))
            }),
            "终态长度不符的 op 应被干跑护栏拒绝"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            before_drift,
            "终态漂移失败不得改动 buffer"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            pending_before_drift,
            "终态漂移失败不得清理非空 hl_dirty 槽（判别：失败前清理槽则红）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            Some((0, 2, 1)),
            "失败后应保留原单编辑精确增量"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
            top_before_drift,
            "终态漂移失败不得改动 top-fill pending"
        );

        // 多 op（2 ops）apply_live_replay 成功：应当前 buffer 上按序重放并发布 None。
        let ops = vec![
            (0..0usize, gpui::SharedString::from("+A")),
            (
                before_drift.len() + 2..before_drift.len() + 2,
                gpui::SharedString::from("\n+B"),
            ),
        ];
        let expected = format!("+A{before_drift}\n+B");
        assert!(
            cx.update(|_, cx| ed.update(cx, |e, _| e.apply_live_replay(&ops, &expected))),
            "2 ops 顺序重放应通过护栏"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            expected,
            "重放终态应等于期望全文"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "多 op apply_live_replay 应发布 None（旧伪归并 Some → 红）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
            None,
            "多 op apply_live_replay 末尾应清 top-fill pending"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()),
            None,
            "多 op apply_live_replay 末尾应清 top-fill denied"
        );
    }

    /// 折叠切换（test_toggle_fold_at）不得触碰高亮增量槽、高亮解析计数或
    /// 折叠/括号扫描落地计数；同时折叠状态与可视行数确实变化（非空操作）。
    #[gpui::test]
    fn fold_toggle_does_not_touch_hl_or_scan(cx: &mut TestAppContext) {
        let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
        let (host, cx) = open(cx, text);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_language(Some("rust"))));
        settle(cx);
        // 排空可能残留的扫描登记，锁定基线（之后 toggle 不产生扫描）。
        cx.update(|_, cx| {
            ed.update(cx, |e, _| {
                let _ = e.test_scan_sync_land();
            })
        });

        let snapshot = |cx: &mut VisualTestContext,
                        ed: &Entity<CodeEditor>|
         -> (Option<(usize, usize, i64)>, usize, usize, (usize, usize)) {
            cx.update(|_, cx| {
                let e = ed.read(cx);
                (
                    e.test_pending_hl_dirty(),
                    e.test_highlighter_parse_count(),
                    e.test_highlighter_reparse_count(),
                    e.test_scan_landings(),
                )
            })
        };
        let (pending0, parse0, reparse0, landings0) = snapshot(cx, &ed);
        let folds0 = cx.update(|_, cx| ed.read(cx).test_folds().folds().to_vec());
        let rows0 = cx.update(|_, cx| ed.read(cx).test_wrap_total_rows());
        assert!(folds0.is_empty(), "初始应无激活折叠");
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(1)),
            Some(false),
            "行 1 应为可折叠候选（▾）"
        );
        assert_eq!(rows0, 6, "夹具前提：6 行无折叠时可视行数 = 6");

        // 折叠行 1 的 if 块（候选 [1,4) 隐藏行 2/3）。
        cx.update(|_, cx| ed.update(cx, |e, _| e.test_toggle_fold_at(1)));
        let (pending1, parse1, reparse1, landings1) = snapshot(cx, &ed);
        assert_eq!(pending1, pending0, "折叠切换不得改动 hl_dirty 槽");
        assert_eq!(parse1, parse0, "折叠切换不得触发高亮 parse");
        assert_eq!(reparse1, reparse0, "折叠切换不得触发高亮 reparse");
        assert_eq!(
            landings1, landings0,
            "折叠切换不得触发折叠/括号扫描落地（{landings0:?} → {landings1:?}）"
        );
        let folds1 = cx.update(|_, cx| ed.read(cx).test_folds().folds().to_vec());
        assert_eq!(folds1.len(), 1, "toggle 后应有一个激活折叠");
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(1)),
            Some(true),
            "折叠后行 1 箭头应变为 ▸"
        );
        let rows1 = cx.update(|_, cx| ed.read(cx).test_wrap_total_rows());
        assert!(
            rows1 < rows0 && rows1 == rows0 - 1,
            "折叠内层块只隐藏 1 行，可视行数应 6 → 5（实际 {rows0} → {rows1}）"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            text,
            "折叠切换不得改写文本"
        );

        // 再 toggle 展开：同样零高亮/扫描副作用，折叠与可视行数恢复。
        cx.update(|_, cx| ed.update(cx, |e, _| e.test_toggle_fold_at(1)));
        let (pending2, parse2, reparse2, landings2) = snapshot(cx, &ed);
        assert_eq!(pending2, pending0, "展开不得改动 hl_dirty 槽");
        assert_eq!(parse2, parse0, "展开不得触发高亮 parse");
        assert_eq!(reparse2, reparse0, "展开不得触发高亮 reparse");
        assert_eq!(landings2, landings0, "展开不得触发扫描落地");
        assert!(
            cx.update(|_, cx| ed.read(cx).test_folds().folds().is_empty()),
            "再次 toggle 应展开折叠"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_wrap_total_rows()),
            rows0,
            "展开后可视行数应恢复"
        );
    }

    /// 多行 rust 夹具（行尾换行 → line_count = rows + 1），返回文本与各行起始偏移。
    fn lines_doc(rows: usize) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut starts = Vec::with_capacity(rows + 1);
        for i in 0..rows {
            starts.push(text.len());
            text.push_str(&format!("let v{i}: u32 = {i}; // c{i}\n"));
        }
        starts.push(text.len());
        (text, starts)
    }

    /// undo/redo 高亮增量回归：
    /// (a) 单 edit 撤销/重做在渲染前发布公式手算的精确 `hl_dirty`（撤掉单 edit
    ///     resync 后登记路径 → 槽为 None → 红），且渲染后不触发 full_reparse；
    /// (b) 多物理 edit 的单一撤销事务（≥2 edits）undo/redo 后 `hl_dirty` 必须清空
    ///     （仅 `if edits.len()==1` 赋值而漏 else → 残留前一槽 Some → 红），文本/选区
    ///     正确；undo 还须清空 Partial 渲染留下的 top-fill pending/denied（旧
    ///     `resync_list` 已不代清，undo 漏显式清零 → 残留 Some → 红）。
    #[gpui::test]
    fn undo_redo_single_incremental_after_resync_and_multi_none(cx: &mut TestAppContext) {
        // —— (a) 单 edit：insert 多行文本 → undo → redo ——
        let text = "fn a() {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n}\nfn b() {\n    let p = 4;\n    let q = 5;\n}";
        let (host, cx) = open(cx, text);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_language(Some("rust"))));
        settle(cx);
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "首屏 settle 后 hl_dirty 槽应为空"
        );
        let (reparse0, parse0) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });

        let insert_at = text.find("\n    let y").expect("定位行 1 行尾");
        ed.update(cx, |ed, _| ed.set_caret_to(insert_at));
        let typed = "\n    let added = 0;";
        // insert 前：line_a=line_b=1（插入点在行 1 行尾换行符前）、insert_rows=2、
        // removed_rows=1、delta=+1、tail_new=1+2=3 ⇒ 精确 (1, 3, 1)。
        let pending_after_insert = ed.update(cx, |ed, cx| {
            ed.insert_text(typed, cx);
            ed.test_pending_hl_dirty()
        });
        assert_eq!(
            pending_after_insert,
            Some((1, 3, 1)),
            "夹具前提：单 edit 插入后（渲染前）hl_dirty = (1,3,1)"
        );
        settle(cx);
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "渲染后槽应已消费"
        );
        let (reparse_insert, parse_insert) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });
        assert_eq!(
            reparse_insert, reparse0,
            "插入不得回落 full_reparse（{reparse0} → {reparse_insert}）"
        );
        assert!(
            parse_insert.saturating_sub(parse0) <= 4,
            "插入应仅局部重解析（实际 {} 行）",
            parse_insert.saturating_sub(parse0)
        );
        // undo：撤销前 buffer 行 1 含插入文本，受影响包络 [1,2]，pre_rows=6→5（delta=-1）；
        // restored_rows = (2-1+1)+(-1) = 1；公式 (line_a=1, tail_new=1+1=2, delta=-1)。
        let (undo_pending, undo_sel) = cx.update(|_, cx| {
            ed.update(cx, |e, cx| {
                e.test_undo(cx);
                (e.test_pending_hl_dirty(), e.selection())
            })
        });
        assert_eq!(
            undo_pending,
            Some((1, 2, -1)),
            "单 edit undo 应在渲染前发布精确 hl_dirty (1,2,-1)（撤登记路径 → None 红）"
        );
        assert_eq!(
            undo_sel,
            Selection::collapsed(insert_at),
            "undo 应恢复事务前光标"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            text,
            "undo 应恢复原文"
        );
        settle(cx);
        let (reparse1, parse1) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });
        assert_eq!(
            reparse1, reparse_insert,
            "单 edit undo 不得触发 full_reparse 回落（{reparse_insert} → {reparse1}）"
        );
        assert!(
            parse1.saturating_sub(parse_insert) <= 4,
            "单 edit undo 应仅局部重解析（实际 {} 行）",
            parse1.saturating_sub(parse_insert)
        );

        // redo：旧文受影响包络 [1,1]（old_text 空，起点行 1），pre_rows=5→6（delta=+1）；
        // inserted_rows = 1+1 = 2；公式 (1, 1+2=3, +1)。
        let (redo_pending, redo_sel) = cx.update(|_, cx| {
            ed.update(cx, |e, cx| {
                e.test_redo(cx);
                (e.test_pending_hl_dirty(), e.selection())
            })
        });
        assert_eq!(
            redo_pending,
            Some((1, 3, 1)),
            "单 edit redo 应在渲染前发布精确 hl_dirty (1,3,1)"
        );
        assert_eq!(
            redo_sel,
            Selection::collapsed(insert_at + typed.len()),
            "redo 应恢复事务后光标"
        );
        settle(cx);
        let (reparse2, parse2) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
            )
        });
        assert_eq!(
            reparse2, reparse_insert,
            "单 edit redo 不得触发 full_reparse 回落（{reparse_insert} → {reparse2}）"
        );
        assert!(
            parse2.saturating_sub(parse1) <= 4,
            "单 edit redo 应仅局部重解析（实际 {} 行）",
            parse2.saturating_sub(parse1)
        );

        // —— (b) 多物理 edit 的单一撤销事务 ——
        let (doc, starts) = lines_doc(1000);
        let p1 = starts[5];
        let p2 = starts[500];
        assert_eq!(&doc[p1..p1 + 3], "let", "夹具：行 5 以 let 开头");
        assert_eq!(&doc[p2..p2 + 3], "let", "夹具：行 500 以 let 开头");
        let ops: Vec<(std::ops::Range<usize>, &str)> =
            vec![(p1..p1 + 3, "LET"), (p2..p2 + 3, "LET")];
        let mut after_multi = doc.clone();
        after_multi.replace_range(p2..p2 + 3, "LET");
        after_multi.replace_range(p1..p1 + 3, "LET");

        // 复位到新夹具。
        cx.update(|_, cx| ed.update(cx, |e, _| e.set_text(&doc)));
        cx.update(|_, cx| ed.update(cx, |e, _| e.set_language(Some("rust"))));
        settle(cx);
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "复位夹具后槽应为空"
        );
        cx.update(|_, cx| ed.update(cx, |e, cx| e.set_selection_range(100..110, cx)));
        settle(cx);

        // 注入 2 物理 edit 的单一事务（publish_hl=false：批次留空）。
        cx.update(|_, cx| {
            ed.update(cx, |e, _| e.test_push_multi_edit_atomic_tx(&ops, false));
        });
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).text_string()),
            after_multi,
            "夹具前提：多 edit 事务已落地两处替换"
        );
        assert_eq!(
            cx.update(|_, cx| ed.read(cx).test_pending_hl_dirty()),
            None,
            "夹具前提：多 edit 批次留空槽"
        );

        // 之上再做一次真实单 edit，令槽为非空；先撤单 edit 后，multi undo 前槽仍为 Some。
        // 判别：多 edit undo 的 else 分支若漏清（仅 if edits.len()==1 赋值）→ 残留 Some 红。
        // 同一 update 闭包内连续执行（测试模式 flush_effects 在闭包返回后同步 draw 会消费槽）。
        let (
            insert_pending,
            single_undo_pending,
            single_undo_sel,
            single_undo_text,
            multi_undo_pending,
            multi_undo_sel,
            multi_undo_text,
        ) = cx.update(|_, cx| {
            ed.update(cx, |e, cx| {
                e.set_caret_to(0);
                e.insert_text("X", cx);
                let insert_pending = e.test_pending_hl_dirty();
                e.test_undo(cx);
                let single_undo_pending = e.test_pending_hl_dirty();
                let single_undo_sel = e.selection();
                let single_undo_text = e.text_string();
                e.test_undo(cx);
                let multi_undo_pending = e.test_pending_hl_dirty();
                let multi_undo_sel = e.selection();
                let multi_undo_text = e.text_string();
                (
                    insert_pending,
                    single_undo_pending,
                    single_undo_sel,
                    single_undo_text,
                    multi_undo_pending,
                    multi_undo_sel,
                    multi_undo_text,
                )
            })
        });
        assert_eq!(
            insert_pending,
            Some((0, 1, 0)),
            "夹具前提：真实单 edit 留下非空槽"
        );
        assert_eq!(
            single_undo_pending,
            Some((0, 1, 0)),
            "单 edit undo 后槽为非空（多 edit undo 清空判别式的前置状态）"
        );
        assert_eq!(single_undo_sel, Selection::collapsed(0));
        assert_eq!(single_undo_text, after_multi);
        assert_eq!(
            multi_undo_pending,
            None,
            "多 edit undo 必须清空 hl_dirty（漏 else 会残留 Some → 红）"
        );
        assert_eq!(
            multi_undo_text, doc,
            "多 edit undo 应逐字节恢复原文（非空操作）"
        );
        assert_eq!(
            multi_undo_sel,
            Selection::from_range(100, 110),
            "多 edit undo 应恢复事务前选区"
        );

        let (multi_redo_pending, multi_redo_sel, multi_redo_text) = cx.update(|_, cx| {
            ed.update(cx, |e, cx| {
                e.test_redo(cx);
                (e.test_pending_hl_dirty(), e.selection(), e.text_string())
            })
        });
        assert_eq!(
            multi_redo_pending,
            None,
            "多 edit redo 也必须清空 hl_dirty（镜像 undo）"
        );
        assert_eq!(multi_redo_text, after_multi, "多 edit redo 应重放两处替换");
        assert_eq!(
            multi_redo_sel,
            Selection::collapsed(p2 + 3),
            "多 edit redo 应恢复事务后选区（末条 edit 插入终点）"
        );

        // —— (c) 多 edit undo 清空 top-fill pending/denied（Partial 渲染真实登记）——
        cx.update(|_, cx| ed.update(cx, |e, _| e.set_text(&doc)));
        cx.update(|_, cx| ed.update(cx, |e, _| e.set_language(Some("rust"))));
        settle(cx);
        cx.update(|_, cx| ed.update(cx, |e, cx| e.set_selection_range(50..60, cx)));
        settle(cx);
        cx.update(|_, cx| {
            ed.update(cx, |e, _| e.test_push_multi_edit_atomic_tx(&ops, false));
        });
        cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
        let _ = cx.update(|window, cx| {
            ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 400, 500))
        });
        let _ = cx.update(|window, cx| {
            ed.update(cx, |e, _| {
                e.test_build_rows_window_unwarmed(window, 380, 480, 410)
            })
        });
        assert!(
            cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
                .is_some(),
            "夹具前提：Partial 渲染应留下 top-fill pending"
        );
        let (b_pending, b_top, b_denied, b_sel, b_text) = cx.update(|_, cx| {
            ed.update(cx, |e, cx| {
                e.test_undo(cx);
                (
                    e.test_pending_hl_dirty(),
                    e.test_hl_top_fill_pending(),
                    e.test_hl_top_fill_denied(),
                    e.selection(),
                    e.text_string(),
                )
            })
        });
        assert_eq!(b_pending, None, "多 edit undo 后 hl_dirty 应为空");
        assert_eq!(
            b_top, None,
            "多 edit undo 必须清 top-fill pending（旧 resync_list 已不代清 → 残留红）"
        );
        assert_eq!(b_denied, None, "多 edit undo 后 denied 应为空");
        assert_eq!(b_text, doc, "多 edit undo 应恢复原文");
        assert_eq!(
            b_sel,
            Selection::from_range(50, 60),
            "多 edit undo 应恢复事务前选区"
        );
    }

    /// 大档后台 replace-all 在 wrap=true 下必须走 FastIdentity（不走
    /// `wrap_sync_after_rows`），段表回到「可视行数恒等」且移除折叠后与可视行数
    /// 一致；提交墙钟仍为 O(1) 量级、文本逐字节正确。
    ///
    /// 判别式：
    /// - 撤 `WrapPolicy::FastIdentity` 统一走 Normal → 行数/可视行变化触发
    ///   `wrap_sync_after_rows` → `test_wrap_sync_calls()` 增量 > 0 → 红；
    /// - 撤整树 O(1) 交换 → `commit_ms < 200` 红（沿用既有 40k/240k 测试阈值）；
    /// - 夹具：20,001 行 > `REPLACE_ALL_ASYNC_MIN_LINES`、每行长 ~300B（实测软折
    ///   段数 > 1）、行 100..200 有激活折叠 → replace-all 的跨档编辑包络自动展开该
    ///   折叠，使 `folds.visual_line_count()` 在 swap 时真实变化（触发 fast 条件）。
    #[gpui::test]
    fn replace_all_swap_keeps_wrap_fast_path(cx: &mut TestAppContext) {
        let rows = 20_001usize; // > REPLACE_ALL_ASYNC_MIN_LINES(20_000) → 后台 replace-all
        assert!(rows > config::limits::REPLACE_ALL_ASYNC_MIN_LINES);
        let tail = "word ".repeat(60);
        let mut lines = Vec::with_capacity(rows);
        for i in 0..rows {
            lines.push(format!("line{i} test {tail}"));
        }
        let text = lines.join("\n");
        let expected = text.replace("test", "test666");
        let (host, mut cx) = open(cx, &text);
        focus(&host, &mut cx);
        let input = open_find(&host, &mut cx);
        type_query(&host, &mut cx, "test", &input);
        type_replace(&host, &mut cx, "test666");
        let ed = ed_of(&host, &mut cx);

        toggle_wrap_on(&host, &mut cx);
        cx.update(|_, cx| ed.update(cx, |e, _| e.test_set_fold(100, 200)));
        settle(&mut cx);

        // 夹具前提：wrap=true；长行真折行（段数 >1）；折叠隐藏 99 行。
        let (enabled, wrap_w, wrapped_segs, vis_before, folds_before, rows_before) =
            cx.update(|_, cx| {
                let e = ed.read(cx);
                (
                    e.test_wrap_enabled(),
                    e.test_wrap_width_px(),
                    e.test_wrap_total_rows(),
                    e.test_folds().visual_line_count(),
                    e.test_folds().folds().to_vec(),
                    e.line_count(),
                )
            });
        assert!(enabled, "夹具前提：wrap=true");
        assert!(wrap_w > 100., "夹具前提：render 已落地断行宽（{wrap_w}）");
        assert_eq!(rows_before, rows, "夹具前提：行数 = {rows}");
        assert_eq!(folds_before.len(), 1, "夹具前提：应为 1 个激活折叠");
        assert_eq!(
            vis_before,
            rows - 99,
            "夹具前提：折叠 [100,200) 隐藏 99 行（{rows} → {vis_before}）"
        );
        assert!(
            wrapped_segs > vis_before,
            "夹具前提：长行真折行（段总数 {wrapped_segs} > 可视行数 {vis_before}）"
        );
        let sample_line = text.lines().next().expect("至少一行");
        assert!(
            expected_segments(&mut cx, &host, sample_line) > 1,
            "夹具前提：样例行在 wrap 宽下应折成多段"
        );

        let sync0 = cx.update(|_, cx| ed.read(cx).test_wrap_sync_calls());
        let v_before = cx.update(|_, cx| ed.read(cx).version());
        let w = window_handle(&mut cx);
        cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());

        // 泵到主线程 swap 落地（版本推进）。**不 refresh**：要在渲染收敛改写段表之前
        // 读取 FastIdentity 的恒等占位（total_rows == 可视行数）。
        let mut pumps = 0u32;
        loop {
            let v = cx.update(|_, cx| ed.read(cx).version());
            if v > v_before {
                break;
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            pumps += 1;
            if pumps > 6000 {
                panic!("wrap=true 大档 replace-all 落地超时");
            }
        }
        let (
            sync1,
            total_after,
            vis_after,
            folds_after,
            dirty_after,
            rows_after,
            commit_ms,
            conv_next,
            seg_extra,
            seg_bad,
            seg0,
            seg_mid,
            seg_last_conv,
            after_text,
        ) = cx.update(|_, cx| {
            let e = ed.read(cx);
            let vis = e.test_folds().visual_line_count();
            let mut extra = 0usize;
            let mut bad = 0usize;
            for v in 0..vis {
                let s = e.test_wrap_segment_count(v);
                if s > 1 {
                    extra += s - 1;
                }
                if !(1..=2).contains(&s) {
                    bad += 1;
                }
            }
            let conv_next = e.test_wrap_converge_next();
            let seg0 = e.test_wrap_segment_count(0);
            let seg_mid = if conv_next > 2 {
                e.test_wrap_segment_count(conv_next / 2)
            } else {
                0
            };
            let seg_last_conv = if conv_next > 0 {
                e.test_wrap_segment_count(conv_next - 1)
            } else {
                0
            };
            (
                e.test_wrap_sync_calls(),
                e.test_wrap_total_rows(),
                vis,
                e.test_folds().folds().to_vec(),
                e.test_wrap_index_dirty(),
                e.line_count(),
                e.test_replace_all_commit_ms(),
                conv_next,
                extra,
                bad,
                seg0,
                seg_mid,
                seg_last_conv,
                e.text_string(),
            )
        });
        assert_eq!(after_text, expected, "后台 replace-all 文本应逐字节正确");
        assert_eq!(rows_after, rows, "test→test666 不改变行数");
        assert!(
            folds_after.is_empty(),
            "跨档编辑包络应自动展开激活折叠（夹具前提：fast 条件真实变化）"
        );
        assert_eq!(
            vis_after, rows,
            "折叠展开后可视行数应回到行数（{rows}）"
        );
        assert_eq!(
            sync1, sync0,
            "replace-all swap 必须走 FastIdentity：wrap_sync_calls 不得增加（{sync0} → {sync1}；\
             统一走 Normal 则 +1 红）"
        );
        assert!(
            dirty_after,
            "mark_edit 后段表应置 dirty（待后续收敛）"
        );
        // FastIdentity：set_total + mark_edit 把段表复位为「1 段/行恒等占位」，
        // 随后（若有渲染帧）后台收敛按预算把前缀行改写真值段数。因此任一时刻：
        // total_rows = 可视行数 + Σ(前缀已收敛行的额外段)；纯恒等时刻即 == 可视行数。
        assert_eq!(
            total_after,
            vis_after + seg_extra,
            "段表总段数应满足 可视行(1段/行) + 已收敛额外段 结构（{vis_after}+{seg_extra}）"
        );
        assert_eq!(
            seg_bad, 0,
            "段数只应为 1（未收敛占位）或 2（长行真值），异常行数 {seg_bad}"
        );
        let after_lines: Vec<&str> = after_text.lines().collect();
        let exp0 = expected_segments(&mut cx, &host, after_lines[0]);
        assert!(exp0 > 1, "替换后样例行仍应折成多段（公式 {exp0}）");
        if conv_next == 0 {
            assert_eq!(
                total_after, vis_after,
                "纯 FastIdentity 恒等占位（未收敛）时段表总段数 == 折叠后可视行数"
            );
        } else {
            // 已收敛前缀：段数必须等于同源 wrap 公式真值（非旧表残留）。
            assert_eq!(
                seg0, exp0,
                "收敛前缀行 0 段数应等于同源折行公式（{seg0} vs {exp0}）"
            );
            if conv_next > 2 {
                let mid = conv_next / 2;
                let exp_mid = expected_segments(&mut cx, &host, after_lines[mid]);
                assert_eq!(
                    seg_mid, exp_mid,
                    "收敛前缀行 {mid} 段数应等于同源折行公式（{seg_mid} vs {exp_mid}）"
                );
            }
            let last = conv_next - 1;
            let exp_last = expected_segments(&mut cx, &host, after_lines[last]);
            assert_eq!(
                seg_last_conv, exp_last,
                "收敛前缀末行 {last} 段数应等于同源折行公式（{seg_last_conv} vs {exp_last}）"
            );
        }
        assert!(
            commit_ms > 0.0 && commit_ms < 200.0,
            "wrap=true 下大档 replace-all 主线程提交应仍为 O(1) 量级，实测 {commit_ms:.1}ms"
        );
    }
}
