    use super::*;

    // ---- Phase A：标准注释写回 / 页面插入·删除 / 提取（真夹具，照既有测试模式）----


    /// 三态注释写回 → 重开同一文件读回类型与几何一致（±1pt），页数不变。
    /// 效果断言（K37）：重开用的是**从磁盘重读**的新 bytes——读到注释即证明真的落盘。
    #[test]
    fn writeback_annotations_persist_and_read_back() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let path = temp_pdf_copy("annot");
        let bytes0 = std::fs::read(&path).expect("读夹具");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes0.clone()).expect("打开应成功");

        // 写回前：该页应无注释（读回为空）
        assert!(
            worker.annotations_for_page(doc_id, 0).expect("读回").is_empty(),
            "写回前第 0 页应无注释"
        );

        // 一条覆盖页中部大区域的 quad，三条不同类型注释叠在同一区域
        let (pw, ph) = dims[0];
        let quads = vec![QuadPt {
            x0: 60.0,
            y0: ph * 0.55,
            x1: pw - 60.0,
            y1: ph * 0.62,
        }];
        let items = vec![
            AnnotateItem { page_index: 0, kind: AnnotKind::Highlight, quads: quads.clone() },
            AnnotateItem { page_index: 0, kind: AnnotKind::Strikeout, quads: quads.clone() },
            AnnotateItem { page_index: 0, kind: AnnotKind::Underline, quads: quads.clone() },
        ];
        let added = worker.annotate(doc_id, items, path.clone()).expect("写回注释应成功");
        assert_eq!(added, 3, "应写入 3 条注释");
        worker.close(doc_id);

        // 渲染可见性（FPDF_RENDER_ANNOT 默认开启）：写回前 vs 重开后同区域像素出现差异
        // = 注释真的渲染出来了（不是只落了文件没显示）。
        let (wa, da, _) = PdfWorker::open_and_dims(bytes0).expect("原始打开");
        let rx = wa.request_render(da, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let before = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("收到渲染")
            .expect("渲染成功");
        wa.close(da);

        // 从磁盘重读字节 → 重开（效果断言）
        let (w2, d2, dims2) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("改后重读")).expect("重开改后文件");
        assert_eq!(dims2, dims, "写回注释不应改变页数与页尺寸");
        let rx2 = w2.request_render(d2, RenderRequest { page: 0, scale: 1.0 }, 0, 0);
        let after = rx2
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("收到渲染")
            .expect("渲染成功");
        assert_eq!((before.width, before.height), (after.width, after.height), "渲染尺寸应一致");
        // 全页像素 diff：注释带在 PDF 系（y-up）而位图是 y-down，按假定带采样容易翻转错位；
        // 直接比整页最稳——高亮/删除线/下划线横跨页宽，只要渲染出来了 diff 必然远超阈值。
        // PDF y-up 0.55ph..0.62ph 的注释带在 y-down 位图里对应 (1-0.62)ph..(1-0.55)ph，
        // 全页比较无需依赖该映射。
        let w = after.width as usize;
        let hgt = after.height as usize;
        let mut diff = 0u32;
        for y in 0..hgt {
            for x in 0..w {
                let o = (y * w + x) * 4;
                let d = (0..4)
                    .map(|c| (before.bgra[o + c] as i64 - after.bgra[o + c] as i64).abs())
                    .sum::<i64>();
                if d > 24 {
                    diff += 1;
                }
            }
        }
        assert!(
            diff > 200,
            "写回注释后整页渲染应出现可见差异（diff={diff} px）"
        );

        // 读回类型与几何
        let infos = w2.annotations_for_page(d2, 0).expect("读回注释");
        assert_eq!(infos.len(), 3, "应读回 3 条注释");
        let expect_kinds =
            [AnnotKind::Highlight, AnnotKind::Strikeout, AnnotKind::Underline];
        for (got, want) in infos.iter().zip(expect_kinds.iter()) {
            assert_eq!(&got.kind, want, "注释类型应一致");
            assert_eq!(got.quads.len(), 1, "每条注释应 1 个 quad");
            let (q, e) = (got.quads[0], quads[0]);
            for (a, b, msg) in [
                (q.x0, e.x0, "x0"),
                (q.y0, e.y0, "y0"),
                (q.x1, e.x1, "x1"),
                (q.y1, e.y1, "y1"),
            ] {
                assert!((a - b).abs() <= 1.0, "quad {msg} 应在容差内: {a} vs {b}");
            }
        }
        w2.close(d2);
        let _ = std::fs::remove_file(&path);
    }

    /// 插入空白页：末尾追加 + 中间插入，重开后页数/新页尺寸保持（落盘效果断言）。
    #[test]
    fn insert_blank_page_persists_dimensions() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let path = temp_pdf_copy("insert");
        let (worker, doc_id, dims) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("读夹具")).expect("打开应成功");
        let n = dims.len();
        assert!(n >= 2, "夹具应足量页");

        // 末尾追加一页 300x400
        let new_count = worker
            .insert_blank_page(doc_id, n, 300.0, 400.0, path.clone())
            .expect("末尾插入应成功");
        assert_eq!(new_count, n + 1, "追加后页数 +1");

        // 中间插入：at_index=1（成为第 2 页）
        let new_count2 = worker
            .insert_blank_page(doc_id, 1, 200.0, 220.0, path.clone())
            .expect("中间插入应成功");
        assert_eq!(new_count2, n + 2, "再插后页数 +1");
        worker.close(doc_id);

        // 从磁盘重读重开：页数与各插入页尺寸保持
        let (w2, d2, dims2) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("改后重读")).expect("重开改后文件");
        assert_eq!(dims2.len(), n + 2, "重开后页数保持");
        let mid = dims2[1];
        assert!(
            (mid.0 - 200.0).abs() < 0.5 && (mid.1 - 220.0).abs() < 0.5,
            "中间插入页尺寸应保持: {mid:?}"
        );
        let last = dims2[n + 1]; // 原 n 页 + 中插 1 页后，末尾是末尾追加的
        assert!(
            (last.0 - 300.0).abs() < 0.5 && (last.1 - 400.0).abs() < 0.5,
            "末尾追加页尺寸应保持: {last:?}"
        );
        w2.close(d2);
        let _ = std::fs::remove_file(&path);
    }

    /// 删除页面：页数 -1 且重开保持；越界/仅剩 1 页返回错误。
    #[test]
    fn delete_page_persists_and_guards_single_page() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let path = temp_pdf_copy("del");
        let (worker, doc_id, dims) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("读夹具")).expect("打开应成功");
        let n = dims.len();
        assert!(n >= 2, "夹具应足量页");

        let new_count = worker.delete_page(doc_id, 0, path.clone()).expect("删除首页应成功");
        assert_eq!(new_count, n - 1, "删除后页数 -1");
        worker.close(doc_id);

        let (w2, d2, dims2) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("改后重读")).expect("重开改后文件");
        assert_eq!(dims2.len(), n - 1, "重开后页数保持");
        // 越界删除 → Err
        assert!(
            w2.delete_page(d2, dims2.len() + 5, path.clone()).is_err(),
            "越界删除应报错"
        );
        w2.close(d2);

        // 单页文档：提取第 0 页成单页文件后删除 → Err「仅剩 1 页」
        let single = {
            let dir = std::env::temp_dir().join("vuick-pdf-tests");
            let _ = std::fs::create_dir_all(&dir);
            let p = dir.join(format!("single-{}.pdf", std::process::id()));
            let _ = std::fs::remove_file(&p);
            p
        };
        let (w3, d3, _) = PdfWorker::open_and_dims(std::fs::read(&path).expect("读夹具")).expect("打开");
        w3.extract_page_to(d3, 0, single.clone()).expect("提取单页");
        w3.close(d3);
        let (w4, d4, dims4) =
            PdfWorker::open_and_dims(std::fs::read(&single).expect("读单页")).expect("打开单页文档");
        assert_eq!(dims4.len(), 1, "提取产物应为单页");
        assert!(
            w4.delete_page(d4, 0, single.clone()).is_err(),
            "删除仅剩 1 页应报错"
        );
        w4.close(d4);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&single);
    }

    /// 提取单页成独立 PDF：产物页数 == 1，尺寸与原页一致（落盘效果断言）。
    #[test]
    fn extract_page_creates_single_page_document() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let path = temp_pdf_copy("extract");
        let out = {
            let dir = std::env::temp_dir().join("vuick-pdf-tests");
            let _ = std::fs::create_dir_all(&dir);
            let p = dir.join(format!("extracted-{}.pdf", std::process::id()));
            let _ = std::fs::remove_file(&p);
            p
        };
        let (worker, doc_id, dims) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("读夹具")).expect("打开应成功");
        let target = dims.len() / 2;
        worker
            .extract_page_to(doc_id, target, out.clone())
            .expect("提取应成功");
        worker.close(doc_id);

        let (w2, d2, dims2) =
            PdfWorker::open_and_dims(std::fs::read(&out).expect("读提取产物")).expect("打开提取文件");
        assert_eq!(dims2.len(), 1, "提取产物应为单页");
        let (ew, eh) = dims[target];
        assert!(
            (dims2[0].0 - ew).abs() < 0.5 && (dims2[0].1 - eh).abs() < 0.5,
            "提取页尺寸应与原页一致: {:?} vs ({ew},{eh})",
            dims2[0]
        );
        w2.close(d2);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&out);
    }

    /// 红测 Bug A（菜单「提取页面成功 toast」决策点真空）：`shell_pdf::menu::extract_page_action`
    /// 在 **`extract_page_to` 同步调用后立即**（不等后台完成）读 `last_modify_error` 决定
    /// 成败 toast（menu.rs:223-228）。而 `extract_page_to` 是异步：同步段先清错误
    /// （open.rs:1246 `self.last_modify_error = None`），真实写盘失败只在后台完成后才置错
    /// （open.rs:1258）→ 决策点恒读 None → 无论成败都弹「已提取页面」（成功 toast 恒假，
    /// 失败也先弹一条错误成功 toast，随后经 observe 再补失败提示）。
    /// 红测：构造一次**注定失败**的异步提取（输出路径父目录不存在 → worker 写盘必 Err），
    /// 断言「在菜单决策点（调用后立即读）必须已能观察到失败标记」——当前为 None = FAILED。
    #[gpui::test]
    async fn extract_doomed_write_error_is_not_visible_at_menu_decision_point(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        use std::time::Duration;
        use gpui::AppContext as _;

        let p = temp_pdf_copy("extract-red");
        let viewer = cx.update(|app| app.new(|cx| crate::pdf::PdfViewer::new(p.clone(), cx)));
        fn wait(
            cx: &mut gpui::TestAppContext,
            pred: &mut dyn FnMut(&mut gpui::TestAppContext) -> bool,
        ) -> bool {
            for _ in 0..800 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                if pred(cx) {
                    return true;
                }
            }
            false
        }
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).is_loaded())),
            "夹具应加载完成（进入异步写盘路径）"
        );

        // 注定失败：目标路径父目录不存在（worker 原子写盘必 Err）。
        let dir = std::env::temp_dir()
            .join("vuick-pdf-tests")
            .join(format!("no-such-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let doomed = dir.join("extracted.pdf");

        cx.update(|app| viewer.update(app, |v, cx| v.extract_page_to(0, doomed.clone(), cx)));
        // 菜单决策点：同步调用后**立即**（不 pump 后台）读 last_modify_error。
        let now = cx
            .update(|app| viewer.read(app).last_modify_error().map(|s| s.to_string()));
        assert!(
            now.is_some(),
            "菜单决策点必须能观察到注定失败的提取的错误标记；当前 None → 成功 toast 被无条件弹出（成功 toast 恒假）"
        );

        // 收尾证实：预检命中后错误标记**同步已置且持续可见**（不因后续 pump 被清除），
        // 与「决策点真空」（旧行为 None）相对照。注：预检短路使本 op 不再进后台写盘——
        // 异步写盘失败链（worker Err → last_modify_error → observe 补发）由既有
        // `last_modify_error`/`_pdf_sub` 机制覆盖，不在此红测范围内。
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).last_modify_error().is_some())),
            "预检命中后错误标记应持续可见（父目录不存在 → 同步置错）"
        );
        let _ = std::fs::remove_file(&p);
    }

    // ---- 待保存模型（P1）：内存页面操作不写盘 / 镜像恢复 / 保存后才落盘 ----

    /// 页面操作**待存**（worker 层）：内存级插入/删除只改 stores 内存工作副本、**磁盘文件
    /// 字节原样**；撤销恢复经 MemRestoreBytes 精确还原镜像；显式 save 才落盘且重开页数一致。
    /// 用真实 PDF 夹具 + 唯一 temp 副本（不污染 `target/pdf测试.pdf`）。
    #[test]
    fn mem_page_ops_do_not_touch_disk_until_save() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        let path = temp_pdf_copy("memop");
        let disk0 = std::fs::read(&path).expect("读夹具");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(disk0.clone()).expect("打开应成功");
        let n = dims.len();
        assert!(n >= 2, "夹具应足量页");

        // ① 内存插入：只回传新镜像，磁盘字节必须原样
        let r1 = worker
            .mem_insert_blank_page(doc_id, 1, 300.0, 400.0)
            .expect("内存插入应成功");
        assert_eq!(r1.count, n + 1, "内存插入后页数 +1");
        assert_eq!(
            std::fs::read(&path).expect("重读磁盘"),
            disk0,
            "内存插入后磁盘 bytes 必须不变（待保存）"
        );
        // stores 应同步为新镜像（后续操作/保存基于新内容）
        assert_eq!(worker.mem_bytes(doc_id), Some(r1.after.clone()), "stores 应同步新镜像");

        // ② 内存删除（回到 n 页）
        let r2 = worker.mem_delete_page(doc_id, 0).expect("内存删除应成功");
        assert_eq!(r2.count, n, "内存删除后页数复原");
        assert_eq!(
            std::fs::read(&path).expect("重读磁盘"),
            disk0,
            "内存删除后磁盘 bytes 必须不变（待保存）"
        );

        // ③ 撤销恢复：MemRestoreBytes 换成原始镜像 → stores 回滚 + 其后保存页数复原
        worker
            .mem_restore_bytes(doc_id, disk0.clone())
            .expect("恢复镜像应成功");
        assert_eq!(worker.mem_bytes(doc_id), Some(disk0.clone()), "恢复后 stores == 原始镜像");

        // ④ 显式 save → 磁盘变化、重开读回页数复原
        worker.save(doc_id, path.clone()).expect("保存应成功");
        let (w2, d2, dims2) =
            PdfWorker::open_and_dims(std::fs::read(&path).expect("保存后重读")).expect("重开改后文件");
        assert_eq!(dims2.len(), n, "恢复镜像后保存 → 重开页数复原（= 原始 n）");
        w2.close(d2);

        worker.close(doc_id);
        let _ = std::fs::remove_file(&path);
    }

    /// 待保存模型 viewer 层（真夹具，`#[gpui::test]`）：插入/删除页只内存级（磁盘 bytes
    /// 全程不变）、dirty 随操作置真；Ctrl+Z 撤销页操作后页数复原 + 清脏；注释只进内存；
    /// `save()` 才落盘（磁盘变化 + 重开读回注释 + 清 pending/dirty）。无窗口驱动（纯实体级）。
    #[gpui::test]
    async fn pending_viewer_page_ops_undo_save_real_fixture(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = test_util::lock().lock().unwrap();
        use gpui::AppContext as _;
        use std::time::Duration;

        let src = test_util::test_pdf_paths()[0].clone();
        let dir = std::env::temp_dir().join("vuick-pdf-tests");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join(format!("pending-op-{}.pdf", std::process::id()));
        let _ =         std::fs::remove_file(&p);
        test_util::copy_fixture_writable(&src, &p).expect("拷贝夹具");
        let disk0 = std::fs::read(&p).expect("读初始磁盘");

        let viewer = cx.update(|app| app.new(|cx| crate::pdf::PdfViewer::new(p.clone(), cx)));
        fn wait(
            cx: &mut gpui::TestAppContext,
            pred: &mut dyn FnMut(&mut gpui::TestAppContext) -> bool,
        ) -> bool {
            for _ in 0..800 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                if pred(cx) {
                    return true;
                }
            }
            false
        }
        let vid = viewer.clone();
        let loaded = wait(cx, &mut |cx| cx.update(|app| vid.read(app).is_loaded()));
        assert!(loaded, "应加载完成");

        let n0 = cx.update(|app| viewer.read(app).page_count());
        assert!(n0 >= 2, "夹具应足量页");

        // ① 插入页（内存级）：页数 +1、dirty、磁盘不变
        cx.update(|app| viewer.update(app, |v, cx| v.insert_blank_page_after(0, cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).page_count() == n0 + 1)),
            "插入后页数 +1"
        );
        assert!(cx.update(|app| viewer.read(app).is_dirty()), "插入后置脏");
        assert_eq!(
            std::fs::read(&p).expect("重读磁盘"),
            disk0,
            "插入页只进内存：磁盘 bytes 必须不变"
        );

        // ② Ctrl+Z 撤销插入：页数复原、清脏、磁盘仍不变
        cx.update(|app| viewer.update(app, |v, cx| v.undo_last(cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| {
                let v = vid.read(app);
                v.page_count() == n0 && !v.is_dirty()
            })),
            "撤销插入后页数复原且清脏"
        );
        assert_eq!(std::fs::read(&p).expect("重读磁盘"), disk0, "撤销后磁盘仍不变");

        // ③ 删除页（内存级）：页数 -1、dirty → 撤销复原
        cx.update(|app| viewer.update(app, |v, cx| v.delete_page(0, cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).page_count() == n0 - 1)),
            "删除后页数 -1"
        );
        assert!(cx.update(|app| viewer.read(app).is_dirty()), "删除后置脏");
        assert_eq!(std::fs::read(&p).expect("重读磁盘"), disk0, "删除页只进内存：磁盘不变");
        cx.update(|app| viewer.update(app, |v, cx| v.undo_last(cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| {
                let v = vid.read(app);
                v.page_count() == n0 && !v.is_dirty()
            })),
            "撤销删除后页数复原且清脏"
        );

        // ④ 注释只进内存（磁盘不变）→ save 才落盘（dirty/pending 清 + 重开读回）
        cx.update(|app| {
            viewer.update(app, |v, cx| {
                v.add_annotation(0, AnnotKind::Highlight, vec![[60.0, 300.0, 200.0, 330.0]], cx)
            })
        });
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).pending_annot_count() == 1)),
            "加注释后 pending=1"
        );
        assert_eq!(
            std::fs::read(&p).expect("重读磁盘"),
            disk0,
            "注释只进内存：磁盘 bytes 必须不变"
        );
        cx.update(|app| viewer.update(app, |v, cx| v.save(cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| {
                let v = vid.read(app);
                !v.is_dirty() && v.pending_annot_count() == 0
            })),
            "保存后清 pending 与 dirty"
        );
        // ⑤ save 后 live 文档应重载为「含已写注释」：叠加层虽清，基础文档必须带上已写
        // 注释，否则高亮在 save 后从视图中消失直到重开（评审 D1 回归：不重开也能读回）。
        // P1-17：annotations_for_page 已非阻塞（结果通道 + try_recv 轮询异步完成）。
        assert!(
            wait_pending_highlight_readback(cx, &viewer.clone()),
            "save 后 live 文档应含高亮（保存触发重载，注释不过期上图）"
        );
        let saved = std::fs::read(&p).expect("保存后重读");
        assert_ne!(saved, disk0, "保存后磁盘应变化（注释合并写盘）");
        let (w2, d2, _) = PdfWorker::open_and_dims(saved).expect("重开改后文件");
        let anns = w2.annotations_for_page(d2, 0).expect("读回注释");
        assert!(
            anns.iter().any(|a| a.kind == AnnotKind::Highlight),
            "保存后重开应读回 Highlight（效果断言）"
        );
        w2.close(d2);

        let _ = std::fs::remove_file(&p);
    }

    /// P1-18：`save_as` 另存为后 live 文档应重载为「含已写注释」的新文件副本（对齐 save 路径
    /// 的 read-back + `open_from_bytes`）——否则叠加层清掉后高亮从视图立即消失（worker 的
    /// `ReadAnnotations` 读 live `docs` 而非 `stores`/磁盘，不重载就永远读不到已写注释；save
    /// 同缺陷已修、save_as 漏同步）。效果断言：另存完成后 live 文档能异步读回 Highlight；
    /// 原文件保持原样、新路径落盘含注释。
    #[gpui::test]
    async fn save_as_reloads_live_doc_so_annotations_survive(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = test_util::lock().lock().unwrap();
        use gpui::AppContext as _;
        use std::time::Duration;

        let src = test_util::test_pdf_paths()[0].clone();
        let dir = std::env::temp_dir().join("vuick-pdf-tests");
        let _ = std::fs::create_dir_all(&dir);
        let pid = std::process::id();
        let p = dir.join(format!("save-as-src-{pid}.pdf"));
        let q = dir.join(format!("save-as-dst-{pid}.pdf"));
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&q);
        test_util::copy_fixture_writable(&src, &p).expect("拷贝夹具");
        let disk0 = std::fs::read(&p).expect("读初始磁盘");

        let viewer = cx.update(|app| app.new(|cx| crate::pdf::PdfViewer::new(p.clone(), cx)));
        fn wait(
            cx: &mut gpui::TestAppContext,
            pred: &mut dyn FnMut(&mut gpui::TestAppContext) -> bool,
        ) -> bool {
            for _ in 0..800 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                if pred(cx) {
                    return true;
                }
            }
            false
        }
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).is_loaded())),
            "应加载完成"
        );

        // 预置一条待存高亮注释
        cx.update(|app| {
            viewer.update(app, |v, cx| {
                v.add_annotation(0, AnnotKind::Highlight, vec![[60.0, 300.0, 200.0, 330.0]], cx)
            })
        });
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).pending_annot_count() == 1)),
            "加注释后 pending=1"
        );
        assert_eq!(
            std::fs::read(&p).expect("重读磁盘"),
            disk0,
            "注释只进内存：磁盘 bytes 必须不变"
        );

        // 另存为 → 成功后应清 pending/dirty 并重指新路径
        cx.update(|app| viewer.update(app, |v, cx| v.save_as(q.clone(), cx)));
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| {
                let v = vid.read(app);
                !v.is_dirty() && v.path == q
            })),
            "另存完成后应清 pending/dirty 并重指新路径"
        );

        // 效果断言：live 文档应重载为「含已写注释」的副本——异步读回 Highlight（P1-18；
        // P1-17 非阻塞 + try_recv 轮询异步完成）。
        assert!(
            wait_pending_highlight_readback(cx, &viewer.clone()),
            "另存后 live 文档应含高亮（保存触发重载，注释不过期上图）"
        );

        // 原文件保持原样；新路径落盘含注释（重开读回）
        assert_eq!(
            std::fs::read(&p).expect("重读原路径"),
            disk0,
            "另存为不得改动原文件"
        );
        let saved = std::fs::read(&q).expect("读另存产物");
        assert_ne!(saved, disk0, "另存产物理应变化（注释合并写盘）");
        let (w2, d2, _) = PdfWorker::open_and_dims(saved).expect("重开另存文件");
        let anns = w2.annotations_for_page(d2, 0).expect("读回注释");
        assert!(
            anns.iter().any(|a| a.kind == AnnotKind::Highlight),
            "重开另存文件应读回 Highlight（效果断言）"
        );
        w2.close(d2);

        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&q);
    }

    /// P1-17：`annotations_for_page` 非阻塞异步完成（K37 效果断言）——不再主线程同步
    /// `rx.recv()` 等 pdfium worker：调用**立即**返回结果通道（不阻塞），轮询 `try_recv`
    /// 最终异步取得正确结果（无注释页 = 空列表，读回管线真完成）。
    /// 「save/save_as 后轮询已写注释高亮」的完整异步路径由 `wait_pending_highlight_readback`
    /// 覆盖（见 save / P1-18 测试）。
    #[gpui::test]
    async fn annotations_for_page_is_nonblocking_and_completes(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = test_util::lock().lock().unwrap();
        use gpui::AppContext as _;
        use std::time::Duration;

        let src = test_util::test_pdf_paths()[0].clone();
        let viewer: gpui::Entity<crate::pdf::PdfViewer> =
            cx.update(|app| app.new(|cx| crate::pdf::PdfViewer::new(src, cx)));
        fn wait(
            cx: &mut gpui::TestAppContext,
            pred: &mut dyn FnMut(&mut gpui::TestAppContext) -> bool,
        ) -> bool {
            for _ in 0..800 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                if pred(cx) {
                    return true;
                }
            }
            false
        }
        let vid = viewer.clone();
        assert!(
            wait(cx, &mut |cx| cx.update(|app| vid.read(app).is_loaded())),
            "应加载完成"
        );

        // 调用立即返回 Some(结果通道)——不在调用线程同步等 worker（P1-17）
        let rx = cx
            .update(|app| viewer.update(app, |v, cx| v.annotations_for_page(0, cx)))
            .expect("已加载文档应返回结果通道");
        // 轮询直到异步读回完成（worker 后台处理；无注释页 = Ok(Some([]))）
        let mut completed = false;
        for _ in 0..800 {
            match rx.try_recv() {
                Ok(res) => {
                    assert!(res.is_some(), "worker 读回应成功（无注释页为空列表）");
                    completed = true;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    cx.executor().advance_clock(Duration::from_millis(16));
                    cx.run_until_parked();
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        assert!(
            completed,
            "异步读回应最终完成（K37 效果断言：后台真执行、结果真到达）"
        );
    }

    /// 图片盒懒提取（worker 层）：真实夹具前若干页抽取页图片盒——几何夹在页内、
    /// 自然尺寸为正、盒正宽高、带所属页号；取到第一张图后按**自然分辨率**取
    /// `ImagePixels`（紧凑 `w*h*4` 且非全零/全透明）。夹具无 raster 图片 → SKIP 提示
    /// （pdf测试.pdf 为文本型配置表/扫描件，图片对象并非必然存在）。
    #[test]
    fn extracts_page_images_and_pixels_from_real_pdf() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        use std::time::Duration;
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let mut found: Option<PdfImageBox> = None;
        let mut image_pages = 0usize;
        for page in 0..20.min(dims.len()) {
            let rx = worker.page_images(doc_id, page);
            let boxes = rx
                .recv_timeout(Duration::from_secs(30))
                .expect("应收到图片盒结果")
                .expect("页应存在");
            if boxes.is_empty() {
                continue;
            }
            image_pages += 1;
            let (pw, ph) = dims[page];
            for b in &boxes {
                assert!(
                    b.x0 >= 0.0 && b.x1 <= pw && b.y0 >= 0.0 && b.y1 <= ph,
                    "图片盒应夹在页内（{pw}×{ph}pt）：第 {page} 页 {b:?}"
                );
                assert!(
                    b.x1 > b.x0 && b.y1 > b.y0,
                    "盒应正宽高：第 {page} 页 {b:?}"
                );
                assert!(b.natural_w > 0 && b.natural_h > 0, "自然尺寸应为正: {b:?}");
                assert_eq!(b.page_index, page, "盒应带所属页号");
            }
            if found.is_none() {
                found = boxes.first().copied();
            }
        }
        let Some(b) = found else {
            eprintln!(
                "SKIP 图片盒: pdf测试.pdf 前 {} 页无 raster Image 对象（文本型夹具不含图片，复制图片无法该夹具端到端；共有图页数={image_pages}）",
                20.min(dims.len())
            );
            worker.close(doc_id);
            return;
        };
        eprintln!(
            "[IMAGE-BOX] 找到图片 p{} obj{} 盒 [{:.1},{:.1} {:.1},{:.1}]pt 自然 {}×{}px",
            b.page_index, b.obj_index, b.x0, b.y0, b.x1, b.y1, b.natural_w, b.natural_h
        );
        let rx = worker.image_pixels(doc_id, b.page_index, b.obj_index, b.natural_w, b.natural_h);
        let pix = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("应收到像素结果")
            .expect("按自然分辨率取像应成功");
        assert_eq!(
            pix.bgra.len(),
            (pix.width as usize) * (pix.height as usize) * 4,
            "紧凑 BGRA 应为纯 w*h*4（无 stride）"
        );
        assert!(
            pix.width > 0 && pix.height > 0,
            "像素尺寸应为正: {}×{}",
            pix.width,
            pix.height
        );
        let opaque_or_ink = pix.bgra.chunks_exact(4).any(|px| {
            px[0] != 0 || px[1] != 0 || px[2] != 0 || px[3] != 0
        });
        assert!(opaque_or_ink, "图片像素不应全空（编码失败会产出零缓冲）");
        eprintln!(
            "[IMAGE-PIX] p{} obj{} → {}×{}px, bgra {}B",
            b.page_index,
            b.obj_index,
            pix.width,
            pix.height,
            pix.bgra.len()
        );
        worker.close(doc_id);
    }
