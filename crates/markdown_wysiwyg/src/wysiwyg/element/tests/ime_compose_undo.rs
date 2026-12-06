// 红测（IME 组合 = 单一撤销单元）：WYSIWYG 预览里输入中文（组合 n→ni→你 再提交）后
// 一次撤销应**整段移除组合文本**回到组合前，不得先还原拼音中间态、不得逐字符撤销；
// Ctrl+Y 整段恢复；普通英文打字的撤销合并行为不得改变。
//
// 现状（复现 agent 核实）：`ime::replace(mark=true)` 落 `ImeTextHost::apply_edit`
// （input.rs）→ `replace_range` → `record_undo_unit`（edit.rs:600）自推导意图——组合第 1
// 键（removed 空）记 Typing、组合更新（removed≠∅∧text≠∅）与提交都记 Atomic → 同一组合
// 产生 N+1 个撤销单元，undo 先还原拼音中间态再逐字回退。
//
// 本文件被 include! 拼进 element::tests 单个模块，WyEditor / WyHost / TestAppContext 等
// 名已由同模块早先文件引入，这里不再重复 use。

/// 主红测：组合「n→ni→你」+ 提交 = 一个撤销单元。
#[gpui::test]
fn ime_composition_commit_is_single_undo_group(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("ab"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            // 组合 n → ni → 你（每次更新替换旧 marked，不经提交）。
            e.replace_and_mark_utf16(None, "n", None, cx);
            e.replace_and_mark_utf16(None, "ni", None, cx);
            e.replace_and_mark_utf16(None, "你", None, cx);
            assert_eq!(e.text().as_ref(), "ab你", "组合文本落在光标后");
            // 提交组合（mark=false）。
            e.replace_text_utf16(None, "你", cx);
            assert_eq!(e.text().as_ref(), "ab你", "提交替换组合占位");
        });
    });
    // 一次撤销：应整段移除末尾的“你”（回到组合前），不得还原为拼音中间态 ni/n。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "一次撤销应整段移除组合文本“你”（而非还原拼音中间态 ni/n）"
    );
    // 二次撤销：“ab”是初始文本（无撤销单元）→ 栈空，内容保持 ab。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "二次撤销后仍为 ab（组合已整段移除，无逐字符中间态）"
    );
    // 重做：整段恢复“你”。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.redo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab你",
        "Ctrl+Y 应整段恢复组合提交文本"
    );
    // 再撤销一次回到 ab：恢复后就近再撤应仍整段（重做栈细粒度已合并）。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "重做后再撤销应再次整段移除（不得回到拼音中间态）"
    );
}

/// 组合替换已有选区（选中 “xx” 直接打字组合）→ 组合 = 一个撤销单元（组合前选区文本
/// 被整段换掉）。undo 一次应回到选中前的原文。
#[gpui::test]
fn ime_composition_over_selection_is_single_undo_group(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("abxxcd"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|window, cx| {
        ed.update(cx, |e, cx| {
            // 选中 “xx”（字节 2..4 = UTF-16 2..4，全 ASCII）。
            e.set_selected_text_range(2..4, window, cx);
            e.replace_and_mark_utf16(None, "n", None, cx);
            e.replace_and_mark_utf16(None, "ni", None, cx);
            e.replace_text_utf16(None, "你", cx);
            assert_eq!(e.text().as_ref(), "ab你cd", "组合整段替换选中文本");
        });
    });
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "abxxcd",
        "一次撤销应整段换回组合前的选中原文（不得还原为拼音中间态）"
    );
}

/// 组合被**取消**（空替换把组合占位移除）→ 不留孤儿撤销单元：文本回到组合前，undo
/// 不应多出一个可被撤销的“空操作”；随后新组合 + 提交仍各自一个撤销单元。
#[gpui::test]
fn ime_composition_cancel_does_not_leak_undo_units(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("ab"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            e.replace_and_mark_utf16(None, "nih", None, cx);
            assert_eq!(e.text().as_ref(), "abnih", "组合占位");
            // 取消：空替换把组合占位移除、光标回组合起点。
            e.replace_text_utf16(None, "", cx);
            assert_eq!(e.text().as_ref(), "ab", "取消后组合文本被移除");
        });
    });
    // 取消不留撤销单元：undo 应无操作（内容不变），且不报错。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "取消不应留下可撤销的孤儿单元（undo 后仍是 ab）"
    );
    // 取消后新组合 + 提交：仍为一个撤销单元。
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            e.replace_and_mark_utf16(None, "你", None, cx);
            e.replace_text_utf16(None, "你", cx);
            assert_eq!(e.text().as_ref(), "ab你");
        });
    });
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "取消后新组合提交仍整段撤销"
    );
}

/// 组合被普通编辑**打断**（C3 场景：`replace_range` 清 marked）后再直输/开新组合：
/// 不得复用陈旧组合锚点把新输入误当“整段提交”截断（`ime_host_apply_edit` 的
/// 「marked 空即重锚定」护栏）。打断后旧的组合单元保留逐条可撤销 = 安全兜底。
#[gpui::test]
fn ime_composition_interrupted_by_edit_then_commit_is_safe(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("ab"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            // 组合进行中。
            e.replace_and_mark_utf16(None, "n", None, cx);
            e.replace_and_mark_utf16(None, "ni", None, cx);
            assert!(e.marked.is_some(), "前置：组合进行中应有 marked");
            // 普通编辑打断组合（清除 marked，C3 红测同款）。
            e.replace_range(e.caret()..e.caret(), "X", cx);
            assert!(e.marked.is_none(), "打断后 marked 应清空");
            // 打断后直输：不得被陈旧组合锚点当“提交”误截断（护栏：marked 空不走 finish）。
            e.replace_text_utf16(None, "!", cx);
            assert_eq!(e.text().as_ref(), "abniX!", "打断后直输按普通编辑落位");
        });
    });
    // 一次撤销：打断后的合并单元被撤（“X!”）→ 回到组合文本 “abni”（逐单元安全兜底）。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "abni",
        "打断后组合期间逐单元保留可撤销，不被误截断"
    );
    // 继续撤销到组合前：不因陈旧锚点错位/越界 p34（n → ni 逐步回退）。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "组合打断单元逐条撤尽回到组合前，无错位"
    );
}

/// 组合前连续打字（合并成一组撤销单元）+ 组合提交：组合 = 独立的单一撤销单元，组合前
/// 的打字组保持各自合并语义不被吞并——undo 先去组合、再一次去整组打字。
#[gpui::test]
fn ime_composition_after_typing_preserves_typing_undo_group(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("ab"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            // 连续打字 zz（合并为一组撤销单元）。
            e.replace_range(2..2, "z", cx);
            e.replace_range(3..3, "z", cx);
            assert_eq!(e.text().as_ref(), "abzz");
            // 组合 n → ni → 提交 你。
            e.replace_and_mark_utf16(None, "n", None, cx);
            e.replace_and_mark_utf16(None, "ni", None, cx);
            e.replace_text_utf16(None, "你", cx);
            assert_eq!(e.text().as_ref(), "abzz你");
        });
    });
    // 一次撤销：只去组合（“你”），zz 打字组保留。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "abzz",
        "组合 = 单一撤销单元，不吞并组合前打字"
    );
    // 再一次撤销：整组移除 zz（打字合并行为不变）。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "组合前连续打字仍按一组撤销（普通英文打字合并行为不改变）"
    );
}

/// 红测（评审 B）：组合**取消**（空替换）后 `finish_ime_compose` 结束时**未复位**
/// `last_edit`/`last_edit_at` 合并链——取消的空替换经 `record_undo_unit` 记
/// Backspace 意图、`open_unit` 又已置 None；随后 300ms 内做**同意图邻接**编辑（取消后
/// 立即退格）→ `should_merge_undo` true → `record_undo_unit` 对 None 的 `open_unit`
/// `expect("能合并必已有打开的单元")` **unwrap 崩溃**。修复 = finish 末尾同 begin 复位
/// 合并链；断言 = 不 panic、文本正确、可再 undo 一次。
#[gpui::test]
fn ime_composition_cancel_then_adjacent_backspace_does_not_panic(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("ab"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_caret(2);
            // 组合进行中。
            e.replace_and_mark_utf16(None, "n", None, cx);
            e.replace_and_mark_utf16(None, "nih", None, cx);
            assert_eq!(e.text().as_ref(), "abnih", "组合占位");
            // 取消：空替换把组合占位移除（finish 空文本路径，cursor 回组合起点）。
            e.replace_and_mark_utf16(None, "", None, cx);
            assert_eq!(e.text().as_ref(), "ab", "取消后组合文本被移除");
            // 300ms 内立即退格（同意图邻接：上一编辑 Backspace、r.end==s、同窗无停顿）
            // ——不得对 None 的 open_unit 合并而 panic，应正常删 “b”。
            e.backspace(cx);
            assert_eq!(e.text().as_ref(), "a", "取消后立即退格应正常删前一字符");
        });
    });
    // 退格生成的单元可正常撤销：恢复 “b”。
    vcx.update(|_, cx| ed.update(cx, |e, cx| e.undo(cx)));
    assert_eq!(
        vcx.update(|_, cx| ed.read(cx).text().as_ref().to_string()),
        "ab",
        "取消组合后的退格应可独立撤销（无合并崩溃残留）"
    );
}
