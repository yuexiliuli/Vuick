// 回归：23MB 行级大文档上「结构编辑 + 同趟双宽度建帧」不得退化为全篇 Pass1 重估。
//
// 真机证据：newline/backspace/undo 单次 ~4.2s，其中 `wy.pass1` 平均 ~2.1s×2；
// 根因是单槽 `block_layout` 被第一个宽度（800）覆写成「已含本次编辑」的新布局，
// 同一布局趟的第二个宽度（806.4）再拿它配上同一次结构编辑元数据 → 三段式尾部对齐
// 失配 → 从编辑行起重估全部尾块（64 万块 debug 数秒）。
// 修复：按宽度族保留编辑前布局（`block_layout_cache`），各宽度都走 O(编辑邻域)。
// 本测试用合成多块型文档连续跑 newline/backspace/undo/redo + 双宽度建帧：
// ① 回退分支重估块数恒为 0（确定性计数，不依赖墙钟）；
// ② 每个宽度下增量布局与「全新全量 Pass1」逐块 `(height, src_line)` 对拍一致。

fn p1_op_verify(
    ed: &Entity<WyEditor>,
    window: &mut Window,
    cx: &mut gpui::App,
    label: &str,
    apply: impl FnOnce(&mut WyEditor, &mut Context<WyEditor>),
) {
    ed.update(cx, |e, ecx| apply(e, ecx));
    for &w in &[800.0f32, 806.4f32] {
        let before = ed.read(cx).rd.borrow().pass1_fallback_blocks.get();
        let _f = build_frame(ed.read(cx), window, px(w), (0., 0.));
        let after = ed.read(cx).rd.borrow().pass1_fallback_blocks.get();
        assert_eq!(
            after - before,
            0,
            "{label} width={w}: 不得退化为全篇回退 Pass1（实际回退重估 {} 块）",
            after - before
        );
        p1_layout_matches_full(ed, w, cx, label);
    }
    // 再建一次首个宽度（同代同内容）：应命中宽度族缓存直复用，不得拿已消费的编辑
    // 元数据再跑 Pass1 或退化全篇回退。
    let before = ed.read(cx).rd.borrow().pass1_fallback_blocks.get();
    let _f = build_frame(ed.read(cx), window, px(800.0), (0., 0.));
    let after = ed.read(cx).rd.borrow().pass1_fallback_blocks.get();
    assert_eq!(after - before, 0, "{label} repeat-w=800: 不得退化全篇回退 Pass1");
    p1_layout_matches_full(ed, 800.0, cx, label);
}

fn p1_layout_matches_full(ed: &Entity<WyEditor>, width_px: f32, cx: &mut gpui::App, label: &str) {
    use crate::markdown::wysiwyg::element::BlockLayout;
    use crate::markdown::wysiwyg::frame::pass1_base_layout;
    use std::cell::RefCell;
    use std::rc::Rc;
    let (theme, line_h, avail, n, saved_calls, saved_fallback, cur) = {
        let rd = ed.read(cx).rd.borrow();
        let theme = rd.theme.clone();
        let line_h = theme.para_line();
        let padding = f32::from(px(config::markdown::CONTENT_EDGE_PAD_X_PX));
        let avail = (width_px - 2. * padding).max(1.);
        let n = ed.read(cx).doc().block_count();
        let cur = {
            let slot = rd.block_layout.borrow();
            let (_, b) = slot.as_ref().expect("布局应已建");
            let b = b.borrow();
            (0..n).map(|i| (b.height(i), b.src_line(i))).collect::<Vec<_>>()
        };
        (
            theme,
            line_h,
            avail,
            n,
            rd.pass1_calls.get(),
            rd.pass1_fallback_blocks.get(),
            cur,
        )
    };
    ed.update(cx, |e, _| {
        let reference = Rc::new(RefCell::new(BlockLayout::empty()));
        pass1_base_layout(e.doc(), e, n, &reference, None, &theme, avail, line_h);
        let refv = {
            let b = reference.borrow();
            (0..n).map(|i| (b.height(i), b.src_line(i))).collect::<Vec<_>>()
        };
        assert_eq!(cur.len(), refv.len(), "{label} w={width_px}: 块数不一致");
        for i in 0..n {
            assert_eq!(
                cur[i].1, refv[i].1,
                "{label} w={width_px}: 块 {i} src_line 漂移 got={} want={}",
                cur[i].1, refv[i].1
            );
            assert!(
                (cur[i].0 - refv[i].0).abs() < 1e-3,
                "{label} w={width_px}: 块 {i} 高漂移 got={} want={}",
                cur[i].0,
                refv[i].0
            );
        }
        // 参考全量重估会自增计数：恢复，避免污染后续回退块计数断言。
        let rd = e.rd.borrow();
        rd.pass1_calls.set(saved_calls);
        rd.pass1_fallback_blocks.set(saved_fallback);
    });
}

#[gpui::test]
fn large_doc_newline_backspace_undo_multiwidth_pass1_is_incremental(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    // 合成行级大文档（含长行/标题/围栏/表格/引述，目标 23MB 文档同类：每源行一个块）。
    let mut text = String::new();
    for i in 0..2_000usize {
        text.push_str(&format!("# 标题 {i}\n"));
        text.push_str(&format!(
            "段落 {i} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau\n\n"
        ));
        if i % 50 == 0 {
            text.push_str("```rust\nfn f() {\n    let x = 1;\n}\n```\n\n");
        }
        if i % 70 == 0 {
            text.push_str("| a | b |\n|---|---|\n| 1 | 2 |\n\n");
        }
        if i % 90 == 0 {
            text.push_str("> 引述行\n> 续行\n\n");
        }
    }
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        assert!(
            ed.read(cx).doc().block_count() > 4_000,
            "合成文档应足够大以暴露全篇回退（blocks={}）",
            ed.read(cx).doc().block_count()
        );
        // 丢弃窗口创建期自动整帧（可能已把首屏块整形成真实高），让基表回到纯估算态。
        {
            let rd = ed.read(cx).rd.borrow();
            *rd.block_layout.borrow_mut() = None;
            *rd.frame.borrow_mut() = None;
            rd.frame_cache.borrow_mut().clear();
            rd.shape_rows.borrow_mut().clear();
        }
        // 预热两个宽度族（模拟真机同趟 measure/prepaint 双宽度建帧）。
        for &w in &[800.0f32, 806.4f32] {
            let _ = build_frame(ed.read(cx), window, px(w), (0., 0.));
        }
        {
            let rd = ed.read(cx).rd.borrow();
            rd.pass1_calls.set(0);
            rd.pass1_fallback_blocks.set(0);
        }
        let line100 = ed.read(cx).doc().line_starts().get(100).unwrap_or(0);
        ed.update(cx, |e, _| e.set_caret(line100));
        p1_op_verify(&ed, window, cx, "newline", |e, ecx| e.newline(ecx));
        p1_op_verify(&ed, window, cx, "backspace", |e, ecx| e.backspace(ecx));
        p1_op_verify(&ed, window, cx, "undo", |e, ecx| e.undo(ecx));
        p1_op_verify(&ed, window, cx, "redo", |e, ecx| e.redo(ecx));
        // 非结构键入 + 撤销/重做（块行号不变）也不得退化为全篇重估。
        ed.update(cx, |e, _| e.set_caret(line100));
        p1_op_verify(&ed, window, cx, "type-char", |e, ecx| {
            let at = e.caret();
            e.replace_range(at..at, "x", ecx);
        });
        p1_op_verify(&ed, window, cx, "undo-type", |e, ecx| e.undo(ecx));
        p1_op_verify(&ed, window, cx, "redo-type", |e, ecx| e.redo(ecx));
    });
}
