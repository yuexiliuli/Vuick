// C5：代码块「编辑间隙复用上一份高亮」红测（2026-12-06 批次，与实现同 commit）。
//
// 用户可见闪烁根因：>8 行围栏在**任一行编辑字符**后，内容键 MISS（新内容未就绪）→
// shape 旧实现把 NotReady 降级为「整块纯基色 TextRun」（`shape.rs:751-757`）→ 后台
// 整块重解析完成前先闪一帧素色、再回彩色（「彩色→素色→回色」翻转）。修复 = NotReady
// 分支复用该块**上一份**就绪 runs 撑住彩色，后台完成后由 `on_code_parse_ready`
// 定向作废 + notify 静默替换（压成「旧彩色→新彩色」）。
//
// 判别式（撤修复=红）：
//   ① 内容编辑后、新键未就绪期，`code_parse_stale_runs` 返回**上一份**彩色 runs
//     （撤「NotReady 复用」= 降级纯色=红；本测试锁分支逻辑本身）；
//   ② shape 走真实 `build_frame` 时 NotReady 分支**调用并命中**陈旧复用（
//     `code_parse_stale_hits` 自增；撤 shape 接线=0=红）；
//   ③ 新版本解析完成后 stale 刷新为新版本（撤「完成即刷新」=旧版本滞留=红）；
//   ④ 块换成非 Code（段落）+ 换源后 stale 不残留（撤「同块判定/换源清空」=跨块=红）。
//
// 全部注入式：`code_parse_set_no_spawn` + 手动 `finish_code_parse` 模拟完成，不跑
// 真后台（确定性，K26）。「红」在旧实现 = 无 `code_parse_stale_runs`/`hits` 面
// （增量特性，旧实现编译即红）；上线后四条判别式均为运行时行为断言。
//
// ⚠️ 本文件经 include! 并入 `mod tests`（element/tests.rs），与其它测试文件共享
// 模块命名空间——所有 import 一律放函数体内（对齐 edit_cache.rs 惯例）。

/// 一个 >8 行的闭合 rust 围栏文档（15 内容行，走后台整块解析路径）。
fn stale_fence_doc() -> String {
    String::from(
        "para0 line\n```rust\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\nfn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n\nfn mul(a: i32, b: i32) -> i32 {\n    a * b\n}\n\nfn main() {\n    println!(\"hi\")\n}\n```\ntail line\n",
    )
}

/// 围栏前缀/后缀（换源换档用）。
const FENCE_PREFIX: &str = "para0 line\n```rust\n";
const FENCE_SUFFIX: &str = "```\ntail line\n";

/// 围栏开放行（` ```rust ` 所在行，即代码块 src0）。
const FENCE: usize = 1;

/// 取 `stale_fence_doc()` 中围栏内的代码正文（`(语言, 代码)` 解析键的 code 段）。
fn fence_body(full: &str) -> String {
    full[FENCE_PREFIX.len()..full.len() - FENCE_SUFFIX.len()].to_string()
}

/// ①+②：编辑后、新键未就绪期，shape 应复用**上一份**彩色 runs，而非落素色帧。
#[gpui::test]
fn code_parse_edit_gap_reuses_previous_highlight(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::{CodeParseLookup, CodeParseState};
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = stale_fence_doc();
    let body_v1 = fence_body(&doc);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        assert_eq!(ed.read(cx).doc().line_str(FENCE), "```rust", "前置：围栏行");
        // v1 解析完成（手动模拟）→ 写入「上一份高亮」钉。
        let runs_v1 = syntax::parse_code_lines("rust", &body_v1).expect("rust 应有高亮");
        {
            let k = (
                gpui::SharedString::from("rust"),
                gpui::SharedString::from(body_v1.as_str()),
            );
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k.clone(), CodeParseState::Done(Some(runs_v1.clone())));
            drop(m);
            ed.update(cx, |e, ecx| e.finish_code_parse(&[FENCE], &k, ecx));
        }
        // 编辑一个字符（围栏内、行数不变）：v1 → v2。
        let to_edit = ed.read(cx).text().as_ref().find("    a + b").unwrap();
        ed.update(cx, |e, ecx| {
            e.set_caret(to_edit);
            e.replace_range(to_edit..to_edit + 1, "A", ecx);
        });
        let full_v2 = ed.read(cx).text().as_ref().to_string();
        let body_v2 = fence_body(&full_v2);
        // 编辑间隙：新键未就绪（MISS）。
        assert!(
            matches!(
                ed.read(cx).code_parse_lookup("rust", &body_v2),
                CodeParseLookup::NotReady
            ),
            "编辑后新内容键应未就绪（NotReady）"
        );
        // 判别式①：NotReady 时能取到**上一份** runs（撤复用=降级纯色=红）。
        let stale = ed.read(cx).code_parse_stale_runs("rust", FENCE);
        assert!(
            stale.as_ref().is_some_and(|r| *r == runs_v1),
            "编辑后、重解析完成前应复用上一份彩色 runs（判别式①红）"
        );
        // 判别式②：真实 frame 构建中 shape 的 NotReady 分支调用并命中陈旧复用。
        let hits0 = ed.read(cx).code_parse_stale_hits();
        let frame = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        assert!(
            frame.rows.iter().any(|r| r.kind == crate::markdown::ir::IrKind::Code),
            "代码块应仍在帧内"
        );
        let hits1 = ed.read(cx).code_parse_stale_hits();
        assert!(
            hits1 > hits0,
            "shape NotReady 分支应调用 code_parse_stale 并命中（判别式②红：{hits0}→{hits1}）"
        );
    });
}

/// ③：新版本解析完成后，stale 刷新为新版本（不跨内容版本滞留旧 runs）。
#[gpui::test]
fn code_parse_stale_refreshes_on_new_version(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::CodeParseState;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = stale_fence_doc();
    let body_v1 = fence_body(&doc);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let runs_v1 = syntax::parse_code_lines("rust", &body_v1).unwrap();
        {
            let k = (
                gpui::SharedString::from("rust"),
                gpui::SharedString::from(body_v1.as_str()),
            );
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k.clone(), CodeParseState::Done(Some(runs_v1.clone())));
            drop(m);
            ed.update(cx, |e, ecx| e.finish_code_parse(&[FENCE], &k, ecx));
        }
        assert_eq!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).as_ref(),
            Some(&runs_v1),
            "前置：v1 完成后 stale = v1"
        );
        // 编辑 → v2（引入 `let`/数字等语义 token，v1/v2 高亮 runs 必不同）；v2 解析
        // 完成（模拟）→ stale 应刷新为 v2。
        let to_edit = ed.read(cx).text().as_ref().find("    a + b").unwrap();
        ed.update(cx, |e, ecx| {
            e.replace_range(to_edit..to_edit + "    a + b".len(), "    let x = 1;", ecx);
        });
        let body_v2 = fence_body(ed.read(cx).text().as_ref());
        let runs_v2 = syntax::parse_code_lines("rust", &body_v2).unwrap();
        assert_ne!(runs_v1, runs_v2, "v1 与 v2 内容不同 → 高亮 runs 应不同");
        {
            let k = (
                gpui::SharedString::from("rust"),
                gpui::SharedString::from(body_v2.as_str()),
            );
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k.clone(), CodeParseState::Done(Some(runs_v2.clone())));
            drop(m);
            ed.update(cx, |e, ecx| e.finish_code_parse(&[FENCE], &k, ecx));
        }
        assert_eq!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).as_ref(),
            Some(&runs_v2),
            "新版本解析完成后 stale 应刷新为新版本（判别式③红：旧版本滞留）"
        );
    });
}

/// ④a：块不再是代码块（围栏被抹成普通文字）→ stale 不残留、不再被复用（跨块防护）。
#[gpui::test]
fn code_parse_stale_cleared_when_block_stops_being_code(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::CodeParseState;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = stale_fence_doc();
    let body_v1 = fence_body(&doc);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let runs_v1 = syntax::parse_code_lines("rust", &body_v1).unwrap();
        {
            let k = (
                gpui::SharedString::from("rust"),
                gpui::SharedString::from(body_v1.as_str()),
            );
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k.clone(), CodeParseState::Done(Some(runs_v1)));
            drop(m);
            ed.update(cx, |e, ecx| e.finish_code_parse(&[FENCE], &k, ecx));
        }
        assert!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).is_some(),
            "前置：代码块 stale 应可用"
        );
        // 抹掉开围栏（```rust → hello）：原 src 处不再是代码块。
        let fs = ed.read(cx).text().as_ref().find("```rust").unwrap();
        ed.update(cx, |e, ecx| {
            e.replace_range(fs..fs + "```rust".len(), "hello", ecx);
        });
        assert!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).is_none(),
            "块不再是代码块后 stale 不应被复用（判别式④红：跨块污染）"
        );
    });
}

/// ④b：换源（install_open 打开新文档）→ stale 整清，新文档代码块（即使同 src0）
/// 在首次解析前拿不到旧文档的 runs（换文档后不残留）。
#[gpui::test]
fn code_parse_stale_cleared_on_doc_switch(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::CodeParseState;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let doc = stale_fence_doc();
    let body_v1 = fence_body(&doc);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&doc));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.code_parse_reset_for_test());
        ed.update(cx, |e, _| e.code_parse_set_no_spawn(true));
        let runs_v1 = syntax::parse_code_lines("rust", &body_v1).unwrap();
        {
            let k = (
                gpui::SharedString::from("rust"),
                gpui::SharedString::from(body_v1.as_str()),
            );
            let mut m = ed.read(cx).code_parse.lock().unwrap();
            let _ = m.insert(k.clone(), CodeParseState::Done(Some(runs_v1)));
            drop(m);
            ed.update(cx, |e, ecx| e.finish_code_parse(&[FENCE], &k, ecx));
        }
        assert!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).is_some(),
            "前置：换源前 stale 可用"
        );
        // 换源：打开另一篇同样以 ` ```rust ` 开头（同 src0=1）的 >8 行代码文档。
        let other = WyEditor::open_from_str(gpui::SharedString::from(stale_fence_doc()));
        ed.update(cx, |e, _| e.install_open(other));
        assert!(
            ed.read(cx).code_parse_stale_runs("rust", FENCE).is_none(),
            "换源后 stale 应清空，新文档代码块（未解析前）不得复用旧文档 runs（判别式④红）"
        );
    });
}
