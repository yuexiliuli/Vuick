// ---------------------------------------------------------------------------
// 长行优化性能探针（全部 `#[ignore]`，只读 + 计数，不改生产代码）。
//
// 夹具：
// - target/测试多列.js（1,074,289 B / 58 LF 行；9 Extreme 行、2 Long 行、47 Normal 行）
// - target/大文档测试23MB.txt（24,497,794 B / 642,880 显示行，最大行 253 B）
//
// 运行（debug 语义；release 亦可）：
//   cargo test -p editor llp_ -- --ignored --nocapture --test-threads=1
// ---------------------------------------------------------------------------
const LLP_JS_FIXTURE: &str = "../../target/测试多列.js";
const LLP_BIG_FIXTURE: &str = "../../target/大文档测试23MB.txt";

fn llp_path(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn llp_ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn llp_mode() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "release" }
}

fn llp_stats(samples: &[f64]) -> (f64, f64, f64) {
    let mut v: Vec<f64> = samples.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let n = v.len();
    let med = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    };
    (med, v[n - 1], v[0])
}

fn llp_samples_fmt(samples: &[f64]) -> String {
    samples
        .iter()
        .map(|v| format!("{v:.2}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 真实绘制一帧（与 `tests/row_layout_cache_probe.rs::draw_frame` 同姿势：
/// `cx.refresh()` 在测试上下文只入队 RefreshWindows 效果，不立即绘制；必须显式
/// `window.draw(cx)` 才能把 render/build_rows/prepaint/paint 墙钟量进本帧）。
fn llp_frame(cx: &mut VisualTestContext) -> f64 {
    let t = std::time::Instant::now();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    llp_ms(t.elapsed())
}

fn llp_settle(cx: &mut VisualTestContext, frames: usize) {
    cx.run_until_parked();
    for _ in 0..frames {
        let _ = llp_frame(cx);
    }
}

/// 打开 测试多列.js（带 javascript 语言，与 production `open_file` 同一语言 key）。
fn llp_open_js<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<Host>, &'a mut VisualTestContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        ed.update(cx, |ed, _| {
            ed.set_text(text);
            ed.set_language(Some("javascript"));
        });
        Host { ed }
    });
    let cx: &mut VisualTestContext = cx;
    llp_settle(cx, 4);
    crate::prof::dump("llp_js_open_settle");
    (host, cx)
}

/// 直接高亮器探针：Extreme 行必须 opaque（0 style runs、不进 syntect parse），
/// 且 syntect parse 次数不超过非 opaque 行数。
#[test]
#[ignore]
fn llp_js_highlighter() {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_highlighter path={path:?} err={e}");
            return;
        }
    };
    let buffer = crate::Buffer::new(&text);
    let line_count = buffer.line_count();
    let mut hl = crate::editor::highlight::Highlighter::new();
    let t_lang = std::time::Instant::now();
    hl.set_language(Some("javascript"));
    let set_lang_ms = llp_ms(t_lang.elapsed());
    let t = std::time::Instant::now();
    let rows = hl
        .highlight_window(&buffer, 0, line_count.saturating_sub(1), 16)
        .to_vec();
    let window_ms = llp_ms(t.elapsed());
    let t_cached = std::time::Instant::now();
    let _ = hl.highlight_window(&buffer, 0, line_count.saturating_sub(1), 16);
    let cached_window_ms = llp_ms(t_cached.elapsed());
    let parse_count = hl.test_syntect_parse_count();
    let mut extreme_lines = 0usize;
    let mut extreme_runs_nonzero = 0usize;
    let mut non_opaque_lines = 0usize;
    for i in 0..line_count {
        let is_extreme = buffer.line_len(i) > crate::line_stats::EXTREME_LINE_MIN_BYTES;
        if is_extreme {
            extreme_lines += 1;
            if hl.test_row_runs(i) != 0 {
                extreme_runs_nonzero += 1;
            }
        } else {
            non_opaque_lines += 1;
        }
    }
    let row0_runs = hl.test_row_runs(0);
    let cache_len = hl.test_cache_len();
    // 逐行孤立 syntect 解析墙钟（新 Highlighter 单行 buffer）：归因 Long 行首帧卡顿。
    let mut long_line_costs = Vec::new();
    for i in 0..line_count {
        let len = buffer.line_len(i);
        if len > crate::line_stats::LONG_LINE_MIN_BYTES
            && len <= crate::line_stats::EXTREME_LINE_MIN_BYTES
        {
            let line_text = buffer.text().slice_line(i).to_string();
            let b = crate::Buffer::new(&line_text);
            let mut h = crate::editor::highlight::Highlighter::new();
            h.set_language(Some("javascript"));
            let t0 = std::time::Instant::now();
            let _ = h.highlight_window(&b, 0, 0, 0);
            let dt = llp_ms(t0.elapsed());
            long_line_costs.push(format!("line{i}:len{len}:{dt:.1}ms"));
        }
    }
    eprintln!(
        "LONGLINE_PROBE js_highlighter mode={} bytes={} lines={} set_lang_ms={set_lang_ms:.2} \
         window_ms={window_ms:.2} cached_window_ms={cached_window_ms:.2} rows={} \
         syntect_parse_count={} non_opaque_lines={} extreme_lines={} extreme_runs_nonzero={} \
         row0_runs={} cache_len={} long_line_costs=[{}]",
        llp_mode(),
        text.len(),
        line_count,
        rows.len(),
        parse_count,
        non_opaque_lines,
        extreme_lines,
        extreme_runs_nonzero,
        row0_runs,
        cache_len,
        long_line_costs.join(" ")
    );
    assert_eq!(extreme_runs_nonzero, 0, "Extreme 行应 opaque（0 style runs）");
    assert_eq!(row0_runs, 0, "line 0（Extreme）应无 syntect runs");
    assert!(
        parse_count <= non_opaque_lines,
        "syntect parse 次数（{parse_count}）不得超过非 opaque 行数（{non_opaque_lines}）"
    );
}

/// 1) JS 夹具：打开/挂载 + 首帧拆分、稳态 10 帧、点击 line 0 pin 高亮、光标 blink repaint，
///    并采集 test-only 计数器（整行 row_layout 请求 / 宽索引构建 / 样式转换 / 行缓存）。
#[gpui::test]
#[ignore]
fn llp_js_open_steady(cx: &mut TestAppContext) {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_open_steady path={path:?} err={e}");
            return;
        }
    };
    let mode = llp_mode();
    let bytes = text.len();
    let lf_lines = text.split('\n').count();

    cx.update(crate::test_support::bind_local_keymaps);
    let t_win = std::time::Instant::now();
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let cx: &mut VisualTestContext = cx;
    let window_ms = llp_ms(t_win.elapsed());

    // 载入（Buffer::new/Rope + reset_document）与语言设置分开计时。
    let t_load = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_text(&text));
    });
    let load_ms = llp_ms(t_load.elapsed());

    let t_lang = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("javascript")));
    });
    let lang_ms = llp_ms(t_lang.elapsed());

    let t_pump = std::time::Instant::now();
    cx.run_until_parked();
    let pump_ms = llp_ms(t_pump.elapsed());

    let first_frame_ms = llp_frame(cx);

    let mut settle_frames = Vec::new();
    let mut settle_detail = Vec::new();
    for _ in 0..4 {
        let dt = llp_frame(cx);
        let (styled, rows_n, fill) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.read(cx);
            (
                ed.test_style_store_stats().1,
                ed.test_row_cache().1,
                ed.test_hl_fill(),
            )
        });
        settle_frames.push(dt);
        settle_detail.push(format!(
            "{dt:.1}ms/styled={styled}/rows={rows_n}/fill={fill:?}"
        ));
    }
    let (settle_med, settle_max, _) = llp_stats(&settle_frames);
    crate::prof::dump("llp_js_open_settle");

    let (
        lines,
        display_lines,
        chars,
        shape_max_chars,
        shape_max_bytes,
        scroll_items,
        viewport_h,
        (long_row_reqs, width_stats, style_stats, row_cache, row_vec_cmp, hl_row0_runs, hl_fill, wrap_shape_reqs, metrics),
    ) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shape = ed.document_shape();
        (
            ed.line_count(),
            ed.display_line_count(),
            ed.char_count(),
            shape.max_line_chars(),
            shape.max_line_bytes(),
            ed.test_scroll_item_count(),
            ed.list_viewport_height(),
            (
                ed.test_long_row_layout_requests(),
                ed.test_row_width_cache_stats(),
                ed.test_style_store_stats(),
                ed.test_row_cache(),
                ed.test_row_cache_vector_compares(),
                ed.test_hl_row_runs(0),
                ed.test_hl_fill(),
                ed.test_wrap_shape_requests(),
                ed.test_metrics(),
            ),
        )
    });
    eprintln!(
        "LONGLINE_PROBE js_open mode={mode} bytes={bytes} lf_lines={lf_lines} lines={lines} \
         display_lines={display_lines} chars={chars} max_line_chars={shape_max_chars} \
         max_line_bytes={shape_max_bytes} window_ms={window_ms:.2} load_ms={load_ms:.2} \
         lang_ms={lang_ms:.2} pump_ms={pump_ms:.2} first_frame_ms={first_frame_ms:.2} \
         settle_frames=[{}] settle_med={settle_med:.2} settle_max={settle_max:.2} \
         settle_detail=[{}] scroll_items={scroll_items} viewport_h={viewport_h:.1} metrics={metrics:?} \
         long_row_layout_reqs={long_row_reqs} width_cache={width_stats:?} \
         style_stats={style_stats:?} row_cache={row_cache:?} row_vec_cmp={row_vec_cmp} \
         hl_row0_runs={hl_row0_runs} hl_fill={hl_fill:?} wrap_shape_reqs={wrap_shape_reqs}",
        llp_samples_fmt(&settle_frames),
        settle_detail.join("; ")
    );

    // 稳态 10 帧（不滚动、无 pin）。
    let mut steady = Vec::new();
    for _ in 0..10 {
        steady.push(llp_frame(cx));
    }
    let (steady_med, steady_max, steady_min) = llp_stats(&steady);
    crate::prof::dump("llp_js_steady");
    let (win_lo, win_hi) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        let (vis_top, _) = ed.test_text_scroll_top();
        let lh = ed.test_metrics().1.max(1.0);
        let nrows = ((ed.list_viewport_height() / lh).ceil() as usize).max(12);
        let lo = vis_top.saturating_sub(nrows);
        let hi = (vis_top + nrows * 2).min(ed.line_count().saturating_sub(1));
        (lo, hi)
    });
    let mut build_rows = Vec::new();
    for _ in 0..10 {
        let t = std::time::Instant::now();
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| {
                let _ = ed.test_build_rows_carets(window, win_lo, win_hi);
            });
        });
        build_rows.push(llp_ms(t.elapsed()));
    }
    let (br_med, br_max, br_min) = llp_stats(&build_rows);
    eprintln!(
        "LONGLINE_PROBE js_steady mode={mode} frames=10 frame_samples=[{}] \
         frame_med={steady_med:.2} frame_max={steady_max:.2} frame_min={steady_min:.2} \
         build_rows_win={win_lo}..={win_hi} br_samples=[{}] br_med={br_med:.2} \
         br_max={br_max:.2} br_min={br_min:.2}",
        llp_samples_fmt(&steady),
        llp_samples_fmt(&build_rows)
    );

    // 单击 line 0（"Object" 词内，字节 10）→ pin Single 同词高亮；量首帧（可能含首扫）与稳态帧。
    let (_cw, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let click_byte = 10usize;
    let click_x = cx.update(|window, cx| {
        let ed = host.read(cx).ed.read(cx);
        px(gutter + ed.test_char_boundary_x(window, 0, click_byte))
    });
    let click_y = px(lh * 0.5);
    let mods = Modifiers::default();
    let t_click = std::time::Instant::now();
    cx.simulate_mouse_move(point(click_x, click_y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(click_x, click_y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(click_x, click_y), MouseButton::Left, mods);
    let pin_first_frame_ms = llp_frame(cx);
    let click_total_ms = llp_ms(t_click.elapsed());
    let (pin_single, pin_focus, pin_memo0, sel_head) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            matches!(
                ed.test_word_hl_mode(),
                Some(crate::editor::view::WordHlMode::Single)
            ),
            ed.test_word_hl_focus(),
            ed.test_word_hl_memo_hits(),
            ed.selection().head(),
        )
    });
    let mut pin_frames = Vec::new();
    for _ in 0..10 {
        pin_frames.push(llp_frame(cx));
    }
    let (pin_med, pin_max, pin_min) = llp_stats(&pin_frames);
    let (pin_memo1, caret_focused) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (ed.test_word_hl_memo_hits(), ed.test_caret_focused())
    });
    // 光标 blink repaint：真实等待过 300ms 暂停期 + 推进 fake timer 唤醒 blink 循环。
    std::thread::sleep(std::time::Duration::from_millis(320));
    cx.executor().advance_clock(std::time::Duration::from_millis(550));
    let blink_frame_ms = llp_frame(cx);
    eprintln!(
        "LONGLINE_PROBE js_pin mode={mode} click_byte={click_byte} click_x={:.2} \
         click_total_ms={click_total_ms:.2} click_frame_ms={pin_first_frame_ms:.2} \
         pin_single={pin_single} pin_focus={pin_focus:?} sel_head={sel_head} \
         pin_frames=[{}] pin_med={pin_med:.2} pin_max={pin_max:.2} pin_min={pin_min:.2} \
         memo_hits={pin_memo0}->{pin_memo1} caret_focused={caret_focused} \
         blink_frame_ms={blink_frame_ms:.2}",
        click_x.as_f32(),
        llp_samples_fmt(&pin_frames)
    );
    // 明显卡顿检查（>100ms 即标 STALL）。
    let phases = [
        ("window", window_ms),
        ("load", load_ms),
        ("lang", lang_ms),
        ("pump", pump_ms),
        ("first_frame", first_frame_ms),
        ("settle_max", settle_max),
        ("steady_max", steady_max),
        ("br_max", br_max),
        ("click_frame", pin_first_frame_ms),
        ("pin_max", pin_max),
        ("blink_frame", blink_frame_ms),
    ];
    let max_phase = phases
        .iter()
        .fold(("none", 0.0f64), |acc, (n, v)| if *v > acc.1 { (*n, *v) } else { acc });
    eprintln!(
        "LONGLINE_PROBE stall_check scope=js_open max_phase={} max_ms={:.2} stall_gt100ms={}",
        max_phase.0,
        max_phase.1,
        max_phase.1 > 100.0
    );
    assert!(lines >= 57, "JS 夹具应至少 57 逻辑行（实得 {lines}）");
}

/// 2) JS 夹具：line 0 早/深可见位置 click hit-test / caret x 墙钟与一致性（整行 reference 对拍）。
#[gpui::test]
#[ignore]
fn llp_js_hit_test(cx: &mut TestAppContext) {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_hit_test path={path:?} err={e}");
            return;
        }
    };
    let mode = llp_mode();
    let (host, cx) = llp_open_js(cx, &text);
    let (cw, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let (bounds, visible_chars, viewport_h) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (ed.test_element_bounds(), ed.test_visible_chars(), ed.list_viewport_height())
    });
    let harea_w = (bounds.size.width.as_f32() - gutter).max(1.0);
    let mono = cx.update(|_, cx| host.read(cx).ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px()));
    let line0_len = cx.update(|_, cx| host.read(cx).ed.read(cx).buffer_text().slice_line(0).len());
    let line0 = cx.update(|_, cx| host.read(cx).ed.read(cx).buffer_text().slice_line(0).to_string());

    let t_ref = std::time::Instant::now();
    let reference = cx.update(|window, _| shape_full_line_reference(window, &mono, font_size, &line0));
    let reference_shape_ms = llp_ms(t_ref.elapsed());

    let early_xs = [
        0.0f32,
        cw * 10.0,
        cw * 100.0,
        (harea_w - 4.0 * cw).max(cw),
    ];
    for x in early_xs {
        let expected = reference.closest_index_for_x(px(x));
        let (got, first_ms, med_ms) = cx.update(|window, cx| {
            let ed = host.read(cx).ed.read(cx);
            let t0 = std::time::Instant::now();
            let got = ed.test_row_closest_index_for_x(window, 0, x);
            let first = llp_ms(t0.elapsed());
            let t1 = std::time::Instant::now();
            let mut last = got;
            for _ in 0..20 {
                last = ed.test_row_closest_index_for_x(window, 0, x);
            }
            (last, first, llp_ms(t1.elapsed()) / 20.0)
        });
        let (off, off_first_ms, off_med_ms) = cx.update(|window, cx| {
            let ed = host.read(cx).ed.read(cx);
            let t0 = std::time::Instant::now();
            let off = ed.test_offset_at_point(window, gutter + x, lh * 0.5);
            let first = llp_ms(t0.elapsed());
            let t1 = std::time::Instant::now();
            let mut last = off;
            for _ in 0..20 {
                last = ed.test_offset_at_point(window, gutter + x, lh * 0.5);
            }
            (last, first, llp_ms(t1.elapsed()) / 20.0)
        });
        eprintln!(
            "LONGLINE_PROBE js_hit mode={mode} phase=early x={x:.2} closest={got:?} \
             expected={expected} closest_ok={} closest_first_ms={first_ms:.3} \
             closest_avg20_ms={med_ms:.3} offset={off} offset_ok={} \
             offset_first_ms={off_first_ms:.3} offset_avg20_ms={off_med_ms:.3}",
            got == Some(expected),
            off == expected
        );
        assert_eq!(got, Some(expected), "early x={x} closest 应与整行 reference 一致");
        assert_eq!(off, expected, "early x={x} offset_at_point 应与 reference 一致");
    }

    // 深横滚：hscroll>0 后测深可见位置（左缘/中部/接近视口右缘）与深字节 caret x。
    let deep_cols = 80_000usize;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_hscroll(deep_cols));
    });
    llp_settle(cx, 2);
    let hscroll = cx.update(|_, cx| host.read(cx).ed.read(cx).test_hscroll_px());
    let (wbuilds, wentries) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_row_width_cache_stats());
    eprintln!(
        "LONGLINE_PROBE js_hit mode={mode} phase=hscroll setup deep_cols={deep_cols} \
         hscroll_px={hscroll:.2} harea_w={harea_w:.1} cw={cw:.2} lh={lh:.2} gutter={gutter:.2} \
         viewport_h={viewport_h:.1} visible_chars={visible_chars} line0_len={line0_len} \
         reference_shape_ms={reference_shape_ms:.2} width_cache_builds={wbuilds} entries={wentries}"
    );
    assert!(hscroll > 0.0, "深横滚应真实生效（hscroll={hscroll}）");
    let deep_rels = [0.0f32, cw * 10.0, harea_w * 0.5, (harea_w - 4.0 * cw).max(cw)];
    for rel in deep_rels {
        let x_text = hscroll + rel;
        let expected = reference.closest_index_for_x(px(x_text));
        let (got, first_ms, med_ms) = cx.update(|window, cx| {
            let ed = host.read(cx).ed.read(cx);
            let t0 = std::time::Instant::now();
            let got = ed.test_row_closest_index_for_x(window, 0, x_text);
            let first = llp_ms(t0.elapsed());
            let t1 = std::time::Instant::now();
            let mut last = got;
            for _ in 0..20 {
                last = ed.test_row_closest_index_for_x(window, 0, x_text);
            }
            (last, first, llp_ms(t1.elapsed()) / 20.0)
        });
        let (off, off_first_ms, off_med_ms) = cx.update(|window, cx| {
            let ed = host.read(cx).ed.read(cx);
            let local_x = gutter + rel;
            let t0 = std::time::Instant::now();
            let off = ed.test_offset_at_point(window, local_x, lh * 0.5);
            let first = llp_ms(t0.elapsed());
            let t1 = std::time::Instant::now();
            let mut last = off;
            for _ in 0..20 {
                last = ed.test_offset_at_point(window, local_x, lh * 0.5);
            }
            (last, first, llp_ms(t1.elapsed()) / 20.0)
        });
        eprintln!(
            "LONGLINE_PROBE js_hit mode={mode} phase=deep rel={rel:.2} x_text={x_text:.2} \
             closest={got:?} expected={expected} closest_ok={} closest_first_ms={first_ms:.3} \
             closest_avg20_ms={med_ms:.3} offset={off} offset_ok={} \
             offset_first_ms={off_first_ms:.3} offset_avg20_ms={off_med_ms:.3}",
            got == Some(expected),
            off == expected
        );
        assert_eq!(got, Some(expected), "deep rel={rel} closest 应与 reference 一致");
        assert_eq!(off, expected, "deep rel={rel} offset_at_point 应与 reference 一致");
    }
    for byte_col in [0usize, 10, 80_000, 100_000, 120_000, line0_len] {
        let byte_col = byte_col.min(line0_len);
        let expected_x = reference.x_for_index(byte_col).as_f32();
        let (got_x, first_ms, med_ms) = cx.update(|window, cx| {
            let ed = host.read(cx).ed.read(cx);
            let t0 = std::time::Instant::now();
            let got = ed.test_char_boundary_x(window, 0, byte_col);
            let first = llp_ms(t0.elapsed());
            let t1 = std::time::Instant::now();
            let mut last = got;
            for _ in 0..20 {
                last = ed.test_char_boundary_x(window, 0, byte_col);
            }
            (last, first, llp_ms(t1.elapsed()) / 20.0)
        });
        eprintln!(
            "LONGLINE_PROBE js_hit mode={mode} phase=caret_x byte_col={byte_col} \
             got_x={got_x:.3} expected_x={expected_x:.3} x_ok={} first_ms={first_ms:.3} \
             avg20_ms={med_ms:.3}",
            (got_x - expected_x).abs() < 0.001
        );
        assert!(
            (got_x - expected_x).abs() < 0.001,
            "byte_col={byte_col} caret x 应与 reference 精确一致（got={got_x} expected={expected_x}）"
        );
    }
    let (lrr, final_width_stats) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_long_row_layout_requests(),
            ed.test_row_width_cache_stats(),
        )
    });
    eprintln!(
        "LONGLINE_PROBE js_hit mode={mode} phase=tail long_row_layout_reqs={lrr} \
         width_cache={final_width_stats:?}"
    );
    assert_eq!(lrr, 0, "Long/Extreme 几何查询不得请求整行 row_layout");
}

/// 3) JS 夹具：横向滚动帧墙钟（首个 hscroll>0 建宽索引 + 后续命中帧）。
#[gpui::test]
#[ignore]
fn llp_js_hscroll(cx: &mut TestAppContext) {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_hscroll path={path:?} err={e}");
            return;
        }
    };
    let mode = llp_mode();
    let (host, cx) = llp_open_js(cx, &text);
    let (cw, _lh, _gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let (builds0, entries0, lrr0) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_row_width_cache_stats().0,
            ed.test_row_width_cache_stats().1,
            ed.test_long_row_layout_requests(),
        )
    });
    // 起始稳态帧基线。
    let mut base_frames = Vec::new();
    for _ in 0..5 {
        base_frames.push(llp_frame(cx));
    }
    let (base_med, base_max, _) = llp_stats(&base_frames);
    crate::prof::dump("llp_js_hscroll_base");

    let deep_cols = 80_000usize;
    let t_set = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_hscroll(deep_cols));
    });
    let set_hscroll_ms = llp_ms(t_set.elapsed());
    let hscroll_first_frame_ms = llp_frame(cx);
    crate::prof::dump("llp_js_hscroll_first");
    let (hscroll_px, builds1, entries1) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_hscroll_px(),
            ed.test_row_width_cache_stats().0,
            ed.test_row_width_cache_stats().1,
        )
    });
    let mut cached_frames = Vec::new();
    for _ in 0..10 {
        cached_frames.push(llp_frame(cx));
    }
    crate::prof::dump("llp_js_hscroll_cached");
    let (cached_med, cached_max, cached_min) = llp_stats(&cached_frames);
    let mut cached_build_rows = Vec::new();
    for _ in 0..5 {
        let t = std::time::Instant::now();
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| {
                let _ = ed.test_build_rows_carets(window, 0, 57);
            });
        });
        cached_build_rows.push(llp_ms(t.elapsed()));
    }
    let (cbr_med, cbr_max, _) = llp_stats(&cached_build_rows);
    let (builds2, lrr2) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_row_width_cache_stats().0,
            ed.test_long_row_layout_requests(),
        )
    });
    // 第二次深跳（同可见行，宽索引应全命中）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_hscroll(120_000));
    });
    let second_jump_first_ms = llp_frame(cx);
    let mut second_jump_frames = Vec::new();
    for _ in 0..5 {
        second_jump_frames.push(llp_frame(cx));
    }
    let (sj_med, sj_max, _) = llp_stats(&second_jump_frames);
    let (builds3, lrr3, hscroll2) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_row_width_cache_stats().0,
            ed.test_long_row_layout_requests(),
            ed.test_hscroll_px(),
        )
    });
    eprintln!(
        "LONGLINE_PROBE js_hscroll mode={mode} cw={cw:.2} deep_cols={deep_cols} \
         set_hscroll_ms={set_hscroll_ms:.3} hscroll_px={hscroll_px:.2} \
         base_frames=[{}] base_med={base_med:.2} base_max={base_max:.2} \
         first_hscroll_frame_ms={hscroll_first_frame_ms:.2} width_builds={builds0}->{builds1}->{builds2}->{builds3} \
         width_entries={entries0}->{entries1} cached_frames=[{}] cached_med={cached_med:.2} \
         cached_max={cached_max:.2} cached_min={cached_min:.2} \
         cached_build_rows=[{}] cbr_med={cbr_med:.2} cbr_max={cbr_max:.2} \
         second_jump_hscroll_px={hscroll2:.2} second_first_frame_ms={second_jump_first_ms:.2} \
         second_frames=[{}] second_med={sj_med:.2} second_max={sj_max:.2} \
         long_row_layout_reqs={lrr0}->{lrr2}->{lrr3}",
        llp_samples_fmt(&base_frames),
        llp_samples_fmt(&cached_frames),
        llp_samples_fmt(&cached_build_rows),
        llp_samples_fmt(&second_jump_frames)
    );
    let floor = base_max.max(50.0);
    let max_phase = [
        ("first_hscroll", hscroll_first_frame_ms),
        ("cached_max", cached_max),
        ("second_first", second_jump_first_ms),
        ("second_max", sj_max),
    ]
    .into_iter()
    .fold(("none", 0.0f64), |acc, (n, v)| if v > acc.1 { (n, v) } else { acc });
    eprintln!(
        "LONGLINE_PROBE stall_check scope=js_hscroll max_phase={} max_ms={:.2} \
         stall_gt100ms={} floor_ms={:.2}",
        max_phase.0,
        max_phase.1,
        max_phase.1 > 100.0,
        floor
    );
    assert!(hscroll_px > 0.0, "横向滚动应生效");
    assert_eq!(lrr3, 0, "横滚帧不得请求整行 row_layout");
    assert_eq!(
        builds2, builds1,
        "首次 hscroll 后 10 个缓存帧不应重复构建宽索引（{builds1} -> {builds2}）"
    );
}

/// 4) JS 夹具：垂直滚过全部逻辑行 + 跳到底部的帧墙钟。
#[gpui::test]
#[ignore]
fn llp_js_vscroll(cx: &mut TestAppContext) {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_vscroll path={path:?} err={e}");
            return;
        }
    };
    let mode = llp_mode();
    let (host, cx) = llp_open_js(cx, &text);
    let lines = cx.update(|_, cx| host.read(cx).ed.read(cx).line_count());
    let mut frames = Vec::new();
    let mut max_entry = (0usize, 0.0f64);
    let mut total_wall = 0.0f64;
    for target in 0..lines {
        let t = std::time::Instant::now();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.scroll_to_line(target));
        });
        let _ = llp_frame(cx);
        let dt = llp_ms(t.elapsed());
        total_wall += dt;
        frames.push(dt);
        if dt > max_entry.1 {
            max_entry = (target, dt);
        }
    }
    let (med, max, min) = llp_stats(&frames);
    let (later_top, later_scroll_px) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (ed.viewport_top_line(), ed.test_text_scroll_top())
    });
    let t_bottom = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_scroll_to_bottom());
    });
    let _ = llp_frame(cx);
    let bottom_ms = llp_ms(t_bottom.elapsed());
    let mut bottom_settle = Vec::new();
    for _ in 0..3 {
        bottom_settle.push(llp_frame(cx));
    }
    let (bottom_top, bottom_scroll, bottom_items, bottom_metrics, bottom_counter) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.viewport_top_line(),
            ed.test_text_scroll_top(),
            ed.test_scroll_item_count(),
            ed.test_metrics(),
            (
                ed.test_long_row_layout_requests(),
                ed.test_row_width_cache_stats(),
                ed.test_style_store_stats(),
                ed.test_row_cache(),
            ),
        )
    });
    eprintln!(
        "LONGLINE_PROBE js_vscroll mode={mode} lines={lines} frames={} total_ms={total_wall:.2} \
         frame_med={med:.2} frame_max={max:.2} frame_min={min:.2} max_target={} max_ms={:.2} \
         last_top={later_top} last_scroll={later_scroll_px:?} bottom_ms={bottom_ms:.2} \
         bottom_settle=[{}] bottom_top={bottom_top} bottom_scroll={bottom_scroll:?} \
         bottom_items={bottom_items} bottom_metrics={bottom_metrics:?} \
         bottom_counters={bottom_counter:?}",
        frames.len(),
        max_entry.0,
        max_entry.1,
        llp_samples_fmt(&bottom_settle)
    );
}

/// 5) JS 夹具：软换行 ON 收敛帧（Exreme 单行不 shape）与 OFF 恢复帧墙钟。
#[gpui::test]
#[ignore]
fn llp_js_softline_toggle(cx: &mut TestAppContext) {
    let path = llp_path(LLP_JS_FIXTURE);
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP js_softline_toggle path={path:?} err={e}");
            return;
        }
    };
    let mode = llp_mode();
    let (host, cx) = llp_open_js(cx, &text);
    let (lines, base_total, base_shapes, base_sync_calls) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.line_count(),
            ed.test_wrap_total_rows(),
            ed.test_wrap_shape_requests(),
            ed.test_wrap_sync_calls(),
        )
    });

    let t_on_sync = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.set_soft_wrap(true);
        });
    });
    let on_sync_ms = llp_ms(t_on_sync.elapsed());
    let shapes_after_sync = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_shape_requests());

    let t_on_total = std::time::Instant::now();
    let mut on_frames = Vec::new();
    let mut converged = false;
    for _ in 0..300 {
        let dt = llp_frame(cx);
        on_frames.push(dt);
        let conv = cx.update(|_, cx| host.read(cx).ed.read(cx).test_wrap_is_converged());
        if conv && on_frames.len() >= 2 {
            converged = true;
            break;
        }
    }
    let on_total_ms = llp_ms(t_on_total.elapsed());
    let (on_med, on_max, on_min) = llp_stats(&on_frames);
    let (
        on_total_rows,
        on_extreme_seg0,
        on_extreme_present,
        on_extreme_ranges,
        on_shapes,
        on_sync_calls,
        on_dirty,
    ) = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            (
                ed.test_wrap_total_rows(),
                ed.test_wrap_segment_count(0),
                ed.test_wrap_layout_present(window, 0),
                ed.test_wrap_ranges(window, 0),
                ed.test_wrap_shape_requests(),
                ed.test_wrap_sync_calls(),
                ed.test_wrap_index_dirty(),
            )
        })
    });
    let mut on_steady = Vec::new();
    for _ in 0..10 {
        on_steady.push(llp_frame(cx));
    }
    let (on_steady_med, on_steady_max, _) = llp_stats(&on_steady);

    let t_off_sync = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.set_soft_wrap(false);
        });
    });
    let off_sync_ms = llp_ms(t_off_sync.elapsed());
    let mut off_frames = Vec::new();
    for _ in 0..6 {
        off_frames.push(llp_frame(cx));
    }
    let (off_med, off_max, off_min) = llp_stats(&off_frames);
    let (off_enabled, off_total_rows, off_shapes, off_sync_calls) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_wrap_enabled(),
            ed.test_wrap_total_rows(),
            ed.test_wrap_shape_requests(),
            ed.test_wrap_sync_calls(),
        )
    });
    let first_on: Vec<f64> = on_frames.iter().take(5).cloned().collect();
    let max_phase = [
        ("on_sync", on_sync_ms),
        ("on_frame_max", on_max),
        ("on_steady_max", on_steady_max),
        ("off_sync", off_sync_ms),
        ("off_frame_max", off_max),
    ]
    .into_iter()
    .fold(("none", 0.0f64), |acc, (n, v)| if v > acc.1 { (n, v) } else { acc });
    eprintln!(
        "LONGLINE_PROBE js_softline mode={mode} lines={lines} base_total_rows={base_total} \
         on_sync_ms={on_sync_ms:.2} on_frames_count={} on_total_ms={on_total_ms:.2} \
         on_frame_med={on_med:.2} on_frame_max={on_max:.2} on_frame_min={on_min:.2} \
         first_on_frames=[{}] converged={converged} total_rows={on_total_rows} \
         extreme_seg0={on_extreme_seg0} extreme_layout_present={on_extreme_present} \
         extreme_ranges={:?} wrap_shapes={base_shapes}->{shapes_after_sync}->{on_shapes} \
         wrap_sync_calls={base_sync_calls}->{on_sync_calls} wrap_dirty={on_dirty} \
         on_steady=[{}] on_steady_med={on_steady_med:.2} on_steady_max={on_steady_max:.2} \
         off_sync_ms={off_sync_ms:.2} off_frames=[{}] off_frame_med={off_med:.2} \
         off_frame_max={off_max:.2} off_frame_min={off_min:.2} off_enabled={off_enabled} \
         off_total_rows={off_total_rows} off_shapes={off_shapes} off_sync_calls={off_sync_calls}",
        on_frames.len(),
        llp_samples_fmt(&first_on),
        on_extreme_ranges,
        llp_samples_fmt(&on_steady),
        llp_samples_fmt(&off_frames)
    );
    eprintln!(
        "LONGLINE_PROBE stall_check scope=js_softline max_phase={} max_ms={:.2} \
         stall_gt100ms={}",
        max_phase.0,
        max_phase.1,
        max_phase.1 > 100.0
    );
    assert!(converged, "wrap ON 应在有界帧内收敛");
    assert_eq!(on_extreme_seg0, 1, "Extreme 行 wrap 下应恒 1 段");
    assert!(!on_extreme_present, "Extreme 行不应有 WrappedLine（不 shape）");
    assert_eq!(
        on_extreme_ranges,
        vec![0..cx.update(|_, cx| host.read(cx).ed.read(cx).buffer_text().slice_line(0).len())],
        "Extreme 行应整行单段"
    );
    assert!(!off_enabled, "toggle OFF 后 wrap 应关闭");
    assert_eq!(off_total_rows, base_total, "toggle OFF 应恢复原始行/段总数");
}

/// 6) 大文档 23MB：后台 prep 分解 + UI O(1) 挂载 + 首帧 + 稳态/滚帧 + 内容 sanity。
///    （真实 shell 渐进打开链路另用 `bench_open_large_txt_progressive` 测。）
#[gpui::test]
#[ignore]
fn llp_big_txt_mount_scroll(cx: &mut TestAppContext) {
    let path = llp_path(LLP_BIG_FIXTURE);
    let t_read = std::time::Instant::now();
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("LONGLINE_PROBE SKIP big_txt_mount_scroll path={path:?} err={e}");
            return;
        }
    };
    let read_ms = llp_ms(t_read.elapsed());
    let mode = llp_mode();
    let bytes = text.len();
    let lines_expected = text.lines().count().max(1);
    let chars_expected = text.chars().count();

    // 模拟生产后台预处理（准备 typed text / 统计 / 形状）。
    let t_rope = std::time::Instant::now();
    let rope = ropey::Rope::from_str(&text);
    let rope_ms = llp_ms(t_rope.elapsed());
    let t_stats = std::time::Instant::now();
    let (max_line_chars, hist) = crate::buffer::compute_line_stats(&rope);
    let stats_ms = llp_ms(t_stats.elapsed());
    let t_shape = std::time::Instant::now();
    let shape = crate::line_stats::DocumentShape::from_rope(&rope);
    let shape_ms = llp_ms(t_shape.elapsed());
    let (shape_lines, shape_max_chars, shape_max_bytes, shape_extreme) = (
        shape.line_count(),
        shape.max_line_chars(),
        shape.max_line_bytes(),
        shape.class_count(crate::line_stats::LineClass::Extreme),
    );

    cx.update(crate::test_support::bind_local_keymaps);
    let t_win = std::time::Instant::now();
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let cx: &mut VisualTestContext = cx;
    let window_ms = llp_ms(t_win.elapsed());

    let t_mount = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.set_rope_with_stats_defer_with_shape(rope, max_line_chars, hist, shape);
            ed.set_language(Some("text"));
        });
    });
    let mount_ms = llp_ms(t_mount.elapsed());

    let t_pump = std::time::Instant::now();
    cx.run_until_parked();
    let pump_ms = llp_ms(t_pump.elapsed());
    let first_frame_ms = llp_frame(cx);
    let mut settle_frames = Vec::new();
    for _ in 0..4 {
        settle_frames.push(llp_frame(cx));
    }
    let (settle_med, settle_max, _) = llp_stats(&settle_frames);

    let (
        lines,
        display_lines,
        chars,
        content_eq_ms,
        content_ok,
        first_line,
        last_line,
        shape_now,
        scroll_items,
        viewport_h,
        counters,
    ) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed_r = ed.read(cx);
        let t_eq = std::time::Instant::now();
        let content_ok = ed_r.text_string() == text;
        let content_eq_ms = llp_ms(t_eq.elapsed());
        let first_line = ed_r.buffer_text().slice_line(0).to_string();
        let last_idx = ed_r.buffer_text().lines_len().saturating_sub(1);
        let last_line = ed_r.buffer_text().slice_line(last_idx).to_string();
        let shape_now = ed_r.document_shape().clone();
        let counters = (
            ed_r.test_long_row_layout_requests(),
            ed_r.test_row_width_cache_stats(),
            ed_r.test_style_store_stats(),
            ed_r.test_row_cache(),
            ed_r.test_wrap_shape_requests(),
        );
        (
            ed_r.line_count(),
            ed_r.display_line_count(),
            ed_r.char_count(),
            content_eq_ms,
            content_ok,
            first_line,
            last_line,
            shape_now,
            ed_r.test_scroll_item_count(),
            ed_r.list_viewport_height(),
            counters,
        )
    });
    eprintln!(
        "LONGLINE_PROBE big_txt_open mode={mode} bytes={bytes} read_ms={read_ms:.2} \
         rope_ms={rope_ms:.2} stats_ms={stats_ms:.2} shape_ms={shape_ms:.2} \
         lines_expected={lines_expected} chars_expected={chars_expected} \
         shape_lines={shape_lines} shape_max_chars={shape_max_chars} \
         shape_max_bytes={shape_max_bytes} shape_extreme={shape_extreme} \
         window_ms={window_ms:.2} mount_ms={mount_ms:.2} pump_ms={pump_ms:.2} \
         first_frame_ms={first_frame_ms:.2} settle_frames=[{}] settle_med={settle_med:.2} \
         settle_max={settle_max:.2} lines={lines} display_lines={display_lines} chars={chars} \
         content_ok={content_ok} content_eq_ms={content_eq_ms:.2} \
         first_line={first_line:?} last_line={last_line:?} \
         shape_now_lines={} shape_now_max_bytes={} scroll_items={scroll_items} \
         viewport_h={viewport_h:.1} counters={counters:?}",
        llp_samples_fmt(&settle_frames),
        shape_now.line_count(),
        shape_now.max_line_bytes()
    );
    let _ = (&first_line, &last_line);
    assert_eq!(display_lines, lines_expected, "显示行数应与文件一致");
    assert_eq!(chars, chars_expected, "字符数应一致");
    assert!(content_ok, "挂载后全文应与源文本一致");
    assert_eq!(lines, ropey::Rope::from_str(&text).lines_len(), "rope 行数一致");

    // 顶部稳态帧。
    let mut steady = Vec::new();
    for _ in 0..10 {
        steady.push(llp_frame(cx));
    }
    let (steady_med, steady_max, steady_min) = llp_stats(&steady);
    eprintln!(
        "LONGLINE_PROBE big_txt_steady mode={mode} frames=10 samples=[{}] med={steady_med:.2} \
         max={steady_max:.2} min={steady_min:.2}",
        llp_samples_fmt(&steady)
    );

    // 少量滚动帧：中/远跳（含大缺口）+ 逐帧观察（若分片补色/后台扫描挂帧会在此暴露）。
    let targets = [
        0usize,
        1000,
        50_000,
        200_000,
        400_000,
        lines.saturating_sub(200),
    ];
    let mut global_max = (String::from("none"), 0.0f64);
    for target in targets {
        let t = std::time::Instant::now();
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.scroll_to_line(target));
        });
        let _ = llp_frame(cx);
        let first_ms = llp_ms(t.elapsed());
        let mut frames = Vec::new();
        for _ in 0..4 {
            frames.push(llp_frame(cx));
        }
        let (fmed, fmax, _) = llp_stats(&frames);
        let (vtop, scroll_top, top_visible_present) = cx.update(|_window, cx| {
            let ed = host.read(cx).ed.clone();
            let ed_r = ed.read(cx);
            let vtop = ed_r.viewport_top_line();
            let scroll_top = ed_r.test_text_scroll_top();
            // 抽一行可见内容：仅确认非 panic/索引有效（返回行字节数 > 0）。
            let visible_len = ed_r.buffer_text().slice_line(vtop.min(ed_r.line_count().saturating_sub(1))).len();
            (vtop, scroll_top, visible_len)
        });
        for (i, v) in frames.iter().enumerate() {
            if *v > global_max.1 {
                global_max = (format!("scroll_{target}_{i}"), *v);
            }
        }
        if first_ms > global_max.1 {
            global_max = (format!("scroll_{target}_first"), first_ms);
        }
        eprintln!(
            "LONGLINE_PROBE big_txt_scroll mode={mode} target={target} first_ms={first_ms:.2} \
             frames=[{}] med={fmed:.2} max={fmax:.2} viewport_top={vtop} \
             scroll_top={scroll_top:?} visible_line_len={top_visible_present}",
            llp_samples_fmt(&frames)
        );
    }
    // 跳到底部。
    let t_bottom = std::time::Instant::now();
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_scroll_to_bottom());
    });
    let _ = llp_frame(cx);
    let bottom_ms = llp_ms(t_bottom.elapsed());
    let mut bottom_frames = Vec::new();
    for _ in 0..4 {
        bottom_frames.push(llp_frame(cx));
    }
    let (bf_med, bf_max, _) = llp_stats(&bottom_frames);
    let (bottom_top, bottom_scroll, bottom_line_count) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.viewport_top_line(),
            ed.test_text_scroll_top(),
            ed.line_count(),
        )
    });
    eprintln!(
        "LONGLINE_PROBE big_txt_bottom mode={mode} first_ms={bottom_ms:.2} frames=[{}] \
         med={bf_med:.2} max={bf_max:.2} viewport_top={bottom_top} \
         scroll_top={bottom_scroll:?} line_count={bottom_line_count}",
        llp_samples_fmt(&bottom_frames)
    );
    if bottom_ms > global_max.1 {
        global_max = (String::from("bottom_first"), bottom_ms);
    }
    if bf_max > global_max.1 {
        global_max = (String::from("bottom_steady"), bf_max);
    }
    eprintln!(
        "LONGLINE_PROBE stall_check scope=big_txt max_phase={} max_ms={:.2} \
         stall_gt100ms={}",
        global_max.0,
        global_max.1,
        global_max.1 > 100.0
    );
}
