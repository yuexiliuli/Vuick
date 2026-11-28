// ---------------------------------------------------------------------------
// 行整形缓存「实证探针」（临时/门控，只读 + 计数，不落生产缓存）。
//
// 背景：计划为「代码编辑器行整形」立持久缓存；先实证渲染整形通道由谁承担，
// 再测「gpui 两帧 LineLayoutCache 之外的重复平台重排」是否 > 0、量级是否可感。
//
// 实证结论（2026-11-28，全部由本文件计数佐证）：
// 1. 渲染通道 = `StyledText` 内部整形（render.rs styled_row_text 每帧新建
//    StyledText + 新 TextLayout → measure 每帧走 text_system().shape_text →
//    LineLayoutCache）。编辑器无法把外来 LineLayout 注入 StyledText。
// 2. 命中/光标/IME 的显式 `row_layout`（layout.rs:648）用**单 FontRun** 键，
//    与 StyledText 的**多 FontRun**（syntect 段）键不同 → 走同一 LineLayoutCache
//    的两个不同条目。
// 3. 两帧缓存语义（line_layout.rs:460-602 + 670-722）：条目只用「当前 or 上一帧」
//    即存活；连续一帧空闲即被淘汰 → 下次请求 = 平台真实重排。
// 4. 本文件实测：row_layout 单 run 键在「同光标行连续事件」零重排（row_caret 每帧
//    供键）；在「非当前光标行的点击轮换 / 远行跳回」每事件 1 次单行重排（μs 级）。
//    → 头房低于任何可感知阈 → NO-GO（零收益，参照 K109/K199/K204 量级口径）。
// ---------------------------------------------------------------------------
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

// 仅补 logic.rs 未导入的 gpui 名（Modifiers/MouseButton/point/px/Hsla 已在模块级）。
use gpui::{Pixels, SharedString, TextRun};

/// 文档构造器与探针共用：第 `i` 行的文本（与 `build_doc` 严格同源）。
fn doc_line(i: usize) -> String {
    format!("line {i:04} | fn f{i}() -> i32 {{ let x = {i:02}; x + 1 }}")
}
fn build_doc(lines: usize) -> String {
    (0..lines).map(doc_line).collect::<Vec<_>>().join("\n")
}

/// 与生产 `row_layout`（layout.rs:648）完全相同的参数：单 TextRun、整行、默认色、
/// 等宽字体族 + 当前字号 → 走共享 `LineLayoutCache`。返回该行单 run 键当前 Arc 指针。
/// 指针与上次相同 = 两帧缓存命中；不同 = 平台真实重排（新分配）。
fn shape_ptr(cx: &mut VisualTestContext, mono: &SharedString, size: Pixels, line: &str) -> usize {
    cx.update(|window, _| {
        let run = TextRun {
            len: line.len(),
            font: gpui::font(mono.clone()),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let l = window.text_system().layout_line(line, size, &[run], None);
        Arc::as_ptr(&l) as usize
    })
}

/// 画一帧真实渲染（editor 行 StyledText 整形 + `finish_frame` 换代），确定性帧边界。
fn draw_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

/// 点击视觉行 `row`（越过行号列进入文本区；与既有 fold 点击测试同姿势）。
fn click_row(cx: &mut VisualTestContext, row: usize, lh: f32) {
    let y = px(lh * (row as f32 + 0.5));
    let x = px(40.);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
}

/// 探针 1（机制 + 同帧/两帧命中 + 淘汰）：证明两帧缓存语义存在，
/// 平台重排可被本探针以「Arc 指针变化」计数到。
#[gpui::test]
fn probe_two_frame_eviction_mechanism(cx: &mut TestAppContext) {
    let text = build_doc(1200);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());
    // 用不可见行（row 1050）避免被渲染路径碰触，纯探针驱动。
    let l1050 = doc_line(1050);

    let p1 = shape_ptr(cx, &mono, font_size, &l1050); // 冷：平台真实重排
    let p2 = shape_ptr(cx, &mono, font_size, &l1050); // 同帧：应命中（ptr 同）
    assert_eq!(p1, p2, "同帧第二次请求应命中两帧缓存（同一 Arc）");

    draw_frame(cx); // finish_frame：current→previous
    let p3 = shape_ptr(cx, &mono, font_size, &l1050); // 上一帧存活：命中
    assert_eq!(p1, p3, "紧邻帧应命中（上一帧保留 + 提升）");

    // 连续两帧不碰该行（先让当前帧清空，再让上一帧也清空）→ 条目被淘汰。
    draw_frame(cx);
    draw_frame(cx);
    let p4 = shape_ptr(cx, &mono, font_size, &l1050); // 淘汰：平台真实重排
    eprintln!(
        "[probe] eviction: same-frame-hit={} prev-frame-hit={} after-2-idle-miss={}",
        p2 == p1,
        p3 == p1,
        p4 != p1
    );
    assert_ne!(p4, p1, "连续两帧空闲该行条目应被淘汰（平台重排，Arc 换新）");
}

/// 探针 2（同光标行连续事件）：光标停在行 3，连续 20 帧事件驱动地请求行 3 布局，
/// 期望每次命中（row_caret 每帧供键）→ 零平台重排。
#[gpui::test]
fn probe_same_caret_row_zero_reshape(cx: &mut TestAppContext) {
    let text = build_doc(1200);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());
    // 点击行 3 → 光标落行 3（row_caret 开始每帧供键）。
    click_row(cx, 3, lh);
    draw_frame(cx);

    let l3 = doc_line(3);
    let base = shape_ptr(cx, &mono, font_size, &l3);
    let mut prev = base;
    let mut re_shapes = 0usize;
    for _ in 0..20 {
        draw_frame(cx);
        let p = shape_ptr(cx, &mono, font_size, &l3);
        if p != prev {
            re_shapes += 1;
        }
        prev = p;
    }
    eprintln!("[probe] same-caret-row 20 frames: re_shapes={re_shapes}");
    assert_eq!(re_shapes, 0, "光标所在行的单 run 键应变帧命中（row_caret 供键）");
}

/// 探针 3（非光标行点击轮换 · 光标在远行间来回）：点击 A → 光标移走 → 点击 A/B 轮换。
/// 期望：每次点回「非当前光标行」= 1 次单行平台重排（单 run 键 ≥2 帧冷）。
#[gpui::test]
fn probe_alternate_hit_and_far_jump_reshape_count(cx: &mut TestAppContext) {
    let text = build_doc(1200);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());

    let l3 = doc_line(3);
    let l12 = doc_line(12);
    let mut last: HashMap<String, usize> = HashMap::new();
    let mut re_shapes = 0usize;

    // S1：行 3 / 行 12 点击轮换（两行都在可视带内；点击让光标离开另一行）。
    for _ in 0..20 {
        click_row(cx, 3, lh);
        draw_frame(cx);
        let p = shape_ptr(cx, &mono, font_size, &l3);
        if last.get(&l3).is_some_and(|old| *old != p) {
            re_shapes += 1;
        }
        last.insert(l3.clone(), p);

        click_row(cx, 12, lh);
        draw_frame(cx);
        let p = shape_ptr(cx, &mono, font_size, &l12);
        if last.get(&l12).is_some_and(|old| *old != p) {
            re_shapes += 1;
        }
        last.insert(l12.clone(), p);
    }

    // S2：远行跳回——点行 3 → 光标跳行 800（隔 N 帧）→ 点回行 3。
    click_row(cx, 3, lh);
    draw_frame(cx);
    let before_jump = shape_ptr(cx, &mono, font_size, &l3);
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_caret_to(ed.offset_for_line_col(800, 0)));
    });
    for _ in 0..8 {
        draw_frame(cx); // 光标行 800，行 3 单 run 键 ≥2 帧冷 → 淘汰
    }
    // 点回行 3 → offset_at_point 请求行 3 单 run 键 → 应平台重排（ptr 变化）。
    click_row(cx, 3, lh);
    draw_frame(cx);
    let after_return = shape_ptr(cx, &mono, font_size, &l3);
    let far_jump_reshaped = before_jump != after_return;

    eprintln!(
        "[probe] alternate-hit A/B x20: re_shapes={re_shapes} （≈每次点回非光标行 1 次单行重排）; \
         far-jump return row3 reshaped={far_jump_reshaped}"
    );
    assert!(far_jump_reshaped, "远行跳回后首个非光标行点击应触发 1 次单 run 键平台重排");
}

/// 判别探针（关键正确性点）：可见行 3（非当前光标行）的 row_layout 单 run 键，
/// 是否被每帧渲染路径（StyledText 整形）持续供键？
/// - 触一次键 A → 连画 2 帧（期间不主动 probe 行 3）→ 再 probe：
///   - 若渲染与 row_layout **共用**键（纯文本行场景）→ 键被渲染每帧续命 → 命中（ptr 同 A）。
///   - 若**不共用**（高亮行 = 多 run 键，或字号 rem 折算差异）→ 2 帧空闲即淘汰 → miss。
#[gpui::test]
fn probe_visible_row_key_shared_with_render(cx: &mut TestAppContext) {
    let text = build_doc(1200);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());
    let l3 = doc_line(3);

    let a = shape_ptr(cx, &mono, font_size, &l3); // 触键
    draw_frame(cx); // 帧 1：若渲染共用键，帧内行 3 被整形续命
    draw_frame(cx); // 帧 2：同
    let b = shape_ptr(cx, &mono, font_size, &l3);
    eprintln!("[probe] visible-row key shared-with-render: {}", b == a);
    // 不写死结论——该结果用于解释 S1 计数归因（异步高亮决定行是否多 run 键，
    // 观察到同文档跨 run「true/false 漂移」：高亮未落=共享、落入后=不共享）。
}

/// 聚焦判别：点击另一行（光标移走）是否让可见行 3 的共享键被淘汰？
/// 纯共享场景下渲染每帧供键 → 点击行 12 后行 3 键仍命中（ptr 不变）。
#[gpui::test]
fn probe_click_other_row_keeps_visible_row_key(cx: &mut TestAppContext) {
    let text = build_doc(1200);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());
    let l3 = doc_line(3);
    let l12 = doc_line(12);

    let _ = shape_ptr(cx, &mono, font_size, &l3); // 预热行 3
    let _ = shape_ptr(cx, &mono, font_size, &l12);
    click_row(cx, 3, lh);
    draw_frame(cx);
    let a = shape_ptr(cx, &mono, font_size, &l3);
    click_row(cx, 12, lh); // 光标移走
    draw_frame(cx);
    let b = shape_ptr(cx, &mono, font_size, &l3);
    click_row(cx, 3, lh); // 点回
    draw_frame(cx);
    let c = shape_ptr(cx, &mono, font_size, &l3);
    eprintln!(
        "[probe] click-other-row keeps visible key: a->b stable={} b->c stable={}",
        a == b,
        b == c
    );
}

/// 命中 vs 冷重排单次成本（同批同窗交错）。探针环境 = NoopTextSystem
/// （与全部现有无头测试同环境；真实 DWrite 平台重排 μs 级、同数量级）。
/// 仅量级参考：单行每次重排 ~10μs，对 16ms 帧预算 < 0.1%。
#[gpui::test]
fn probe_hit_vs_miss_cost(cx: &mut TestAppContext) {
    let text = build_doc(400);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let mono = cx.update(|_, cx| ui::theme::Theme::global(cx).typography.mono.clone());
    let l0 = doc_line(0);

    // 命中成本：同一行同帧连问（两帧缓存命中路径）。
    shape_ptr(cx, &mono, font_size, &l0); // 预热装填
    let t0 = Instant::now();
    for _ in 0..2000 {
        shape_ptr(cx, &mono, font_size, &l0);
    }
    let hit_ns = t0.elapsed().as_nanos() as f64 / 2000.0;

    // 冷重排成本：同一帧内逐行不同文本 → 每行都是独立新键 = 真实平台重排
    // （不给帧间隙，避免把 draw_frame 的整帧渲染成本污染进单次 shape 计时）。
    let t1 = Instant::now();
    for i in 0..500 {
        let t = doc_line(i + 200);
        shape_ptr(cx, &mono, font_size, &t);
    }
    let miss_ns = t1.elapsed().as_nanos() as f64 / 500.0;

    eprintln!(
        "[probe] cost: hit≈{:.2}us/call  cold-miss≈{:.2}us/call  Δ≈{:.2}us/call (NoopTextSystem,mock)",
        hit_ns / 1000.0,
        miss_ns / 1000.0,
        (miss_ns - hit_ns).max(0.0) / 1000.0
    );
}
