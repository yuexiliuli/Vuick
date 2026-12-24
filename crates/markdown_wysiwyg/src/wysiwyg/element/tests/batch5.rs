// batch5 回归：Pass2 缓存命中重字段零深拷贝共享、Mermaid 解析/布局缓存一次解析、
// RenderEpoch 统一键与缓存失效矩阵（主题/宽度/结构/区域/折叠/数学/缩放/图片/glyph）。

#[gpui::test]
fn pass2_cache_hit_shares_heavy_row_fields_without_deep_copy(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "段落 [链接](https://example.com) 正文\n\n\
```rust\nlet a = 1;\nlet b = 2;\n```\n\n\
| H1 | H2 |\n| --- | --- |\n| a | b |\n\n\
```mermaid\ngraph LR\nA-->B\n```\n\n尾段\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    let f1 = vcx.update(|window, cx: &mut App| {
        // caret 放到文末尾段（不占被测块行）→ 被测行全部走缓存命中路径。
        let end = ed.read(cx).content().len();
        ed.update(cx, |e, _| e.set_caret(end));
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        // 清帧模拟光标移动/输入清帧（shape_rows 内容缓存保留）。
        ed.update(cx, |e, _| *e.rd.borrow_mut().frame.borrow_mut() = None);
        f
    });
    let (c1_table, c1_extra, c1_code, c1_mm) = vcx.update(|_, _| {
        let f = &f1;
        let para = f.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Paragraph && r.src_line == 0).expect("段落行");
        let table = f.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Table).expect("表格行");
        let code = f.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Code && r.mm.is_none() && !r.multi_offsets.is_empty()).expect("代码行");
        let mer = f.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
        (
            std::rc::Rc::strong_count(table.table.as_ref().expect("table Rc")),
            std::rc::Rc::strong_count(&para.extra),
            std::rc::Rc::strong_count(&code.multi_offsets),
            std::rc::Rc::strong_count(mer.mm.as_ref().expect("mm Rc")),
        )
    });
    let _ = (c1_table, c1_extra, c1_code, c1_mm);
    assert!(c1_table >= 2, "首帧后表格 Rc 应被行缓存与帧共享（count={c1_table}）");

    let f2 = vcx.update(|window, cx: &mut App| {
        build_frame(ed.read(cx), window, px(600.), (0., 999_999.))
    });
    vcx.update(|_, cx| {
        let rd = ed.read(cx).rd.borrow();
        // 段落：extra（links 等）与 wrapped 共享同一 Rc；内容不变。
        let p1 = f1.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Paragraph && r.src_line == 0).unwrap();
        let p2 = f2.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Paragraph && r.src_line == 0).unwrap();
        assert!(std::rc::Rc::ptr_eq(&p1.wrapped, &p2.wrapped), "段落 wrapped 应共享 Rc");
        assert!(std::rc::Rc::ptr_eq(&p1.byte_map, &p2.byte_map), "段落 byte_map 应共享 Rc");
        assert!(
            std::rc::Rc::ptr_eq(&p1.extra, &p2.extra),
            "段落 RowExtra（链接等 Vec）缓存命中必须共享同一 Rc（不得深拷贝）"
        );
        assert!(!p1.extra.links.is_empty(), "夹具段落应含链接装饰");
        assert_eq!(p1.height, p2.height);
        assert_eq!(std::rc::Rc::strong_count(&p2.extra), c1_extra + 1, "第二帧命中应使共享 extra 引用计数 +1");
        assert!(c1_extra >= 2);

        // 代码块：multi_offsets/wrapped 共享。
        let k1 = f1.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Code && r.mm.is_none() && !r.multi_offsets.is_empty()).unwrap();
        let k2 = f2.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Code && r.mm.is_none() && !r.multi_offsets.is_empty()).unwrap();
        assert!(std::rc::Rc::ptr_eq(&k1.multi_offsets, &k2.multi_offsets), "代码块 multi_offsets 应共享 Rc");
        assert!(std::rc::Rc::ptr_eq(&k1.wrapped, &k2.wrapped), "代码块 wrapped 应共享 Rc");
        assert_eq!(k1.multi_offsets.as_slice(), k2.multi_offsets.as_slice());
        assert_eq!(std::rc::Rc::strong_count(&k2.multi_offsets), c1_code + 1);
        assert!(c1_code >= 2);

        // 表格：ShapedTable / TableCellsLayout / extra 全部共享同一 Rc；内容相等。
        let t1 = f1.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Table).unwrap();
        let t2 = f2.rows.iter().find(|r| r.kind == crate::markdown::ir::IrKind::Table).unwrap();
        let tt1 = t1.table.as_ref().expect("table");
        let tt2 = t2.table.as_ref().expect("table");
        assert!(std::rc::Rc::ptr_eq(tt1, tt2), "ShapedTable 命中必须共享 Rc");
        assert_eq!(std::rc::Rc::strong_count(tt2), c1_table + 1, "第二帧命中应使 ShapedTable 引用计数 +1");
        let te1 = t1.table_edit.as_ref().expect("table_edit");
        let te2 = t2.table_edit.as_ref().expect("table_edit");
        assert!(std::rc::Rc::ptr_eq(te1, te2), "TableCellsLayout 命中必须共享 Rc");
        assert!(std::rc::Rc::ptr_eq(&t1.extra, &t2.extra), "表格 RowExtra 应共享 Rc");
        assert_eq!(tt1.widths, tt2.widths, "共享后内容仍相等");
        assert_eq!(tt1.rows_texts, tt2.rows_texts);
        assert_eq!(te1.rows.len(), te2.rows.len());
        assert_eq!(t1.height, t2.height);

        // mermaid：布局 Rc 共享（mm_layout 缓存零拷贝）。
        let m1 = f1.rows.iter().find(|r| r.mm.is_some()).unwrap();
        let m2 = f2.rows.iter().find(|r| r.mm.is_some()).unwrap();
        assert!(std::rc::Rc::ptr_eq(m1.mm.as_ref().unwrap(), m2.mm.as_ref().unwrap()), "mermaid 布局 Rc 应共享");
        assert_eq!(std::rc::Rc::strong_count(m2.mm.as_ref().unwrap()), c1_mm + 1);
        assert_eq!(m1.height, m2.height);
        let _ = rd;
    });
}

#[gpui::test]
fn mermaid_shape_and_card_height_parse_once_and_invalidate_correctly(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "说明\n\n```mermaid\ngraph TD\nA[开始]-->B[结束]\n```\n\n尾段\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    let end = vcx.update(|_, cx| ed.read(cx).content().len());
    vcx.update(|_, cx| ed.update(cx, |e, _| e.set_caret(end)));
    // 新编辑器装配期可能已预热首帧；清全量缓存 + 清帧，确保下面从冷态测量
    // 「Pass1 卡高 + Pass2 shape」同源只解析 1 次。
    vcx.update(|_, cx| {
        ed.update(cx, |e, _| {
            let rd = e.rd.borrow();
            rd.invalidate_theme();
            rd.invalidate_shaping_caches();
            *rd.frame.borrow_mut() = None;
        });
    });

    markdown_wysiwyg_mermaid::reset_parse_call_count();
    let (f1, count1, layout_misses1) = vcx.update(|window, cx: &mut App| {
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let rd = ed.read(cx).rd.borrow();
        (
            f,
            markdown_wysiwyg_mermaid::parse_call_count(),
            rd.mermaid_layout_misses.get(),
        )
    });
    assert_eq!(count1, 1, "同一 mermaid 块：Pass1 卡高 + Pass2 卡高/布局只应真实解析 1 次（旧实现 ≥2）");
    assert!(layout_misses1 >= 1, "首帧应计算一次布局");
    let m1 = f1.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
    let h1 = m1.height;
    match m1.mm.as_deref().expect("mm") {
        markdown_wysiwyg_mermaid::MmLayout::Flow(flow) => {
            assert_eq!(flow.placed.iter().filter(|p| !p.virtual_node).count(), 2);
            let labels: Vec<&str> = flow.placed.iter().map(|p| p.label.as_str()).collect();
            assert!(labels.contains(&"开始") && labels.contains(&"结束"), "布局标签正确: {labels:?}");
        }
        other => panic!("应为 Flow 布局，实得 {other:?}"),
    }

    // 清帧 + 清行整形缓存（但保留解析/布局缓存）→ 重新 shape 复用同一布局 Rc、不再解析。
    let (f2, count2, hits_before) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, _| {
            let rd = e.rd.borrow();
            *rd.frame.borrow_mut() = None;
            rd.shape_rows.borrow_mut().clear();
        });
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let rd = ed.read(cx).rd.borrow();
        (f, markdown_wysiwyg_mermaid::parse_call_count(), rd.mermaid_layout_hits.get())
    });
    assert_eq!(count2, 1, "缓存命中重排 shape 不得重复解析");
    assert!(hits_before >= 1, "布局缓存应命中");
    let m2 = f2.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
    assert!(
        std::rc::Rc::ptr_eq(m1.mm.as_ref().unwrap(), m2.mm.as_ref().unwrap()),
        "同源/同主题/同宽/同 zoom 应复用同一布局 Rc"
    );
    assert_eq!(m2.height, h1);

    // 源编辑：新源必须重新解析一次并产出新布局（旧布局不得复用）。
    let at = vcx.update(|_, cx| ed.read(cx).content().find("结束").unwrap());
    vcx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.replace_range(at..at + "结束".len(), "完成", ecx))
    });
    let (f3, count3) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, _| *e.rd.borrow().frame.borrow_mut() = None);
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        (f, markdown_wysiwyg_mermaid::parse_call_count())
    });
    assert_eq!(count3, 2, "源编辑后同一块应重新解析一次");
    let m3 = f3.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
    assert!(!std::rc::Rc::ptr_eq(m1.mm.as_ref().unwrap(), m3.mm.as_ref().unwrap()), "新源不得复用旧布局");
    match m3.mm.as_deref().expect("mm") {
        markdown_wysiwyg_mermaid::MmLayout::Flow(flow) => {
            let labels: Vec<&str> = flow.placed.iter().map(|p| p.label.as_str()).collect();
            assert!(labels.contains(&"完成") && !labels.contains(&"结束"), "编辑后布局应含新标签: {labels:?}");
        }
        other => panic!("应为 Flow 布局，实得 {other:?}"),
    }

    // 缩放：布局按新 zoom 重算且几何正确（解析结果可复用，不重复 parse）。
    vcx.update(|_, cx| ed.update(cx, |e, _| e.set_mermaid_zoom(m3.src_line, 2.0)));
    let (f4, count4, layout_misses4) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, _| *e.rd.borrow().frame.borrow_mut() = None);
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let rd = ed.read(cx).rd.borrow();
        (f, markdown_wysiwyg_mermaid::parse_call_count(), rd.mermaid_layout_misses.get())
    });
    assert_eq!(count4, count3, "仅有缩放变化时解析图可复用（不重复 parse）");
    assert!(layout_misses4 >= 2, "缩放变化必须重算布局（布局缓存失效）");
    let m4 = f4.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
    assert_ne!(m4.height, m3.height);
    assert!((f32::from(m4.height) - 2.0 * f32::from(m3.height)).abs() < 0.2, "缩放 2× 后卡高应成倍");
    match m4.mm.as_deref().expect("mm") {
        markdown_wysiwyg_mermaid::MmLayout::Flow(flow) => {
            assert!((flow.zoom - 2.0).abs() < 1e-3, "布局 zoom 应为 2.0，实得 {}", flow.zoom);
        }
        other => panic!("应为 Flow 布局，实得 {other:?}"),
    }

    // 主题/字号变化：全量失效（解析缓存清空 → 重新解析且布局按新主题正确）。
    let mut th = vcx.update(|_, cx| ed.read(cx).rd.borrow().theme.clone());
    th.para_line = px(30.);
    vcx.update(|_, cx| ed.update(cx, |e, _| e.set_theme(th)));
    let (_f5, count5) = vcx.update(|window, cx: &mut App| {
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        (f, markdown_wysiwyg_mermaid::parse_call_count())
    });
    assert_eq!(count5, count4 + 1, "主题变化全量失效后应重新解析一次");
}

#[gpui::test]
fn render_epoch_cache_invalidation_matrix_host(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "## 折叠标题\n折叠体\n\n$$\nx\n$$\n\n| H1 | H2 |\n| --- | --- |\n| a | b |\n\n```mermaid\ngraph LR\nA-->B\n```\n\n尾段\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());

    // 首帧建齐所有缓存（基础布局 / FoldPlan / RowShape / TableCell / mermaid 解析布局 / MathFallback）。
    let (epoch0, keys0, fp_sets0) = vcx.update(|window, cx: &mut App| {
        let end = ed.read(cx).content().len();
        ed.update(cx, |e, _| e.set_caret(end));
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let _ = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(
            &ed.read(cx).rd,
            "x",
            &gpui::Font::default(),
            16.,
            gpui::Hsla::default(),
            window.text_system(),
        );
        let e = ed.read(cx);
        (
            e.block_layout_epoch().expect("布局代"),
            e.fold_plan_cached_keys().expect("fold keys"),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
        )
    });
    // 1) 图片尺寸变化：帧代变，但**基础布局代 / fold_plan 键不换**（稀疏覆写，不误清）。
    let (epoch_img, keys_img) = vcx.update(|window, cx: &mut App| {
        ed.read(cx).rd.borrow().invalidate_images();
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let e = ed.read(cx);
        (e.block_layout_epoch(), e.fold_plan_cached_keys())
    });
    assert_eq!(epoch_img, Some(epoch0), "图片高变化不得更换基础布局代");
    assert_eq!(keys_img, Some(keys0), "图片高变化不得更换 fold_plan 键");

    // 2) 数学就绪：帧代变、fold_plan 键变，但 fp_sets（marker 集合）与布局代不变。
    let (epoch_m, keys_m, fp_sets_m) = vcx.update(|window, cx: &mut App| {
        ed.read(cx).rd.borrow().invalidate_math_ready();
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let e = ed.read(cx);
        (
            e.block_layout_epoch(),
            e.fold_plan_cached_keys(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
        )
    });
    assert_eq!(epoch_m, Some(epoch0), "数学就绪不进基础布局代");
    assert_ne!(keys_m, Some(keys0), "数学就绪必须更换 fold_plan 键");
    assert_eq!(fp_sets_m, fp_sets0, "数学就绪不改 marker 集合（fp_sets 复用）");

    // 3) 数学 source：只改 fold_plan 键；布局代 / fp_sets 不变。
    let (epoch_s, keys_s, fp_sets_s) = vcx.update(|window, cx: &mut App| {
        ed.read(cx).rd.borrow().invalidate_math_source();
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let e = ed.read(cx);
        (
            e.block_layout_epoch(),
            e.fold_plan_cached_keys(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
        )
    });
    assert_eq!(epoch_s, Some(epoch0));
    assert_ne!(keys_s, keys_m);
    assert_eq!(fp_sets_s, fp_sets0);

    // 4) 折叠态变化：fold_plan 键 + fp_sets 变；布局代不变。
    let (epoch_fold, keys_fold, fp_sets_fold) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, ecx| e.toggle_heading_fold_at_line(0, ecx));
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let e = ed.read(cx);
        (
            e.block_layout_epoch(),
            e.fold_plan_cached_keys(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
        )
    });
    assert_eq!(epoch_fold, Some(epoch0), "折叠态不进基础布局代");
    assert_ne!(keys_fold, keys_s, "折叠变化必须换 fold_plan 键");
    assert_ne!(fp_sets_fold, fp_sets0, "折叠变化必须换 marker 集合键");
    // 展开回初始态，后续步骤需要 mermaid 行在可见带内。
    vcx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.toggle_heading_fold_at_line(0, ecx));
    });

    // 5) 区域变更：fp_sets / fold_plan 键变；布局代与 shape_rows 保留（不误清）。
    let shapes_before = vcx.update(|_, cx| ed.read(cx).shape_rows_len());
    let (epoch_r, fp_sets_r, shapes_after) = vcx.update(|window, cx: &mut App| {
        ed.read(cx).rd.borrow().invalidate_regions();
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let e = ed.read(cx);
        (
            e.block_layout_epoch(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
            e.shape_rows_len(),
        )
    });
    assert_eq!(epoch_r, Some(epoch0));
    assert_ne!(fp_sets_r, fp_sets_fold);
    assert!(shapes_after >= shapes_before, "区域变更不清空行整形缓存");

    // 6) mermaid zoom：布局代 / fold_plan 键变；marker_key 不变；新卡高生效。
    let (epoch_z, keys_z, fp_sets_z, mheight_before, mline) = vcx.update(|window, cx: &mut App| {
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let row = f.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
        (
            ed.read(cx).block_layout_epoch(),
            ed.read(cx).fold_plan_cached_keys(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
            row.height,
            row.src_line,
        )
    });
    let (epoch_z2, keys_z2, fp_sets_z2, mheight_after) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, _| e.set_mermaid_zoom(mline, 2.0));
        let f = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let row = f.rows.iter().find(|r| r.mm.is_some()).expect("mermaid 行");
        let e = ed.read(cx);
        (
            e.block_layout_epoch(),
            e.fold_plan_cached_keys(),
            ed.read(cx).rd.borrow().fp_sets.borrow().as_ref().map(|(k, _)| *k),
            row.height,
        )
    });
    assert_ne!(epoch_z2, epoch_z, "mermaid zoom 必须更换基础布局代");
    assert_ne!(keys_z2.unwrap().0, keys_z.unwrap().0, "mermaid zoom 换 fold_plan key");
    assert_eq!(keys_z2.unwrap().1, keys_z.unwrap().1, "mermaid zoom 不改 marker_key");
    assert_eq!(fp_sets_z2, fp_sets_z, "mermaid zoom 不改 fp_sets");
    assert!((f32::from(mheight_after) - 2.0 * f32::from(mheight_before)).abs() < 0.2, "新 zoom 卡高生效");

    // 7) 宽度变化：布局代 / fold_plan key / shape_key 换代；行整形缓存条目保留（键换代）。
    let (epoch_w, keys_w) = vcx.update(|window, cx: &mut App| {
        let _ = build_frame(ed.read(cx), window, px(700.), (0., 999_999.));
        let e = ed.read(cx);
        (e.block_layout_epoch(), e.fold_plan_cached_keys())
    });
    assert_ne!(epoch_w, epoch_z2, "宽度变化必须更换布局代");
    assert!(keys_w.unwrap().0 != keys_z2.unwrap().0, "宽度变化换 fold_plan key");

    // 8) 结构编辑：struct_ver 推进 → 布局代变；fold marker_key 不变。
    let edit_at = vcx.update(|_, cx| ed.read(cx).content().find("尾段").unwrap());
    let (epoch_edit, keys_edit) = vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, ecx| e.replace_range(edit_at..edit_at, "新增\n", ecx));
        let _ = build_frame(ed.read(cx), window, px(700.), (0., 999_999.));
        let e = ed.read(cx);
        (e.block_layout_epoch(), e.fold_plan_cached_keys())
    });
    assert_ne!(epoch_edit, epoch_w, "结构编辑必须更换布局代");
    assert_eq!(keys_edit.unwrap().1, keys_w.unwrap().1, "结构编辑不改 marker_key");

    // 9) 主题/字号：主题代 + 字形代推进，布局代/fold 键换，行整形/表格单元/数学回退/notdef 清。
    let (t0_glyph, t0_shapes, t0_mf, t0_cells) = vcx.update(|_, cx| {
        let rd = ed.read(cx).rd.borrow();
        (
            rd.glyph_gen.get(),
            rd.shape_rows.borrow().len(),
            rd.math_fallback_cache.borrow().len(),
            rd.table_cell_cache.borrow().len(),
        )
    });
    assert!(t0_shapes > 0 && t0_cells > 0 && t0_mf > 0, "前置：三类缓存均已填充");
    let (epoch_theme, keys_theme, glyph_after, shapes_after2, mf_after, cells_after) =
        vcx.update(|window, cx: &mut App| {
            let mut th = ed.read(cx).rd.borrow().theme.clone();
            th.font_size = px(21.);
            th.para_line = px(32.);
            ed.update(cx, |e, _| e.set_theme(th));
            let _ = build_frame(ed.read(cx), window, px(700.), (0., 999_999.));
            let e = ed.read(cx);
            let rd = ed.read(cx).rd.borrow();
            (
                e.block_layout_epoch(),
                e.fold_plan_cached_keys(),
                rd.glyph_gen.get(),
                rd.shape_rows.borrow().len(),
                rd.math_fallback_cache.borrow().len(),
                rd.table_cell_cache.borrow().len(),
            )
        });
    assert_eq!(
        glyph_after,
        t0_glyph + 1,
        "主题/字号变化必须推进字形代，且整对失效只推进一次（不得双增）"
    );
    assert_ne!(epoch_theme, Some(epoch_edit.unwrap()), "主题变化换布局代");
    assert_ne!(keys_theme.unwrap(), keys_edit.unwrap(), "主题变化换 fold_plan 键");
    assert!(shapes_after2 > 0, "新主题下重建行整形缓存");
    // set_theme → invalidate_shaping_caches 清字形缓存，重建表格行会重新填充 cells；此处只验
    // 失效路径计数不残留旧代（MathFallback 未重建则应为 0）。
    assert_eq!(mf_after, 0, "主题变化必须清空数学回退排版缓存（旧代不得残留）");
    let _ = (t0_mf, t0_cells, cells_after);

    // 10) glyph / notdef 重试：清表格单元 + 数学回退，不动行整形缓存/布局代/fold 键。
    let (glyph_g0, epoch_g0, keys_g0, shapes_g0) = vcx.update(|window, cx: &mut App| {
        let _ = build_frame(ed.read(cx), window, px(700.), (0., 999_999.));
        let _ = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(
            &ed.read(cx).rd,
            "x",
            &gpui::Font::default(),
            16.,
            gpui::Hsla::default(),
            window.text_system(),
        );
        let e = ed.read(cx);
        let rd = e.rd.borrow();
        (
            rd.glyph_gen.get(),
            e.block_layout_epoch(),
            e.fold_plan_cached_keys(),
            rd.shape_rows.borrow().len(),
        )
    });
    vcx.update(|_, cx| {
        let e = ed.read(cx);
        let _ = markdown_wysiwyg_engine::frame::cool_start(&e.rd, 0);
        let rd = e.rd.borrow();
        assert!(rd.glyph_gen.get() > glyph_g0, "cool_start 必须推进字形代");
        assert_eq!(rd.math_fallback_cache.borrow().len(), 0, "notdef/字形代推进清数学回退缓存");
        assert_eq!(e.block_layout_epoch(), epoch_g0, "glyph 重试不得更换布局代");
        assert_eq!(e.fold_plan_cached_keys(), keys_g0, "glyph 重试不得更换 fold_plan 键");
        assert_eq!(rd.shape_rows.borrow().len(), shapes_g0, "glyph 重试不误清行整形缓存");
    });
}
