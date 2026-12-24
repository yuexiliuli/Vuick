// batch3A 回归：导航字符边界、block_regions 增量、主题/字号/数学源失效、
// src_line 视图态平移、数学换色在途守卫、块/行内公式键空间隔离、换源清 mermaid 缩放。

fn b3a_geom(ed: &WyEditor, window: &mut Window) -> (f32, Vec<(usize, f32, f32)>) {
    let f = build_frame(ed, window, px(600.), (0., 999_999.));
    (
        f32::from(f.total),
        f.rows
            .iter()
            .map(|r| (r.src_line, f32::from(r.top), f32::from(r.height)))
            .collect(),
    )
}

fn b3a_assert_geom_eq(
    got: &(f32, Vec<(usize, f32, f32)>),
    want: &(f32, Vec<(usize, f32, f32)>),
    label: &str,
) {
    assert!(
        (got.0 - want.0).abs() < 0.01,
        "{label}: total 不一致 got={} want={}",
        got.0,
        want.0
    );
    assert_eq!(got.1.len(), want.1.len(), "{label}: 行数不一致");
    for (g, w) in got.1.iter().zip(want.1.iter()) {
        assert_eq!(g.0, w.0, "{label}: src_line 不一致 got={g:?} want={w:?}");
        assert!(
            (g.1 - w.1).abs() < 0.01 && (g.2 - w.2).abs() < 0.01,
            "{label}: 行几何不一致 got={g:?} want={w:?}"
        );
    }
}

fn b3a_full_rebuild_geom(
    ed: &Entity<WyEditor>,
    window: &mut Window,
    cx: &mut gpui::App,
) -> (f32, Vec<(usize, f32, f32)>) {
    ed.update(cx, |e, _| {
        let rd = e.rd.borrow();
        *rd.frame.borrow_mut() = None;
        *rd.block_layout.borrow_mut() = None;
        *rd.fold_plan.borrow_mut() = None;
        rd.struct_edit_pending.set(false);
        rd.shape_rows.borrow_mut().clear();
        rd.notdef_retry.borrow_mut().clear();
    });
    b3a_geom(ed.read(cx), window)
}

#[gpui::test]
fn arrow_right_and_vertical_move_respect_utf8_boundaries_and_char_columns(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("# 中文\n第二行\n"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.set_caret(0));
        ed.update(cx, |e, _| e.move_right());
        let caret = ed.read(cx).caret();
        assert!(
            ed.read(cx).content().is_char_boundary(caret),
            "Right 从段前移动后应落 UTF-8 字符边界，实得 {caret}"
        );
        assert_eq!(caret, 5, "# 中` 之后应为字节 5");
    });

    let (host2, vcx2) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("aa\nbb\n"));
        WyHost { ed }
    });
    let vcx2: &mut VisualTestContext = vcx2;
    vcx2.update(|_window, cx: &mut App| {
        let ed = host2.read(cx).ed.clone();
        ed.update(cx, |e, _| e.set_caret(2));
        ed.update(cx, |e, _| e.move_down());
        assert_eq!(ed.read(cx).caret(), 5, "从 `aa` 行尾 Down 应落 `bb` 段尾（不丢末列）");
    });

    let (host3, vcx3) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("甲乙丙\nABCDE\n"));
        WyHost { ed }
    });
    let vcx3: &mut VisualTestContext = vcx3;
    vcx3.update(|_window, cx: &mut App| {
        let ed = host3.read(cx).ed.clone();
        // 行 1（"ABCDE"，起点 10）字符列 3 → 上移到行 0 三字符之后（字节 9）。
        ed.update(cx, |e, _| e.set_caret(13));
        ed.update(cx, |e, _| e.move_up());
        let up = ed.read(cx).caret();
        assert!(
            ed.read(cx).content().is_char_boundary(up),
            "CJK 上移应落字符边界，实得 {up}"
        );
        assert_eq!(up, 9, "上移应按字符列落 `甲乙丙` 段尾");
        ed.update(cx, |e, _| e.move_down());
        assert_eq!(ed.read(cx).caret(), 13, "下移应按字符列回到行 1 第 3 列");
    });
}

#[gpui::test]
fn block_regions_incremental_handles_block_deletion_and_multi_block_paste(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "前文\n```rust\nlet a = 1;\nlet b = 2;\n```\n后文\n";
    let (deleted, inc_del) = {
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
            WyHost { ed }
        });
        let vcx: &mut VisualTestContext = vcx;
        vcx.update(|_window, cx: &mut App| {
            let ed = host.read(cx).ed.clone();
            let src = ed.read(cx).content().find("```rust").unwrap();
            let block = "```rust\nlet a = 1;\nlet b = 2;\n```\n";
            ed.update(cx, |e, ecx| e.replace_range(src..src + block.len(), "", ecx));
            (
                ed.read(cx).content().to_string(),
                ed.read(cx).block_regions.clone(),
            )
        })
    };
    assert_eq!(deleted, "前文\n后文\n");
    {
        let (full, _vcx_full) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&deleted));
            WyHost { ed }
        });
        let want = _vcx_full.update(|_window, cx: &mut App| {
            full.read(cx).ed.read(cx).block_regions.clone()
        });
        assert!(want.is_empty(), "删除后全量参照应无块区域");
        assert_eq!(inc_del, want, "删除整个代码块后不得残留平移的幽灵区域");
    }

    let paste_text = "前\n占位\n后\n";
    let multi = "```rust\nlet a = 1;\n```\n\n| h1 | h2 |\n|---|---|\n| x | y |\n";
    let (pasted, inc_paste) = {
        let (host2, vcx2) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(paste_text));
            WyHost { ed }
        });
        let vcx2: &mut VisualTestContext = vcx2;
        vcx2.update(|_window, cx: &mut App| {
            let ed = host2.read(cx).ed.clone();
            let at = ed.read(cx).content().find("占位").unwrap();
            ed.update(cx, |e, ecx| {
                e.replace_range(at..at + "占位".len(), multi, ecx)
            });
            (
                ed.read(cx).content().to_string(),
                ed.read(cx).block_regions.clone(),
            )
        })
    };
    {
        let (full2, _vcx_full2) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&pasted));
            WyHost { ed }
        });
        let want = _vcx_full2.update(|_window, cx: &mut App| {
            full2.read(cx).ed.read(cx).block_regions.clone()
        });
        assert!(
            want.iter().any(|r| matches!(r, crate::markdown::wysiwyg::BlockRegion::Code { .. })),
            "粘贴参照应含代码块"
        );
        assert!(
            want.iter().any(|r| matches!(r, crate::markdown::wysiwyg::BlockRegion::Table { .. })),
            "粘贴参照应含表格块"
        );
        assert_eq!(inc_paste, want, "一次粘贴多个代码/表格块后 block_regions 必须与全量一致");
    }
}

#[gpui::test]
fn block_regions_rebuilds_when_fence_removal_exposes_table_and_code_with_same_block_count(
    cx: &mut TestAppContext,
) {
    use crate::markdown::wysiwyg::BlockRegion;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "```\n| h1 | h2 |\n|---|---|\n| x | y |\n```\n尾\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let (edited, regions) = vcx.update(|_window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        assert_eq!(
            ed.read(cx).block_regions,
            vec![BlockRegion::Code { lo: 1, hi: 3 }],
            "前置：整段原为代码块"
        );
        let before_blocks = ed.read(cx).doc().block_count();
        ed.update(cx, |e, ecx| e.replace_range(0..3, "", ecx));
        let after_blocks = ed.read(cx).doc().block_count();
        assert_eq!(before_blocks, after_blocks, "反例前提：块数不变");
        (
            ed.read(cx).content().to_string(),
            ed.read(cx).block_regions.clone(),
        )
    });
    assert_eq!(edited, "\n| h1 | h2 |\n|---|---|\n| x | y |\n```\n尾\n");
    let expected = vec![
        BlockRegion::Table {
            header: 1,
            dlo: 3,
            dhi: 3,
        },
        BlockRegion::Code { lo: 5, hi: 6 },
    ];
    assert_eq!(regions, expected, "删除开围栏后应暴露表格与该行新开的代码块");
    let (full, _vcx_full) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&edited));
        WyHost { ed }
    });
    let want = _vcx_full.update(|_window, cx: &mut App| {
        full.read(cx).ed.read(cx).block_regions.clone()
    });
    assert_eq!(regions, want, "修复后区域必须与全量重建一致");
}

#[gpui::test]
fn empty_code_block_region_keeps_fences_readonly_and_next_line_separate(
    cx: &mut TestAppContext,
) {
    use crate::markdown::wysiwyg::BlockRegion;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "前\n```\n```\n尾\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let edited = vcx.update(|_window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        assert_eq!(
            ed.read(cx).block_regions,
            vec![BlockRegion::Code { lo: 2, hi: 1 }],
            "空代码块无内容行（lo > hi），不得把闭围栏当内容行"
        );
        assert!(ed.read(cx).is_fence_line_for_test(1), "开围栏行仍为围栏");
        assert!(ed.read(cx).is_fence_line_for_test(2), "闭围栏行仍为围栏");
        assert!(
            !ed.read(cx).in_block_content_for_test(2),
            "闭围栏不得被判为可编辑内容行"
        );
        assert!(
            !ed.read(cx).in_block_content_for_test(3),
            "下一行（尾）不得被空代码块区域多占"
        );
        // 编辑下一行（结构编辑插入换行）：空代码块区域保持。
        let at = ed.read(cx).content().find('尾').unwrap();
        ed.update(cx, |e, ecx| e.replace_range(at..at, "改\n", ecx));
        assert_eq!(
            ed.read(cx).block_regions,
            vec![BlockRegion::Code { lo: 2, hi: 1 }],
            "编辑下一行后空代码块区域不得漂移"
        );
        ed.read(cx).content().to_string()
    });
    let inc_regions = vcx.update(|_window, cx: &mut App| {
        host.read(cx).ed.read(cx).block_regions.clone()
    });
    let (full, vcx_full) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&edited));
        WyHost { ed }
    });
    let want_regions = vcx_full.update(|_window, cx: &mut App| {
        full.read(cx).ed.read(cx).block_regions.clone()
    });
    assert_eq!(
        inc_regions, want_regions,
        "空代码块区域应与全量重建一致"
    );

    // 非空代码块的开/闭围栏仍为围栏，内容行仍可编辑。
    let (host2, vcx2) = cx.add_window_view(|window, cx| {
        let ed =
            cx.new(|cx| WyEditor::new(window, cx).with_text("前\n```rust\nx\n```\n尾\n"));
        WyHost { ed }
    });
    let _ = vcx2.update(|_window, cx: &mut App| {
        let ed = host2.read(cx).ed.clone();
        assert_eq!(
            ed.read(cx).block_regions,
            vec![BlockRegion::Code { lo: 2, hi: 2 }],
            "非空代码块内容行应仅含 x"
        );
        assert!(ed.read(cx).is_fence_line_for_test(1));
        assert!(ed.read(cx).is_fence_line_for_test(3));
        assert!(ed.read(cx).in_block_content_for_test(2));
        assert!(!ed.read(cx).in_block_content_for_test(4));
    });
}

#[gpui::test]
fn theme_font_and_zoom_invalidate_fold_plan_and_layout_like_full_rebuild(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "## 折叠标题\n折叠段落一\n折叠段落二\n# 数学区\n$$\nx\n$$\n尾段落\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, ecx| e.toggle_heading_fold_at_line(0, ecx));
        let _base = b3a_geom(ed.read(cx), window);
        let mut prev_epoch = ed.read(cx).block_layout_epoch();
        let mut prev_keys = ed.read(cx).fold_plan_cached_keys();
        let mut prev_tgen = ed.read(cx).rd.borrow().theme_gen.get();
        assert!(
            prev_epoch.is_some() && prev_keys.is_some(),
            "前置：应已建立布局与折叠计划缓存"
        );

        ed.update(cx, |e, _| e.set_font_size(px(22.)));
        let got_font = b3a_geom(ed.read(cx), window);
        let want_font = b3a_full_rebuild_geom(&ed, window, cx);
        b3a_assert_geom_eq(&got_font, &want_font, "set_font_size 字号变更");
        let epoch = ed.read(cx).block_layout_epoch();
        let keys = ed.read(cx).fold_plan_cached_keys();
        let tgen = ed.read(cx).rd.borrow().theme_gen.get();
        assert!(tgen > prev_tgen, "set_font_size 应推进 theme_gen");
        assert_ne!(epoch, prev_epoch, "set_font_size 应更换 height_epoch");
        assert_ne!(keys, prev_keys, "set_font_size 应更换 fold_plan 缓存键");
        prev_epoch = epoch;
        prev_keys = keys;
        prev_tgen = tgen;

        let mut th = { ed.read(cx).rd.borrow().theme.clone() };
        th.accent = gpui::rgb(0x336699).into();
        th.text = gpui::rgb(0x112233).into();
        // 改变行高/字号相关排版数值：纯颜色变化无法暴露几何失效（此测试要抓几何）。
        th.para_line = px(34.);
        th.code_line = px(30.);
        th.font_size = px(21.);
        ed.update(cx, |e, _| e.set_theme(th));
        let got_theme = b3a_geom(ed.read(cx), window);
        let want_theme = b3a_full_rebuild_geom(&ed, window, cx);
        b3a_assert_geom_eq(&got_theme, &want_theme, "set_theme 主题变更");
        assert!(
            (got_theme.0 - got_font.0).abs() > 0.01,
            "主题行高变化应改变总高：font={} theme={}",
            got_font.0,
            got_theme.0
        );
        let epoch = ed.read(cx).block_layout_epoch();
        let keys = ed.read(cx).fold_plan_cached_keys();
        let tgen = ed.read(cx).rd.borrow().theme_gen.get();
        assert!(tgen > prev_tgen, "set_theme 应推进 theme_gen");
        assert_ne!(epoch, prev_epoch, "set_theme 应更换 height_epoch");
        assert_ne!(keys, prev_keys, "set_theme 应更换 fold_plan 缓存键");
        prev_epoch = epoch;
        prev_keys = keys;
        prev_tgen = tgen;

        ed.update(cx, |e, _| e.prepare_font_zoom(px(18.), window));
        let got_zoom = b3a_geom(ed.read(cx), window);
        let want_zoom = b3a_full_rebuild_geom(&ed, window, cx);
        b3a_assert_geom_eq(&got_zoom, &want_zoom, "prepare_font_zoom 字号缩放");
        let tgen2 = ed.read(cx).rd.borrow().theme_gen.get();
        assert!(tgen2 > prev_tgen, "prepare_font_zoom 应推进 theme_gen");
        assert_ne!(
            ed.read(cx).block_layout_epoch(),
            prev_epoch,
            "prepare_font_zoom 应更换 height_epoch"
        );
        assert_ne!(
            ed.read(cx).fold_plan_cached_keys(),
            prev_keys,
            "prepare_font_zoom 应更换 fold_plan 缓存键"
        );
    });
}

#[gpui::test]
fn fold_plan_key_tracks_theme_gen_even_with_same_epoch(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "## 折叠标题\n折叠体\n$$\nx\n$$\n尾\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let _ = b3a_geom(ed.read(cx), window);
        let (keys_before, same_plan, changed_plan, keys_after) = ed.update(cx, |e, _| {
            let (epoch, base, mgen) = {
                let rd = e.rd.borrow();
                let (epoch, base) = rd
                    .block_layout
                    .borrow()
                    .as_ref()
                    .map(|(ep, b)| (*ep, b.clone()))
                    .expect("前置：基础布局已建");
                (epoch, base, rd.math_gen.get())
            };
            let before_keys = e
                .rd
                .borrow()
                .fold_plan
                .borrow()
                .as_ref()
                .map(|(k, m, _)| (*k, *m))
                .expect("前置：折叠计划已缓存");
            let p0 = markdown_wysiwyg_engine::frame::fold_plan(
                &e.rd,
                &e.doc,
                base.clone(),
                epoch,
                mgen,
            );
            // 只推进 theme_gen（不删缓存、不改 epoch/mgen）：key 自身必须包含 theme_gen。
            let tg = e.rd.borrow().theme_gen.get();
            e.rd.borrow().theme_gen.set(tg.wrapping_add(1));
            let p1 = markdown_wysiwyg_engine::frame::fold_plan(&e.rd, &e.doc, base, epoch, mgen);
            let after_keys = e
                .rd
                .borrow()
                .fold_plan
                .borrow()
                .as_ref()
                .map(|(k, m, _)| (*k, *m))
                .expect("重建后应写回缓存");
            (
                before_keys,
                std::rc::Rc::ptr_eq(&p0, &p1),
                !std::rc::Rc::ptr_eq(&p0, &p1),
                after_keys,
            )
        });
        assert!(
            changed_plan && !same_plan,
            "只有 theme_gen 变化时必须重建 fold_plan（不得命中旧缓存）"
        );
        assert_ne!(keys_after.0, keys_before.0, "key 必须随 theme_gen 变化");
        assert_ne!(
            keys_after.1, keys_before.1,
            "marker_key 必须随 theme_gen 变化"
        );
    });
}

#[gpui::test]
fn math_block_source_patch_updates_cached_card_height_and_total(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "$$\nx\n$$\n尾\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let end = ed.read(cx).content().len();
        ed.update(cx, |e, _| e.set_caret(end));
        let f0 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let h0 = f0
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(super::BlockCard::Math { .. })))
            .map(|r| f32::from(r.height))
            .expect("初始数学卡");
        let total0 = f32::from(f0.total);
        let v0 = ed.read(cx).rd.borrow().math_source_ver.get();
        let at = ed.read(cx).content().find('x').unwrap();
        ed.update(cx, |e, ecx| {
            e.replace_range(at..at + 1, "\\int_0^1 x dx", ecx)
        });
        let end2 = ed.read(cx).content().len();
        ed.update(cx, |e, _| e.set_caret(end2));
        assert_eq!(
            ed.read(cx).rd.borrow().math_source_ver.get(),
            v0 + 1,
            "非结构编辑改数学块 source 应推进最小版本"
        );
        let f1 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let h1 = f1
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(super::BlockCard::Math { .. })))
            .map(|r| f32::from(r.height))
            .expect("修改后数学卡");
        assert!(
            h1 > h0 + 1.0,
            "高算子公式卡高应立即重算增大：before={h0} after={h1}"
        );
        assert!(
            f32::from(f1.total) > total0 + 1.0,
            "整篇总高应随数学卡高同步更新：before={total0} after={}",
            f32::from(f1.total)
        );
    });
}

#[gpui::test]
fn src_line_view_state_shifts_with_edit_and_drops_window_keys(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "行0\n```rust\nlet a = 1;\n```\n行4\n```rust\nlet b = 2;\n```\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_window, cx: &mut App| {
        use markdown_wysiwyg_engine::model::HScrollKind;
        let ed = host.read(cx).ed.clone();
        let old_lines = [0usize, 1, 4, 5];
        for &l in &old_lines {
            let v = 100. + l as f32;
            ed.read(cx).set_code_h_scroll(l, v);
            ed.read(cx).set_table_h_scroll(l, v + 1.);
            ed.read(cx).set_math_h_scroll(l, v + 2.);
            ed.read(cx).set_math_natural_w(l, 4000. + l as f32);
            ed.read(cx).set_mermaid_zoom(l, 1.1 + l as f32 * 0.1);
        }
        {
            let rd = ed.read(cx).rd.borrow();
            rd.h_scroll.set_drag(HScrollKind::Code, Some((4, 12.5)));
            rd.h_scroll.set_drag(HScrollKind::Table, Some((5, 3.5)));
            rd.h_scroll.set_drag(HScrollKind::Math, Some((0, 7.5)));
        }
        let zgen_before = ed.read(cx).rd.borrow().mermaid_zoom_gen.get();
        ed.update(cx, |e, ecx| e.replace_range(0..0, "新增\n", ecx));
        assert_eq!(ed.read(cx).code_h_scroll_of(0), 0., "新插入行不应继承旧状态");
        for &l in &old_lines {
            let nl = l + 1;
            let v = 100. + l as f32;
            assert_eq!(ed.read(cx).code_h_scroll_of(nl), v, "代码滚动应随行下移 l={l}");
            assert_eq!(ed.read(cx).table_h_scroll_of(nl), v + 1., "表格滚动应随行下移 l={l}");
            assert_eq!(ed.read(cx).math_h_scroll_of(nl), v + 2., "数学滚动应随行下移 l={l}");
            assert_eq!(
                ed.read(cx).math_natural_w_of(nl),
                4000. + l as f32,
                "数学自然宽应随行下移 l={l}"
            );
            assert!(
                (ed.read(cx).mermaid_zoom(nl) - (1.1 + l as f32 * 0.1)).abs() < 1e-5,
                "mermaid 缩放应随行下移 l={l}"
            );
        }
        assert!(
            (ed.read(cx).mermaid_zoom(5) - 1.5).abs() < 1e-5,
            "新位置 5 应来自旧 4（1.5），不得残留旧 5 的 1.6"
        );
        assert_eq!(ed.read(cx).mermaid_zoom(3), 1.0, "未设状态的旧行平移后仍应为默认");
        {
            let rd = ed.read(cx).rd.borrow();
            assert_eq!(
                rd.h_scroll.drag_of(HScrollKind::Code),
                Some((5, 12.5)),
                "代码拖拽槽应随行下移"
            );
            assert_eq!(
                rd.h_scroll.drag_of(HScrollKind::Table),
                Some((6, 3.5)),
                "表格拖拽槽应随行下移"
            );
            assert_eq!(
                rd.h_scroll.drag_of(HScrollKind::Math),
                Some((1, 7.5)),
                "数学拖拽槽应随行下移"
            );
            assert!(
                rd.mermaid_zoom_gen.get() > zgen_before,
                "mermaid 缩放键集平移应推进 mermaid_zoom_gen"
            );
        }
    });

    let (host2, vcx2) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("abcd\n```rust\nlet a = 1;\n```\n"));
        WyHost { ed }
    });
    let vcx2: &mut VisualTestContext = vcx2;
    vcx2.update(|_window, cx: &mut App| {
        use markdown_wysiwyg_engine::model::HScrollKind;
        let ed = host2.read(cx).ed.clone();
        ed.read(cx).set_code_h_scroll(0, 111.);
        ed.read(cx).set_mermaid_zoom(0, 2.0);
        ed.read(cx).set_code_h_scroll(1, 222.);
        ed.read(cx).set_code_h_scroll(4, 444.);
        ed.read(cx)
            .rd
            .borrow()
            .h_scroll
            .set_drag(HScrollKind::Code, Some((0, 2.5)));
        ed.update(cx, |e, ecx| e.replace_range(2..2, "\n", ecx));
        assert_eq!(ed.read(cx).code_h_scroll_of(0), 0., "行中插入换行应丢弃旧编辑行键");
        assert_eq!(ed.read(cx).mermaid_zoom(0), 1.0, "旧编辑行缩放应丢弃");
        assert_eq!(ed.read(cx).code_h_scroll_of(2), 222., "后续块键应随 line_delta 平移");
        assert_eq!(ed.read(cx).code_h_scroll_of(5), 444., "更后块键应随 line_delta 平移");
        assert_eq!(
            ed.read(cx).rd.borrow().h_scroll.drag_of(HScrollKind::Code),
            None,
            "旧编辑行拖拽槽应丢弃"
        );
    });

    let (host3, vcx3) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| {
            WyEditor::new(window, cx).with_text("a\nb\nc\n```rust\nlet a = 1;\n```\n")
        });
        WyHost { ed }
    });
    let vcx3: &mut VisualTestContext = vcx3;
    vcx3.update(|_window, cx: &mut App| {
        use markdown_wysiwyg_engine::model::HScrollKind;
        let ed = host3.read(cx).ed.clone();
        ed.read(cx).set_code_h_scroll(3, 333.);
        ed.read(cx).set_mermaid_zoom(3, 1.8);
        ed.read(cx).set_math_natural_w(3, 5000.);
        ed.read(cx)
            .rd
            .borrow()
            .h_scroll
            .set_drag(HScrollKind::Table, Some((3, 4.5)));
        let zgen = ed.read(cx).rd.borrow().mermaid_zoom_gen.get();
        ed.update(cx, |e, ecx| {
            e.replace_range(0.."a\nb\nc\n".len(), "", ecx)
        });
        assert_eq!(
            ed.read(cx).code_h_scroll_of(0),
            333.,
            "删除上方行后代码滚动键应上移"
        );
        assert_eq!(
            ed.read(cx).math_natural_w_of(0),
            5000.,
            "删除上方行后数学自然宽键应上移"
        );
        assert!(
            (ed.read(cx).mermaid_zoom(0) - 1.8).abs() < 1e-5,
            "删除上方行后 mermaid 缩放键应上移"
        );
        assert_eq!(
            ed.read(cx).rd.borrow().h_scroll.drag_of(HScrollKind::Table),
            Some((0, 4.5)),
            "删除上方行后拖拽槽应上移"
        );
        assert!(
            ed.read(cx).rd.borrow().mermaid_zoom_gen.get() > zgen,
            "mermaid 缩放键集上移应推进 mermaid_zoom_gen"
        );
    });
}

#[gpui::test]
fn stale_math_epoch_and_theme_color_change_reject_old_slot_writes(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("$$\nx\n$$\n$y$\n"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let buf = kimg::RgbaImage::from_raw(8, 8, vec![0u8; 8 * 8 * 4]).unwrap();
        let img = std::sync::Arc::new(gpui::RenderImage::new(vec![kimg::Frame::new(buf)]));
        {
            let slots = ed.read(cx).math_slots();
            slots.borrow_mut().insert("k".into(), super::super::MathSlot::Loading);
        }
        let epoch0 = ed.read(cx).math_epoch.get();
        ed.read(cx).math_epoch.set(epoch0 + 1);
        let stale = ed.read(cx).apply_math_slot_result(
            "k",
            super::super::MathSlot::Ready(img.clone(), 10., 20.),
            epoch0,
        );
        let dropped = match stale {
            Err(super::super::MathSlot::Ready(i, _, _)) => Some(i),
            _ => None,
        };
        assert!(
            dropped.is_some(),
            "旧 epoch 的 Ready 结果必须被拒，并随 Err 返回待释放位图"
        );
        let pending_before = ed.read(cx).pending_math_drop.borrow().len();
        ed.update(cx, |e, _| e.queue_math_drop(dropped.unwrap()));
        assert_eq!(
            ed.read(cx).pending_math_drop.borrow().len(),
            pending_before + 1,
            "被拒旧任务位图应登记进 pending_math_drop 待释放"
        );
        {
            let slots = ed.read(cx).math_slots();
            assert!(
                matches!(slots.borrow().get("k"), Some(super::super::MathSlot::Loading)),
                "被拒旧结果不得覆盖新槽"
            );
        }
        let fresh = ed.read(cx).apply_math_slot_result(
            "k",
            super::super::MathSlot::Ready(img.clone(), 10., 40.),
            epoch0 + 1,
        );
        assert!(matches!(fresh, Ok(true)), "新 epoch 且槽仍 Loading 应接受并判完成");

        // 同色重复 sync_math 不得重复推进 epoch；主题色变化才换代。
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        ed.update(cx, |e, ecx| e.sync_math(ecx, &f));
        let e1 = ed.read(cx).math_epoch.get();
        ed.update(cx, |e, ecx| e.sync_math(ecx, &f));
        assert_eq!(
            ed.read(cx).math_epoch.get(),
            e1,
            "同色重复 sync_math 不得推进 math_epoch"
        );
        let mut th = { ed.read(cx).rd.borrow().theme.clone() };
        th.is_dark = !th.is_dark;
        ed.update(cx, |e, _| e.set_theme(th));
        let f2 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        ed.update(cx, |e, ecx| e.sync_math(ecx, &f2));
        assert!(
            ed.read(cx).math_epoch.get() > e1,
            "主题色变化后 sync_math 应推进 math_epoch"
        );
    });
}

#[gpui::test]
fn block_and_inline_math_keys_are_isolated_and_paint_uses_raw_inline_key(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    use markdown_wysiwyg_engine::shape::block_math_key;
    cx.update(crate::test_support::bind_local_keymaps);
    assert_eq!(block_math_key("x").as_ref(), "x");
    assert_eq!(block_math_key("inline:x").as_ref(), "block:inline:x");
    assert_eq!(block_math_key("block:x").as_ref(), "block:block:x");
    assert_ne!(block_math_key("inline:x").as_ref(), "inline:x");

    let text = "$$\ninline:x\n$$\n\n行 $x$\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let end = ed.read(cx).content().len();
        ed.update(cx, |e, _| e.set_caret(end));
        let f0 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let card = f0
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(super::BlockCard::Math { .. })))
            .expect("块数学卡");
        let latex = match &card.extra.card {
            Some(super::BlockCard::Math { latex, .. }) => latex.trim().to_string(),
            _ => unreachable!(),
        };
        let inline = f0
            .rows
            .iter()
            .find_map(|r| r.extra.inline_maths.first())
            .expect("行内公式");
        assert_eq!(inline.key.as_ref(), "inline:x", "行内键为 inline: + 原始 LaTeX");
        assert_eq!(
            block_math_key(&latex).as_ref(),
            "block:inline:x",
            "以 inline: 起头的块公式应转义，不得与行内键碰撞"
        );
        assert_ne!(
            block_math_key(&latex).as_ref(),
            inline.key.as_ref(),
            "块公式与行内公式槽键不得碰撞"
        );

        let buf = kimg::RgbaImage::from_raw(8, 8, vec![0u8; 8 * 8 * 4]).unwrap();
        let img = std::sync::Arc::new(gpui::RenderImage::new(vec![kimg::Frame::new(buf)]));
        ed.read(cx).math_slots().borrow_mut().insert(
            inline.key.clone(),
            super::super::MathSlot::Ready(img.clone(), 12., 20.),
        );
        ed.update(cx, |e, _| e.rd.borrow().shape_rows.borrow_mut().clear());
        let f1 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let card1 = f1
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(super::BlockCard::Math { .. })))
            .expect("块数学卡");
        let disp = super::paint::math_card_display(ed.read(cx), card1.src_line, &latex);
        assert!(
            matches!(disp, super::paint::MathCardDisplay::Fallback),
            "仅行内槽就绪时块卡不得误用同形键位图：{disp:?}"
        );
        let inline1 = f1
            .rows
            .iter()
            .find_map(|r| r.extra.inline_maths.first())
            .expect("行内公式");
        assert!(inline1.ready.is_some(), "行内键槽就绪应挂到行内公式");

        let bk = block_math_key(&latex);
        ed.read(cx).math_slots().borrow_mut().insert(
            bk.clone(),
            super::super::MathSlot::Ready(img.clone(), 30., 40.),
        );
        ed.update(cx, |e, _| e.rd.borrow().shape_rows.borrow_mut().clear());
        let f2 = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let card2 = f2
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(super::BlockCard::Math { .. })))
            .expect("块数学卡");
        let disp2 = super::paint::math_card_display(ed.read(cx), card2.src_line, &latex);
        assert!(
            matches!(disp2, super::paint::MathCardDisplay::Ready(_, _, _)),
            "块槽就绪后块卡应命中：{disp2:?}"
        );
    });
}

#[gpui::test]
fn install_open_clears_all_src_line_view_state_and_bumps_zoom_gen(cx: &mut TestAppContext) {
    use gpui::App;
    use markdown_wysiwyg_engine::model::HScrollKind;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("前\n```mermaid\ngraph TD\nA-->B\n```\n"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).set_code_h_scroll(1, 111.);
        ed.read(cx).set_table_h_scroll(1, 222.);
        ed.read(cx).set_math_h_scroll(1, 333.);
        ed.read(cx).set_math_natural_w(1, 4444.);
        ed.read(cx).set_mermaid_zoom(1, 2.0);
        {
            let rd = ed.read(cx).rd.borrow();
            rd.h_scroll.set_drag(HScrollKind::Code, Some((1, 1.5)));
            rd.h_scroll.set_drag(HScrollKind::Table, Some((1, 2.5)));
            rd.h_scroll.set_drag(HScrollKind::Math, Some((1, 3.5)));
        }
        ed.update(cx, |e, _| e.set_focused_mermaid_for_test(Some(1)));
        assert_eq!(ed.read(cx).mermaid_zoom(1), 2.0);
        assert_eq!(ed.read(cx).focused_mermaid(), Some(1));
        let z0 = ed.read(cx).rd.borrow().mermaid_zoom_gen.get();
        let r = WyEditor::open_from_str(gpui::SharedString::from("新文档\n"));
        ed.update(cx, |e, _| e.install_open(r));
        assert_eq!(ed.read(cx).code_h_scroll_of(1), 0., "换源应清代码横向滚动");
        assert_eq!(ed.read(cx).table_h_scroll_of(1), 0., "换源应清表格横向滚动");
        assert_eq!(ed.read(cx).math_h_scroll_of(1), 0., "换源应清数学横向滚动");
        assert_eq!(ed.read(cx).math_natural_w_of(1), 0., "换源应清数学自然宽");
        assert_eq!(ed.read(cx).mermaid_zoom(1), 1.0, "换源应清 mermaid 缩放");
        {
            let rd = ed.read(cx).rd.borrow();
            for k in HScrollKind::ALL {
                assert_eq!(
                    rd.h_scroll.drag_of(k),
                    None,
                    "换源应清 {k:?} 拖拽槽"
                );
            }
        }
        assert_eq!(ed.read(cx).focused_mermaid(), None, "换源应清 mermaid 焦点");
        assert!(
            ed.read(cx).rd.borrow().mermaid_zoom_gen.get() > z0,
            "清非空缩放表应推进 mermaid_zoom_gen"
        );

        // 缩放表为空时换源：横向滚动/自然宽仍须清空（mermaid_zoom_gen 无必要不递增）。
        ed.read(cx).set_code_h_scroll(0, 123.);
        ed.read(cx).set_table_h_scroll(0, 234.);
        ed.read(cx).set_math_h_scroll(0, 345.);
        ed.read(cx).set_math_natural_w(0, 9999.);
        let z1 = ed.read(cx).rd.borrow().mermaid_zoom_gen.get();
        let r2 = WyEditor::open_from_str(gpui::SharedString::from("另一文档\n"));
        ed.update(cx, |e, _| e.install_open(r2));
        assert_eq!(ed.read(cx).code_h_scroll_of(0), 0.);
        assert_eq!(ed.read(cx).table_h_scroll_of(0), 0.);
        assert_eq!(ed.read(cx).math_h_scroll_of(0), 0.);
        assert_eq!(ed.read(cx).math_natural_w_of(0), 0.);
        assert_eq!(
            ed.read(cx).rd.borrow().mermaid_zoom_gen.get(),
            z1,
            "缩放表为空时无需推进 mermaid_zoom_gen"
        );
    });
}

#[gpui::test]
fn focused_mermaid_shifts_on_above_insert_and_clears_when_block_changes(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| {
            WyEditor::new(window, cx).with_text("行0\n```mermaid\ngraph TD\nA-->B\n```\n尾\n")
        });
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.set_focused_mermaid_for_test(Some(1)));
        // 上方插入一行 → mermaid 块下移一行，焦点应随块平移而非停在旧行。
        ed.update(cx, |e, ecx| e.replace_range(0..0, "新增\n", ecx));
        assert_eq!(
            ed.read(cx).focused_mermaid(),
            Some(2),
            "上方插入行后 mermaid 焦点应随块下移"
        );
        // 把 mermaid 围栏改成普通代码围栏：原焦点行不再是 mermaid 块 → 清空。
        let at = ed.read(cx).content().find("```mermaid").unwrap();
        ed.update(cx, |e, ecx| {
            e.replace_range(at..at + "```mermaid".len(), "```rust", ecx)
        });
        assert_eq!(
            ed.read(cx).focused_mermaid(),
            None,
            "mermaid 块被改成普通代码块后焦点必须失效"
        );
    });
}
