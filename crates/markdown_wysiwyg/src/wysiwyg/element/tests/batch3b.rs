// batch3B 回归：软折行逐视觉子行对齐、表格表头单次排版与单元格缓存、内容指纹缓存、
// 数学回退排版缓存、块区域二分边界。

#[gpui::test]
fn soft_wrapped_alignment_uses_per_visual_subline_offsets_and_hit(cx: &mut TestAppContext) {
    use crate::markdown::wysiwyg::element::geom::{
        text_visual_line_at, text_y_off, wrapped_visual_count, wrapped_visual_widths,
    };
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = format!(
        "%%ALIGN:RIGHT%%{}TAILXYZ\n",
        "word ".repeat(14)
    );
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let width = 300.0f32;
        let frame = build_frame(ed.read(cx), window, px(width), (0., 999_999.));
        let row = frame.rows.iter().find(|r| r.src_line == 0).expect("段落行");
        let w0 = row.wrapped.first().expect("文本 shard");
        let n_visual = wrapped_visual_count(w0);
        assert!(n_visual >= 3, "夹具应折成 ≥3 视觉子行，实际 {n_visual}");
        assert_eq!(
            row.align_offsets.len(),
            n_visual,
            "对齐移量必须逐视觉子行展平（旧实现按 WrappedLine 仅 1 项）"
        );
        let avail = width - 2.0 * f32::from(frame.padding);
        let widths = wrapped_visual_widths(w0);
        assert_eq!(widths.len(), n_visual);
        for (i, w) in widths.iter().enumerate() {
            let expect = (avail - *w).max(0.0);
            let got = f32::from(row.align_offsets[i]);
            assert!(
                (got - expect).abs() < 0.6,
                "子行 {i} 右对齐 offset 应 = avail − 子行宽 = {expect:.1}，实测 {got:.1}（子行宽 {w:.1}）"
            );
        }
        let min_i = (0..widths.len())
            .min_by(|&a, &b| widths[a].total_cmp(&widths[b]))
            .unwrap();
        let max_i = (0..widths.len())
            .max_by(|&a, &b| widths[a].total_cmp(&widths[b]))
            .unwrap();
        assert!(
            f32::from(row.align_offsets[min_i]) > f32::from(row.align_offsets[max_i]),
            "较短视觉子行的右对齐移量应更大（每行按自身宽计算，而非整行同用一项）"
        );

        let display_idx = w0.text.find("TAILXYZ").expect("末行标记");
        let p = w0
            .position_for_index(display_idx, row.lh)
            .expect("标记位置");
        assert!(p.y > px(0.), "TAILXYZ 应落在续折行（p.y={:?}）", p.y);
        let vis = text_visual_line_at(row, f32::from(p.y));
        let idx_by_y = (f32::from(p.y) / f32::from(row.lh)).floor() as usize;
        assert_eq!(vis, idx_by_y, "视觉子行索引应由 p.y 推得");
        let aln = f32::from(row.align_offsets[vis]);
        let x = f32::from(frame.padding)
            + f32::from(row.x_off)
            + aln
            + f32::from(p.x)
            + 2.0;
        let y = f32::from(row.top)
            + text_y_off(row)
            + f32::from(p.y)
            + f32::from(row.lh) / 2.0;
        let off = source_offset_at_local(
            ed.read(cx),
            &frame,
            point(px(x), px(y)),
        );
        let content = ed.read(cx).content();
        let target = content.find("TAILXYZ").expect("源标记");
        assert!(
            off >= target && off <= target + 1,
            "末行对齐后的点击应命中 TAILXYZ 起点附近（期望 {target}..={}，实得 {off}）",
            target + 1
        );
    });
}

#[gpui::test]
fn table_header_shaped_once_and_cell_cache_reuses_after_edit(cx: &mut TestAppContext) {
    use crate::markdown::ir::IrKind;
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let mut text = String::from("| H1 | H2 | H3 |\n| --- | --- | --- |\n");
    for r in 0..12 {
        text.push_str(&format!("| c{r:02}0 | c{r:02}1 | c{r:02}2 |\n"));
    }
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    let (s0, h0, nrows, ncols) = vcx.update(|window, cx: &mut App| {
        let frame = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let row = frame
            .rows
            .iter()
            .find(|r| r.kind == IrKind::Table)
            .expect("表格行");
        let t = row.table.as_ref().expect("ShapedTable");
        let te = row.table_edit.as_ref().expect("表格编辑排版");
        let rdg = ed.read(cx).rd.borrow();
        (
            rdg.table_cell_shapes.get(),
            rdg.table_cell_cache_hits.get(),
            te.rows.len(),
            t.widths.len(),
        )
    });
    assert_eq!(
        s0,
        (nrows * ncols) as u64,
        "首次建表只应对每个唯一单元格 shape 一次（表头加粗样式单次复用，不再常规测宽+加粗重排；实得 {s0}，命中 {h0}）"
    );

    // 强制整行重新整形（模拟滚动/缓存淘汰），单元格缓存应全部复用。
    vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, _| e.rd.borrow().shape_rows.borrow_mut().clear());
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
    });
    let (s1, h1) = vcx.update(|_, cx| {
        let rdg = ed.read(cx).rd.borrow();
        (rdg.table_cell_shapes.get(), rdg.table_cell_cache_hits.get())
    });
    assert_eq!(s1, s0, "未变内容重新整形整表时不得再调用 shape_line");
    assert!(
        h1 > h0,
        "整表重新整形应命中单元格缓存（前 {h0}，后 {h1}）"
    );

    // 改一格：仅新文本单元格需新 shape，表头与其余数据格继续命中。
    let off = text.find("c050").expect("目标格");
    vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, ecx| e.replace_range(off..off + 4, "CHANGED", ecx));
        ed.update(cx, |e, _| e.rd.borrow().shape_rows.borrow_mut().clear());
        let frame = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        assert!(frame.rows.iter().any(|r| r.kind == IrKind::Table));
    });
    let s2 = vcx.update(|_, cx| ed.read(cx).rd.borrow().table_cell_shapes.get());
    assert_eq!(
        s2 - s1,
        1,
        "改一格后只应对新文本格 shape 一次（表头/其余格命中缓存）"
    );
}

#[gpui::test]
fn block_content_id_cache_warms_across_frames(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!("段落 {i} some text\n\n"));
    }
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    let (first_hits, first_misses) = vcx.update(|window, cx: &mut App| {
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let rdg = ed.read(cx).rd.borrow();
        (
            rdg.content_id_cache_hits.get(),
            rdg.content_id_cache_misses.get(),
        )
    });
    assert!(first_misses > 0, "首帧应有指纹计算");
    let (second_hits, second_misses) = vcx.update(|window, cx: &mut App| {
        let _ = build_frame(ed.read(cx), window, px(600.), (0., 999_999.));
        let rdg = ed.read(cx).rd.borrow();
        (
            rdg.content_id_cache_hits.get(),
            rdg.content_id_cache_misses.get(),
        )
    });
    assert!(second_hits > first_hits, "第二帧应命中内容指纹缓存");
    assert_eq!(
        second_misses, first_misses,
        "内容代未变时不得重新逐 chunk hash 块源码"
    );
}

#[gpui::test]
fn block_regions_binary_boundaries_match_fence_and_content(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "para\n```rust\nlet a=1;\nlet b=2;\n```\n\n| h1 | h2 |\n| --- | --- |\n| x | y |\n\nend\n";
    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = _host.read(cx).ed.clone();
        let e = ed.read(cx);
        for line in [1usize, 4, 7] {
            assert!(e.is_fence_line_for_test(line), "line {line} 应为围栏行");
            assert!(!e.in_block_content_for_test(line), "围栏行不可编辑");
        }
        for line in [2usize, 3, 6, 8] {
            assert!(!e.is_fence_line_for_test(line), "line {line} 不应为围栏行");
            assert!(e.in_block_content_for_test(line), "line {line} 应为可编辑内容");
        }
        for line in [0usize, 5, 9, 10] {
            assert!(!e.is_fence_line_for_test(line), "line {line} 不应为围栏行");
            assert!(!e.in_block_content_for_test(line), "line {line} 不应为块内容");
        }
    });
}

/* ---------- batch3B 追加：notdef 字形缓存自愈 / 撑高对齐 / 二分探针 ---------- */

/// 可切换「字体晚加载」的假平台文本系统（纯 CPU，无 GPU/无窗口）：
/// 未加载时非 ASCII 返回 `GlyphId(0)`（notdef）且 advance 较小；加载后返回
/// `GlyphId(2)` 且 advance 更大，用于验证缓存不钉住坏字形/旧测量。
struct NotdefToggleTextSystem {
    loaded: std::sync::atomic::AtomicBool,
}

impl NotdefToggleTextSystem {
    fn new() -> Self {
        Self {
            loaded: std::sync::atomic::AtomicBool::new(false),
        }
    }
    fn set_loaded(&self, on: bool) {
        self.loaded
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

impl gpui::PlatformTextSystem for NotdefToggleTextSystem {
    fn add_fonts(&self, _fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui::Result<()> {
        Ok(())
    }
    fn all_font_names(&self) -> Vec<String> {
        vec!["Monospace".into()]
    }
    fn font_id(&self, _descriptor: &gpui::Font) -> gpui::Result<gpui::FontId> {
        Ok(gpui::FontId(1))
    }
    fn font_metrics(&self, _font_id: gpui::FontId) -> gpui::FontMetrics {
        gpui::FontMetrics {
            units_per_em: 1000,
            ascent: 1025.0,
            descent: -275.0,
            line_gap: 0.0,
            underline_position: -95.0,
            underline_thickness: 60.0,
            cap_height: 698.0,
            x_height: 516.0,
            bounding_box: gpui::Bounds {
                origin: gpui::Point { x: -260.0, y: -245.0 },
                size: gpui::Size { width: 1501.0, height: 1364.0 },
            },
        }
    }
    fn typographic_bounds(
        &self,
        _font_id: gpui::FontId,
        _glyph_id: gpui::GlyphId,
    ) -> gpui::Result<gpui::Bounds<f32>> {
        Ok(gpui::Bounds {
            origin: gpui::point(54.0, 0.0),
            size: gpui::size(392.0, 528.0),
        })
    }
    fn advance(
        &self,
        _font_id: gpui::FontId,
        glyph_id: gpui::GlyphId,
    ) -> gpui::Result<gpui::Size<f32>> {
        let w = match glyph_id.0 {
            0 => 300.0,
            2 => 1000.0,
            _ => 600.0,
        };
        Ok(gpui::size(w, 0.0))
    }
    fn glyph_for_char(
        &self,
        _font_id: gpui::FontId,
        ch: char,
    ) -> Option<gpui::GlyphId> {
        if ch.is_ascii() {
            Some(gpui::GlyphId(1))
        } else if self.loaded.load(std::sync::atomic::Ordering::SeqCst) {
            Some(gpui::GlyphId(2))
        } else {
            Some(gpui::GlyphId(0))
        }
    }
    fn glyph_raster_bounds(
        &self,
        _params: &gpui::RenderGlyphParams,
    ) -> gpui::Result<gpui::Bounds<gpui::DevicePixels>> {
        Ok(Default::default())
    }
    fn rasterize_glyph(
        &self,
        _params: &gpui::RenderGlyphParams,
        raster_bounds: gpui::Bounds<gpui::DevicePixels>,
    ) -> gpui::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
        Ok((raster_bounds.size, Vec::new()))
    }
    fn layout_line(
        &self,
        text: &str,
        font_size: gpui::Pixels,
        runs: &[gpui::FontRun],
    ) -> gpui::LineLayout {
        let metrics = self.font_metrics(gpui::FontId(1));
        let mut position = gpui::px(0.);
        let mut glyphs = Vec::with_capacity(text.len());
        for (ix, ch) in text.char_indices() {
            let glyph = self
                .glyph_for_char(gpui::FontId(1), ch)
                .unwrap_or(gpui::GlyphId(0));
            glyphs.push(gpui::ShapedGlyph {
                id: glyph,
                position: gpui::point(position, gpui::px(0.)),
                index: ix,
                is_emoji: false,
            });
            let factor = match glyph.0 {
                0 => 0.3,
                2 => 1.0,
                _ => 0.6,
            };
            position += font_size * factor;
        }
        let mut shaped_runs = Vec::new();
        if !glyphs.is_empty() {
            shaped_runs.push(gpui::ShapedRun {
                font_id: runs.first().map(|r| r.font_id).unwrap_or(gpui::FontId(1)),
                glyphs,
            });
        }
        gpui::LineLayout {
            font_size,
            width: position,
            ascent: font_size * (metrics.ascent / metrics.units_per_em as f32),
            descent: font_size * (metrics.descent / metrics.units_per_em as f32),
            runs: shaped_runs,
            len: text.len(),
            ..Default::default()
        }
    }
    fn recommended_rendering_mode(
        &self,
        _font_id: gpui::FontId,
        _font_size: gpui::Pixels,
    ) -> gpui::TextRenderingMode {
        gpui::TextRenderingMode::Grayscale
    }
}

fn b3b_toggle_text_system() -> (
    std::sync::Arc<NotdefToggleTextSystem>,
    std::sync::Arc<gpui::TextSystem>,
    gpui::WindowTextSystem,
) {
    let platform = std::sync::Arc::new(NotdefToggleTextSystem::new());
    let sys = std::sync::Arc::new(gpui::TextSystem::new(platform.clone()));
    let ts = gpui::WindowTextSystem::new(sys.clone());
    (platform, sys, ts)
}

fn b3b_theme() -> crate::markdown::wysiwyg::WyTheme {
    use crate::markdown::view::style::StyleParams;
    let sp = StyleParams {
        mono: "monospace".into(),
        fg: gpui::Hsla::default(),
        muted_fg: gpui::Hsla::default(),
        code_bg: gpui::Hsla::default(),
        code_inline_fg: gpui::Hsla::default(),
        code_inline_bg: gpui::Hsla::default(),
        divider: gpui::Hsla::default(),
        accent: gpui::Hsla::default(),
        link: gpui::Hsla::default(),
        quote_bg: gpui::Hsla::default(),
        table_head_bg: gpui::Hsla::default(),
        mermaid_accents: [gpui::Hsla::default(); 6],
        mermaid_border: gpui::Hsla::default(),
        para_size: gpui::px(16.),
        para_line: gpui::px(23.2),
        code_size: gpui::px(14.),
        code_line: gpui::px(20.8),
        is_dark: false,
    };
    crate::markdown::wysiwyg::WyTheme::from_style(
        &sp,
        gpui::font(gpui::SharedString::from("monospace")),
        gpui::px(16.),
    )
}

#[test]
fn table_cell_cache_skips_notdef_and_cool_generation_self_heals() {
    use markdown_wysiwyg_engine::frame::cool_start;
    use markdown_wysiwyg_engine::model::WyRenderModel;
    let (platform, _sys, ts) = b3b_toggle_text_system();
    let rd = std::cell::RefCell::new(WyRenderModel::new(b3b_theme()));
    let font = gpui::font("monospace");
    let color = gpui::Hsla::default();
    let fs = gpui::px(16.);
    let bad_text: gpui::SharedString = "中文".into();
    let l0 = markdown_wysiwyg_engine::shape::shape_table_cell_line_cached(&rd, &ts, &bad_text, font.clone(), color, fs);
    assert!(layout_has_notdef(&l0), "未加载字体应返回 notdef 字形");
    let bad_w = f32::from(l0.width());
    assert_eq!(
        rd.borrow().table_cell_cache.borrow().len(),
        0,
        "含 notdef 的坏单元格行不得入缓存"
    );
    let shapes_bad = rd.borrow().table_cell_shapes.get();

    // 正常 ASCII 行会入缓存（作为 cool_start 清空的对照）。
    let good: gpui::SharedString = "ok".into();
    let _ = markdown_wysiwyg_engine::shape::shape_table_cell_line_cached(&rd, &ts, &good, font.clone(), color, fs);
    assert_eq!(rd.borrow().table_cell_cache.borrow().len(), 1);
    let gen0 = rd.borrow().glyph_gen.get();

    // 字体加载完成 + 平台字体代次推进；notdef 冷却触发字形缓存换代清空。
    platform.set_loaded(true);
    ts.add_fonts(Vec::new()).expect("bump font generation");
    let gave_up = cool_start(&rd, 0);
    assert!(!gave_up, "首次 notdef 冷却不应直接判定无字形");
    {
        let rdg = rd.borrow();
        assert!(rdg.glyph_gen.get() > gen0, "cool_start 必须推进字形代次");
        assert_eq!(rdg.table_cell_cache.borrow().len(), 0, "旧代缓存应清空");
        assert!(
            rdg.notdef_retry.borrow().cooling.contains(&0),
            "cool_start 应置冷却态"
        );
    }

    let l1 = markdown_wysiwyg_engine::shape::shape_table_cell_line_cached(&rd, &ts, &bad_text, font.clone(), color, fs);
    assert!(!layout_has_notdef(&l1), "重新排版应拿到新字形而非坏缓存");
    let good_w = f32::from(l1.width());
    assert!(
        good_w > bad_w + 1.0,
        "加载后的新测量应更大（bad={bad_w}, good={good_w}）"
    );
    assert!(
        rd.borrow().table_cell_shapes.get() >= shapes_bad + 2,
        "坏行每次 miss 都要真实重排（shapes 递增）"
    );
    assert_eq!(rd.borrow().table_cell_cache.borrow().len(), 1);
    let hits0 = rd.borrow().table_cell_cache_hits.get();
    let l2 = markdown_wysiwyg_engine::shape::shape_table_cell_line_cached(&rd, &ts, &bad_text, font.clone(), color, fs);
    assert!(!layout_has_notdef(&l2));
    assert_eq!(
        rd.borrow().table_cell_cache_hits.get(),
        hits0 + 1,
        "修好的行应进缓存并在下一轮命中"
    );
    assert!((f32::from(l2.width()) - good_w).abs() < 0.01);
}

#[test]
fn math_fallback_cache_skips_notdef_and_invalidates_on_generation() {
    use markdown_wysiwyg_engine::frame::cool_start;
    use markdown_wysiwyg_engine::model::WyRenderModel;
    let (platform, _sys, ts) = b3b_toggle_text_system();
    let rd = std::cell::RefCell::new(WyRenderModel::new(b3b_theme()));
    let mfont = gpui::font("monospace");
    let color = gpui::Hsla::default();
    let latex = "α+1";
    let l0 = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(&rd, latex, &mfont, 16., color, &ts);
    assert!(
        l0.lines.iter().flatten().any(|s| layout_has_notdef(&s.line)),
        "未加载字体时数学回退段应含 notdef"
    );
    let bad_w = l0.max_line_w;
    assert_eq!(
        rd.borrow().math_fallback_cache.borrow().len(),
        0,
        "含 notdef 的数学回退布局不得入缓存"
    );
    let builds0 = rd.borrow().math_fallback_builds.get();
    assert_eq!(builds0, 1);

    platform.set_loaded(true);
    ts.add_fonts(Vec::new()).expect("bump font generation");
    let l1 = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(&rd, latex, &mfont, 16., color, &ts);
    assert!(
        !l1.lines.iter().flatten().any(|s| layout_has_notdef(&s.line)),
        "字体加载后重排不应再有 notdef"
    );
    assert!(
        l1.max_line_w > bad_w + 1.0,
        "新字形测量应更大（bad={bad_w}, new={}）",
        l1.max_line_w
    );
    assert_eq!(rd.borrow().math_fallback_builds.get(), builds0 + 1);
    assert_eq!(rd.borrow().math_fallback_cache.borrow().len(), 1);
    let l2 = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(&rd, latex, &mfont, 16., color, &ts);
    assert!(std::rc::Rc::ptr_eq(&l1, &l2), "好布局应命中缓存复用 Rc");
    assert_eq!(
        rd.borrow().math_fallback_builds.get(),
        builds0 + 1,
        "命中缓存不得重新构建"
    );
    let gen0 = rd.borrow().glyph_gen.get();
    let _ = cool_start(&rd, 0);
    assert!(rd.borrow().glyph_gen.get() > gen0);
    assert_eq!(
        rd.borrow().math_fallback_cache.borrow().len(),
        0,
        "字形代次推进后数学回退缓存应清空"
    );
    let l3 = markdown_wysiwyg_engine::paint::ensure_math_fallback_layout(&rd, latex, &mfont, 16., color, &ts);
    assert!(!std::rc::Rc::ptr_eq(&l1, &l3), "清理后应重建新布局");
    assert_eq!(rd.borrow().math_fallback_builds.get(), builds0 + 2);
}
#[gpui::test]
fn stretched_aligned_row_hit_caret_and_inline_math_follow_visual_contract(
    cx: &mut TestAppContext,
) {
    use crate::markdown::wysiwyg::element::geom::{
        text_align_offset_for_band_local, text_row_shift, text_visual_location_at, text_y_off,
        wrapped_visual_count, wrapped_visual_widths,
    };
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let words = "word ".repeat(5);
    // A：多视觉子行右对齐（撑高上限 1.8×lh 不足以撑高 ≥2 子行 → 归位/对齐/hit 夹具）。
    // B：单视觉子行右对齐 + 高行内公式 → 真实撑高 + 对齐 + hit/caret/inline math 同测。
    let text = format!(
        "%%ALIGN:RIGHT%%{words} $\\int_0^1 x^2 dx$ TAILXYZ\n\n%%ALIGN:RIGHT%%$\\int_0^1 x^2 dx$ SHORT\n"
    );
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        // 注入高公式位图（与 math.rs 同款夹具：40×70 逻辑 px）。
        let buf = kimg::RgbaImage::from_raw(80, 140, vec![0u8; 80 * 140 * 4]).unwrap();
        let img = std::sync::Arc::new(gpui::RenderImage::new(vec![kimg::Frame::new(buf)]));
        ed.read(cx).math_slots().borrow_mut().insert(
            super::super::inline_math_key("\\int_0^1 x^2 dx"),
            super::super::MathSlot::Ready(img, 40., 70.),
        );
        let width = 300.0f32;
        let frame = build_frame(ed.read(cx), window, px(width), (0., 999_999.));
        let pad = f32::from(frame.padding);
        let avail = width - 2.0 * pad;
        let content = ed.read(cx).content();

        // ---- A：多视觉子行右对齐 + 逐子行定位 / hit / caret / 合成撑高契约 ----
        let row_a = frame.rows.iter().find(|r| r.src_line == 0).expect("段落A行");
        let w0 = row_a.wrapped.first().expect("A 文本 shard");
        let n_visual = wrapped_visual_count(w0);
        assert!(n_visual >= 2, "A 夹具应折成 ≥2 视觉子行，实际 {n_visual}");
        assert_eq!(row_a.align_offsets.len(), n_visual);
        let lh = f32::from(row_a.lh);
        let orig = lh * n_visual as f32;
        let band_a = f32::from(row_a.sub_heights[0]);
        let shift_a = text_row_shift(row_a);
        assert!(
            band_a <= orig + 0.5 && shift_a.abs() < 0.01,
            "多子行带不应被 1.8×lh 上限撑高（band={band_a}, orig={orig}, shift={shift_a}）"
        );
        let widths = wrapped_visual_widths(w0);
        for (i, w) in widths.iter().enumerate() {
            let expect = (avail - *w).max(0.0);
            let got = f32::from(row_a.align_offsets[i]);
            assert!(
                (got - expect).abs() < 0.6,
                "子行 {i} 右对齐 offset 应 = {expect:.1}，实测 {got:.1}"
            );
            assert!(
                pad + f32::from(row_a.x_off) + got + *w <= width - pad + 0.6,
                "子行 {i} 右缘不得越出内容盒"
            );
        }
        // 绘制 mask 计划：每视觉子行横向在内容盒内、纵向逐带不重叠且不越出行高。
        let by_a = row_a.top + px(text_y_off(row_a) + shift_a);
        let mut prev_mask_bottom: Option<f32> = None;
        for j in 0..n_visual {
            let m = markdown_wysiwyg_engine::paint::aligned_subline_mask_bounds(
                point(px(0.), px(0.)),
                &frame,
                by_a + px(lh * j as f32),
                row_a.lh,
            );
            let ml = f32::from(m.origin.x);
            let mb = f32::from(m.origin.y);
            let mr = ml + f32::from(m.size.width);
            let mbot = mb + f32::from(m.size.height);
            assert!(
                ml >= pad - 0.01,
                "mask[{j}] 左缘 {ml} 不得越过内容盒左缘 {pad}"
            );
            assert!(
                mr <= width - pad + 0.6,
                "mask[{j}] 右缘 {mr} 不得越过内容盒右缘 {}",
                width - pad
            );
            if let Some(pb) = prev_mask_bottom {
                assert!(
                    (mb - pb).abs() < 0.01,
                    "mask[{j}] 应与上一子行首尾相接且不重叠（prev_bottom={pb}, top={mb}）"
                );
            }
            prev_mask_bottom = Some(mbot);
        }
        let last_bottom = prev_mask_bottom.unwrap();
        assert!(
            last_bottom <= f32::from(row_a.top) + f32::from(row_a.height) + 0.6,
            "最后一个 mask 底 {last_bottom} 不得越出该行底"
        );
        let target_a = content.find("TAILXYZ").expect("A 源标记");
        let dcol_a = source_to_display(&row_a.byte_map, target_a).min(w0.text.len());
        let p_a = w0.position_for_index(dcol_a, row_a.lh).expect("A 标记位置");
        let sub_a = (f32::from(p_a.y) / lh).floor() as usize;
        assert!(sub_a >= 1, "TAILXYZ 应落在续折行（subline={sub_a}）");
        let loc_a = text_visual_location_at(row_a, f32::from(p_a.y) + lh * 0.5);
        assert_eq!(loc_a.band, 0);
        assert_eq!(loc_a.visual, sub_a);
        let aln_a = text_align_offset_for_band_local(row_a, 0, f32::from(p_a.y));
        assert_eq!(aln_a, row_a.align_offsets[sub_a]);
        assert!((f32::from(loc_a.align) - f32::from(aln_a)).abs() < 0.01);
        let x_a = pad + f32::from(row_a.x_off) + f32::from(aln_a) + f32::from(p_a.x) + 2.0;
        let y_a = f32::from(row_a.top) + text_y_off(row_a) + f32::from(p_a.y) + lh / 2.0;
        let off_a = source_offset_at_local(ed.read(cx), &frame, point(px(x_a), px(y_a)));
        assert!(
            off_a >= target_a && off_a <= target_a + 1,
            "A 末行对齐点击应命中 TAILXYZ（期望 {target_a}..={}，实得 {off_a}）",
            target_a + 1
        );
        ed.update(cx, |e, _| e.set_caret(target_a));
        let (on_a, caret_x_a, caret_y_a) = caret_geometry(ed.read(cx), &frame);
        assert!(on_a);
        let expect_x_a = pad + f32::from(row_a.x_off) + f32::from(aln_a) + f32::from(p_a.x);
        let base_y_a = f32::from(row_a.top) + text_y_off(row_a) + f32::from(p_a.y);
        assert!(
            (f32::from(caret_x_a) - expect_x_a).abs() < 1.0,
            "A 光标 x 应按所在子行对齐：got {} want {expect_x_a}",
            f32::from(caret_x_a)
        );
        assert!(
            f32::from(caret_y_a) >= base_y_a - 1.0
                && f32::from(caret_y_a) <= base_y_a + lh + 1.0,
            "A 光标 y 应在子行带内"
        );
        // A 行内公式：x 叠所在视觉子行对齐偏移（shift=0）。
        let im_a = row_a.extra.inline_maths.first().expect("A 行内公式项");
        let imp_a = w0
            .position_for_index(im_a.display_off, row_a.lh)
            .expect("A 公式显示位置");
        let im_aln_a = text_align_offset_for_band_local(row_a, 0, f32::from(imp_a.y));
        let (imx_a, imy_a) =
            markdown_wysiwyg_engine::paint::inline_math_paint_origin(&frame, row_a, im_a)
                .expect("A 公式原点");
        let expect_imx_a = frame.padding + row_a.x_off + im_aln_a + imp_a.x;
        let expect_imy_a = row_a.top + imp_a.y;
        assert!(
            (f32::from(imx_a) - f32::from(expect_imx_a)).abs() < 0.6,
            "A 行内公式 x 应对齐到所在子行：got {} want {}",
            f32::from(imx_a),
            f32::from(expect_imx_a)
        );
        assert!((f32::from(imy_a) - f32::from(expect_imy_a)).abs() < 0.6);

        // 合成：多视觉子行带被撑高（上限内真实文案做不到）→ 校验渲染坐标契约。
        let mut stretched_a = row_a.clone();
        let extra = 20.0f32;
        let new_band_a = band_a + extra;
        stretched_a.sub_heights[0] = px(new_band_a);
        stretched_a.height += px(extra);
        let shift_s = text_row_shift(&stretched_a);
        assert!(
            (shift_s - extra / 2.0).abs() < 0.6,
            "撑高 shift 应为 (band−orig)/2={}，实得 {shift_s}",
            extra / 2.0
        );
        let probe_local = f32::from(p_a.y) + lh * 0.5;
        let loc_s = text_visual_location_at(&stretched_a, shift_s + probe_local);
        assert_eq!(loc_s.band, 0);
        assert_eq!(loc_s.visual, sub_a, "撑高后渲染坐标仍应命中同一子行");
        assert!(
            (loc_s.local_y - probe_local).abs() < 1.0,
            "撑高后 local_y 必须已扣 shift（got {} want {probe_local}）",
            loc_s.local_y
        );
        assert!((f32::from(loc_s.align) - f32::from(aln_a)).abs() < 0.01);
        let (_, imy_s) =
            markdown_wysiwyg_engine::paint::inline_math_paint_origin(&frame, &stretched_a, im_a)
                .expect("合成撑高公式原点");
        assert!(
            (f32::from(imy_s) - f32::from(expect_imy_a) - shift_s).abs() < 0.6,
            "合成撑高后行内公式 y 应再叠 shift={shift_s}（got {} want {}）",
            f32::from(imy_s),
            f32::from(expect_imy_a) + shift_s
        );

        // ---- B：单视觉子行右对齐 + 真实撑高 + 对齐 hit/caret/inline math ----
        let row_b = frame.rows.iter().find(|r| r.src_line == 2).expect("段落B行");
        let wb = row_b.wrapped.first().expect("B 文本 shard");
        let nb = wrapped_visual_count(wb);
        assert_eq!(nb, 1, "B 夹具应为单视觉子行（实际 {nb}）");
        let lhb = f32::from(row_b.lh);
        let band_b = f32::from(row_b.sub_heights[0]);
        let shift_b = text_row_shift(row_b);
        assert!(
            band_b > lhb + 1.0,
            "B 高行内公式应把该带撑高：band={band_b} > lh={lhb}"
        );
        assert!(
            shift_b > 0.5,
            "B 撑高带文本应居中下移（shift={shift_b}）"
        );
        let aln_b = row_b
            .align_offsets
            .first()
            .copied()
            .unwrap_or(px(0.));
        let width_b = wrapped_visual_widths(wb)[0];
        assert!(
            (f32::from(aln_b) - (avail - width_b).max(0.0)).abs() < 0.6,
            "B 右对齐 offset 应 = avail−行宽：got {} want {}",
            f32::from(aln_b),
            (avail - width_b).max(0.0)
        );
        assert!(
            pad + f32::from(row_b.x_off) + f32::from(aln_b) + width_b <= width - pad + 0.6,
            "B 行右缘不得越出内容盒"
        );
        let target_b = content.find("SHORT").expect("B 源标记");
        // `byte_map` 的源键相对块首（B 行在文档第 2 行，不能直接喂绝对 content 偏移）。
        let block_start_b = content[..target_b].rfind('\n').map(|p| p + 1).unwrap_or(0);
        let rel_b = target_b - block_start_b;
        let dcol_b = source_to_display(&row_b.byte_map, rel_b).min(wb.text.len());
        let p_b = wb.position_for_index(dcol_b, row_b.lh).expect("B 标记位置");
        let x_b = pad + f32::from(row_b.x_off) + f32::from(aln_b) + f32::from(p_b.x) + 2.0;
        let y_b =
            f32::from(row_b.top) + text_y_off(row_b) + shift_b + f32::from(p_b.y) + lhb / 2.0;
        let off_b = source_offset_at_local(ed.read(cx), &frame, point(px(x_b), px(y_b)));
        assert!(
            off_b >= target_b && off_b <= target_b + 1,
            "B 对齐+撑高点击应命中 SHORT（期望 {target_b}..={}，实得 {off_b}）",
            target_b + 1
        );
        ed.update(cx, |e, _| e.set_caret(target_b));
        let (on_b, caret_x_b, caret_y_b) = caret_geometry(ed.read(cx), &frame);
        assert!(on_b);
        let expect_x_b = pad + f32::from(row_b.x_off) + f32::from(aln_b) + f32::from(p_b.x);
        let base_y_b = f32::from(row_b.top) + text_y_off(row_b) + shift_b + f32::from(p_b.y);
        assert!(
            (f32::from(caret_x_b) - expect_x_b).abs() < 1.0,
            "B 光标 x 应含对齐移量：got {} want {expect_x_b}",
            f32::from(caret_x_b)
        );
        assert!(
            f32::from(caret_y_b) >= base_y_b - 1.0
                && f32::from(caret_y_b) <= base_y_b + lhb + 1.0,
            "B 光标 y {} 应在撑高带 [{base_y_b}, {}] 内",
            f32::from(caret_y_b),
            base_y_b + lhb
        );
        let im_b = row_b.extra.inline_maths.first().expect("B 行内公式项");
        let imp_b = wb
            .position_for_index(im_b.display_off, row_b.lh)
            .expect("B 公式显示位置");
        let (imx_b, imy_b) =
            markdown_wysiwyg_engine::paint::inline_math_paint_origin(&frame, row_b, im_b)
                .expect("B 公式原点");
        let expect_imx_b = frame.padding + row_b.x_off + aln_b + imp_b.x;
        let expect_imy_b = row_b.top + px(shift_b) + imp_b.y;
        assert!(
            (f32::from(imx_b) - f32::from(expect_imx_b)).abs() < 0.6,
            "B 行内公式 x 应含对齐移量：got {} want {}",
            f32::from(imx_b),
            f32::from(expect_imx_b)
        );
        assert!(
            (f32::from(imy_b) - f32::from(expect_imy_b)).abs() < 0.6,
            "B 行内公式 y 应叠撑高 shift：got {} want {}",
            f32::from(imy_b),
            f32::from(expect_imy_b)
        );
    });
}

#[gpui::test]
fn block_regions_binary_probe_is_logarithmic_and_matches_linear(
    cx: &mut TestAppContext,
) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let blocks = 600usize;
    let mut text = String::new();
    for i in 0..blocks {
        text.push_str(&format!("p{i}\n```rust\nlet x = {i};\n```\n"));
    }
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|_, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        let e = ed.read(cx);
        let mut max_probes = 0usize;
        let mut n_regions = 0usize;
        // 每块占 4 行：line 0 = 段落，1 = 开围栏，2 = 内容，3 = 闭围栏。
        let queries = [0usize, 1, 2, 3, 4 * 299 + 2, 4 * 599 + 2, 4 * 599 + 3, 4 * 600 - 1];
        for line in queries {
            let (binary_hit, linear_hit, probes, n) = e.region_query_probe_for_test(line);
            n_regions = n;
            assert_eq!(
                binary_hit, linear_hit,
                "line {line}: 二分与线性参考命中必须一致"
            );
            assert_eq!(
                binary_hit,
                e.in_block_content_for_test(line),
                "line {line}: 探针须与生产 region_content 同结果"
            );
            max_probes = max_probes.max(probes);
        }
        assert_eq!(n_regions, blocks, "夹具应生成 {blocks} 个块区域");
        let log_bound = (blocks as f64).log2().ceil() as usize + 2;
        assert!(
            max_probes <= log_bound,
            "region_content 应为 O(log n)：max_probes={max_probes} 应 ≤ {log_bound}（n={blocks}）"
        );
        assert!(
            max_probes * 10 < n_regions,
            "二分比较次数应远小于线性扫描（probes={max_probes}, n={n_regions}）"
        );
    });
}
