// B1：代码块高亮解析「节流/合并」调度红测（2026-12-06 批次，与实现同 commit）。
//
// 参照 StreamMark.CodeBlockState.cs 的三机制（quote 对照）：
// - 时间节流：同一围栏连续键入（内容逐击变化）时窗口内多次触发合并为一次；
//   开放态（未闭合围栏）延后到「内容静止 ≥ 40ms」才 spawn。
// - 开放态合并：未闭合围栏内容持续变化 → 不启动新整块解析；在途结果对过时内容
//   定向作废（`on_code_parse_ready` 按内容指纹，见 P1-7）。
// - 闭合立即：围栏闭合/内容定格 → 取消节流延迟立即整块着色。
//
// 判别式（K173 真红）：
//   ①大围栏快键（多次内容变更）→ spawn 次数有界（撤节流=每击 spawn=红）；
//   ②闭合后一次立即解析（撤闭合立即=延迟=红）；
//   ③运行中结果对旧内容不落地（撤定向作废=旧结果覆新=红）。
//
// 全部用注入式断言（`code_parse_set_no_spawn`/`code_parse_set_clock` + 手动
// `finish_code_parse` 模拟完成），不跑真后台竞态（fake 调度器姿势，K26）。
//
// ⚠️ 本文件经 include! 并入 `mod tests`（element/tests.rs），与其它测试文件共享
// 模块命名空间——所有 import 一律放函数体内（对齐 edit_cache.rs 惯例），防跨文件
// 重名（Duration 已由 caret_blink、CodeParseState 已由 cache_cap 在模块级引入）。

/// 生成一个 >8 行的大围栏内容（走后台整块解析路径）；`seed` 改变内容模拟逐击打字。
fn code_fence_body(seed: u32) -> String {
    let mut s = String::new();
    for i in 0..12u32 {
        s.push_str(&format!(
            "fn f_{seed}_{i}(a: u32) -> u32 {{\n    a + {i}\n}}\n"
        ));
    }
    s
}

/// 未闭合围栏文档（开放态）：` ```rust ` 后 12 行代码、无关闭围栏，折叠到 EOF。
fn open_fence_doc() -> String {
    let mut s = String::from("para0 preamble line here\n");
    s.push_str("```rust\n");
    s.push_str(&code_fence_body(0));
    s
}

/// 闭合围栏文档：开放态文档追加以 ` ``` ` 关闭 + 尾部段落。
fn closed_fence_doc() -> String {
    let mut s = open_fence_doc();
    s.push_str("```\n");
    s.push_str("para2 tail line\n");
    s
}

/// `(语言, 代码)` 解析键；函数体内引用时可复用于缓存查找断言。
fn parse_key(seed: u32) -> (gpui::SharedString, gpui::SharedString) {
    (
        gpui::SharedString::from("rust"),
        gpui::SharedString::from(code_fence_body(seed)),
    )
}

/// ①+②+开放态合并：大围栏快键（多次内容变更）→ 窗口内合并为一次、开放态延后到静止；
/// 撤节流 = 每击 spawn = 红。
#[gpui::test]
fn code_parse_throttle_merges_fast_typing_bounded_spawns(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = open_fence_doc();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let fence = 1usize;
        assert_eq!(
            ed.read(cx).doc().line_str(fence),
            "```rust",
            "前置：第 {fence} 行应为代码围栏"
        );
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        // 连续 8 次内容变化（打字），全部落在 40ms 节流窗口内；围栏未闭合（开放态）。
        let t0 = std::time::Instant::now();
        for i in 0..8u32 {
            ed.update(
                cx,
                |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(5 * i as u64))),
            );
            let code = code_fence_body(i);
            ed.update(cx, |e, _| e.request_code_parse("rust", &code, fence));
        }
        // 窗口内 sync：开放态 + 节流 → 全部合并，尚未 spawn。
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            0,
            "节流窗口内开放态不应立即 spawn（撤节流=每击 spawn=红）"
        );
        // 内容静止 ≥ 40ms：只 spawn 最近一次内容（8 次合并为 1）。
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(100))));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            1,
            "8 次快键应合并为 1 次整块解析（判别式①红：撤节流=多份解析）"
        );
        // 只有最近一次内容键占位在途；中途内容从未 spawn（缓存无其键）。
        {
            use crate::markdown::wysiwyg::CodeParseState;
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            assert!(
                matches!(m.lookup(&parse_key(7)), Some(CodeParseState::Pending)),
                "最近一次内容键应已占位 Pending（在途）"
            );
            assert!(
                m.lookup(&parse_key(3)).is_none(),
                "中途内容（seed 3）从未 spawn，缓存不应有其键"
            );
        }
        // 继续键入（在途 + 开放态）→ 不并发提新解析，spawn 数不变。
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(105))));
        let code9 = code_fence_body(9);
        ed.update(cx, |e, _| e.request_code_parse("rust", &code9, fence));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            1,
            "在途+开放态：继续键入不应并发提新整块解析"
        );
    });
}

/// ②/闭合立即：闭合围栏（内容定格）取消节流延迟立即解析——单次请求、不推进时钟
/// 即应 spawn（撤闭合立即 = 延迟 = 红）。
#[gpui::test]
fn code_parse_closed_fence_spawns_immediately(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = closed_fence_doc();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let t0 = std::time::Instant::now();
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0)));
        let code = code_fence_body(0);
        let fence = 1usize;
        ed.update(cx, |e, _| e.request_code_parse("rust", &code, fence));
        // 不推进时钟（仍在节流窗口内）：闭合态应取消延迟立即 spawn。
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            1,
            "闭合围栏应取消节流延迟立即解析（判别式②红：撤闭合立即=延迟）"
        );
    });
}

/// ②/闭合过渡：开放围栏快键（窗口内延后）→ 键入关闭围栏 → 取消延迟立即 spawn。
/// 通过真实文档编辑（`replace_range` 追加 ` ``` `）翻转围栏开关态，忠实模拟生产路径。
#[gpui::test]
fn code_parse_close_transition_cancels_throttle_delay(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = open_fence_doc();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let fence = 1usize;
        assert_eq!(ed.read(cx).doc().line_str(fence), "```rust");
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let t0 = std::time::Instant::now();
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0)));
        let code = code_fence_body(0);
        // 开放围栏：窗口内延后，不 spawn。
        ed.update(cx, |e, _| e.request_code_parse("rust", &code, fence));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(ed.read(cx).code_parse_spawns(), 0, "开放态窗口内应延后");
        // 键入关闭围栏 ```（真实 doc 编辑 → 围栏变闭合）。
        assert!(ed.read(cx).fence_dbg_open(fence), "前置：编辑前围栏应未闭合");
        let doc_len = ed.read(cx).doc().len();
        ed.update(cx, |e, ecx| e.replace_range(doc_len..doc_len, "```\n", ecx));
        assert!(!ed.read(cx).fence_dbg_open(fence), "编辑后围栏应闭合");
        // 仍在节流窗口内再请求同一内容（闭合）→ 立即 spawn（取消延迟）。
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(5))));
        ed.update(cx, |e, _| e.request_code_parse("rust", &code, fence));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            1,
            "闭合过渡应取消节流延迟立即整块着色（判别式②红：撤闭合立即=延迟）"
        );
    });
}

/// ③/运行中合并 + 定向作废：k1 在途时连续变更 k2/k3 → 不并发提新键；k1 完成后只评估
/// 最近键 k3；k1 的过时结果不落地到新内容（撤定向作废 = 旧结果覆新 = 红）。
#[gpui::test]
fn code_parse_in_flight_merge_and_stale_result_not_applied(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::{CodeParseLookup, CodeParseState};
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = closed_fence_doc();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let fence = 1usize;
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let t0 = std::time::Instant::now();
        // k1 spawn 在途。
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0)));
        ed.update(cx, |e, _| e.request_code_parse("rust", &code_fence_body(1), fence));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(ed.read(cx).code_parse_spawns(), 1, "k1 应启动在途");
        // 在途期间连续变更 k2/k3：不并发提新键（运行中合并）。
        for i in 0..2u32 {
            ed.update(
                cx,
                |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(5 + 5 * i as u64))),
            );
            let code = code_fence_body(2 + i);
            ed.update(cx, |e, _| e.request_code_parse("rust", &code, fence));
            ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        }
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            1,
            "在途期间变更内容不应并发提新解析（运行中合并）"
        );
        // k1 完成（写 Done + finish 释放）。过时结果不得落地到新内容（k3）。
        let k1 = parse_key(1);
        {
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k1.clone(), CodeParseState::Done(None));
        }
        ed.update(cx, |e, ecx| e.finish_code_parse(&[fence], &k1, ecx));
        // k3 内容尚未解析：lookup NotReady（k1 的过时结果未覆盖 k3）；
        // k1 自身键就绪（旧结果只存在自己键下）。
        assert!(
            matches!(
                ed.read(cx).code_parse_lookup("rust", &code_fence_body(3)),
                CodeParseLookup::NotReady
            ),
            "k1 过时完成不得把结果覆写到新内容 k3（判别式③红）"
        );
        {
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            assert!(m.lookup(&parse_key(2)).is_none(), "k2 从未 spawn，缓存不应有其键");
        }
        assert!(
            matches!(
                ed.read(cx).code_parse_lookup("rust", &code_fence_body(1)),
                CodeParseLookup::Ready(_)
            ),
            "k1 结果应只存在自己键下（Old result keyed to old content）"
        );
        // k1 完成释放后：只评估最近登记键 k3 → spawn（k2 并入 k3）。
        ed.update(cx, |e, _| e.code_parse_set_clock(Some(t0 + std::time::Duration::from_millis(100))));
        ed.update(cx, |e, ecx| e.sync_code_parse(ecx));
        assert_eq!(
            ed.read(cx).code_parse_spawns(),
            2,
            "k1 完成后只 spawn 最近键 k3（k2 并入 k3），总数 2 而非 3"
        );
    });
}
