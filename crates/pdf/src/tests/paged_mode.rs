    use super::*;

    /// 图片命中 + 左键单击交互（gpui 端到端）：真实夹具内有图片页上——正中点命中
    /// `image_at_window_pos` 且 `image_pos` 可定位；左键单击图 → `selected_image` 置位 +
    /// 文本选区互斥清空（预置一条选区）；再点页内空白 → `selected_image` 清除 + 选区
    /// 逻辑不受影响。夹具无图 → SKIP。
    #[gpui::test]
    async fn image_click_selects_and_clears(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{
            AppContext as _, Entity, InteractiveElement as _, IntoElement, MouseButton,
            ParentElement as _, Render, Styled as _,
        };
        use std::cell::RefCell;
        use std::rc::Rc;

        struct ImageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for ImageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div()
                    .id("image-pane")
                    .w(gpui::px(1200.))
                    .h_full()
                    .child(self.pdf.clone())
            }
        }

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            ImageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let mut loaded = false;
        for _ in 0..200 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .map(|pv| pv.read(cx).is_loaded())
                    .unwrap_or(false)
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "PdfViewer 应加载完成");

        // 同步读入前若干页图片盒，找第一张可定位的图
        let mut target: Option<(usize, usize)> = None;
        cx.update(|_w, cx| {
            let pdf = holder.borrow().as_ref().unwrap().clone();
            for page in 0..20usize {
                pdf.update(cx, |v, _| {
                    v.load_images_for_test(page);
                });
                let pv = pdf.read(cx);
                let Some(boxes) = pv.image_pages.get(&page) else {
                    continue;
                };
                if let Some(b) = boxes.first().filter(|b| b.x1 - b.x0 > 10.0 && b.y1 - b.y0 > 10.0)
                {
                    // 过滤掉「紧贴页边 / 极小」的噪声盒（真正可点的大图才有意义）
                    target = Some((page, b.obj_index));
                    break;
                }
            }
        });
        let Some((page, obj)) = target else {
            eprintln!("SKIP 图片命中: pdf测试.pdf 前 20 页无可定位大图（文本型夹具无图）");
            return;
        };
        // 先滚到该页（image_pos 是窗口坐标，图不在视口内则收不到派发）
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().clone().update(cx, |v, cx| {
                v.scroll_to_page(page);
                cx.notify();
            });
        });
        for _ in 0..6 {
            cx.run_until_parked();
        }
        let center = cx
            .update(|window, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .image_pos(window, page, obj)
            })
            .expect("滚到该页后应可定位图中心");
        eprintln!(
            "[IMAGE-CLICK] 目标图 p{page} obj{obj} 命中点 ({:.0},{:.0})px",
            center.x.as_f32(),
            center.y.as_f32()
        );

        let hit = cx.update(|window, cx| {
            let pv = holder.borrow().as_ref().unwrap().clone();
            pv.read(cx).image_at_window_pos(window, center)
        });
        assert_eq!(hit, Some((page, obj)), "图中心应命中该图 (p{page} obj{obj})");

        // 预置一条文本选区（模拟「已有文本选中」），验证左键点图互斥清除
        cx.update(|window, cx| {
            let pdf = holder.borrow().as_ref().unwrap().clone();
            pdf.update(cx, |v, cx| {
                v.open_selection_card_for_test((page, 0), (page, 1), window, cx);
            });
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let had_sel = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).sel_anchor.is_some()
        });
        assert!(had_sel, "预置文本选区应存在（互斥前提）");

        // 左键单击图中心 → 选中该图 + 文本选区被清
        let mods = gpui::Modifiers::default();
        cx.simulate_mouse_move(center, MouseButton::Left, mods);
        cx.simulate_mouse_down(center, MouseButton::Left, mods);
        cx.simulate_mouse_up(center, MouseButton::Left, mods);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (sel_img, sel_clear) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.selected_image, v.sel_anchor.is_none())
        });
        assert_eq!(sel_img, Some((page, obj)), "点图应选中该图");
        assert!(sel_clear, "点图应互斥清除文本选区");

        // 点页内空白（左上角页边距区域）→ 清除图片选中
        let blank = gpui::point(gpui::px(30.), gpui::px(30.));
        cx.simulate_mouse_move(blank, MouseButton::Left, mods);
        cx.simulate_mouse_down(blank, MouseButton::Left, mods);
        cx.simulate_mouse_up(blank, MouseButton::Left, mods);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let sel_img2 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).selected_image);
        assert_eq!(sel_img2, None, "点空白应清除图片选中");
    }

    // ---- A/B 线：分页慢加载根治（2026-11-20，真 pdfium + 真夹具）----
    // 共用装配：`target/pdf测试2.pdf`（259 页 A4），窗口 1500×900（cell_w = min(1460, 636.4)
    // = 636.4）；sf=2 测试平台。夹具缺失 → SKIP 常规交付。


    /// 装配 + 等加载完成 + 停稳到调度清空（封面/瓦片在途空、非快速态、泵停）。
    fn paged_settle(
        cx: &mut gpui::VisualTestContext,
        holder: &std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::pdf::PdfViewer>>>,
        >,
    ) {
        use std::time::Duration;
        for _ in 0..600 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_cover.is_empty() && v.pending_tiles.is_empty(),
                    !v.prev_fast && !v.tile_pump_running,
                )
            });
            if st == (true, true) {
                return;
            }
        }
        panic!("状态应沉降（封面/瓦片在途应清空）");
    }

    /// T1（A 线红绿）：分页 Facing 模式深跳页 200 → 停稳后**目标页有底图链 + 封面在槽**，
    /// 且静置期「加载中」计数零增长。
    ///
    /// 修复前（A 线未落）：`ensure_window` 按连续 `keep_window` ±MARGIN 选窗，竖排页 + 宽视口
    /// 下分页可见页漂出连续窗 → 页 200 的 cover/缩略/走廊**全部不被请求** → 停稳后页 200 仍
    /// 无任何底图、每静置帧都重绘「加载中」占位（计数不断增长）——headless 真 worker 路径可证。
    #[gpui::test]
    async fn paged_deep_jump_settles_without_placeholder(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = pdf_path_of();
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count());
        assert!(n >= 220, "夹具应 ≥220 页（深跳需远离首屏），实际 {n}");
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        // 切分页模式（Facing）并停稳（分页快照装配 + 首屏分页调度收敛）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        // 几何锚（K177 演算，Facing cols=2、窗口 1500×900、pdf测试2.pdf A4 AR=w/h≈0.7071）：
        // **自适应宽度**（fit-width，默认）：content_w = 1500−2×20 = 1460、
        // cap_w = (1460−PAGED_GAP_X=1)/2 = 729.5 → cell_w = cap_w = 729.5
        // （spread = 2×729.5+1 = 1460 恰满内容宽）。回退 contain-fit 为 min(729.5, 636.4)。
        let (cw, sf) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.page_cell_width(200), _w.scale_factor())
        });
        assert!(
            (cw - 729.5).abs() <= 0.5,
            "分页卡宽 page_cell_width(200)≈729.5±0.5（实际 {cw}，sf={sf}）"
        );
        // 深跳页 200 → 停稳。
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.scroll_to_page(page);
                    cx.notify();
                });
            });
        };
        jump(&mut *cx, 200);
        paged_settle(cx, &holder);
        // 主判据：停稳后目标页 200 已有底图链 + 满密度封面（A 线：调度窗含深页 → 封面被请求）。
        let (cover_ok, base_ok, hits) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let s = &v.slots[200];
            (
                s.cover.is_some(),
                s.cover.is_some()
                    || s.prev_cover.is_some()
                    || s.prefetch_cover.is_some()
                    || s.mid.is_some()
                    || s.thumb.is_some(),
                v.obs.loading_placeholder_hits.get(),
            )
        });
        assert!(base_ok, "页 200 停稳后底图链应非空（A 线修复点）");
        assert!(cover_ok, "页 200 停稳后满密度封面应在槽");
        // 静置零增长：停稳后再推 5 帧，「加载中」计数不增长（与既有 `thumb_backdrop_...`
        // 的「静置零增长」口径一致；跳转期的瞬态占位是 worker 未回首帧的合法最小值，
        // 故以停稳后为基线）。
        let read_hits = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .obs.loading_placeholder_hits
                    .get()
            })
        };
        let h0 = read_hits(cx);
        for _ in 0..5 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let h1 = read_hits(cx);
        eprintln!(
            "[PAGED-T1] cw={cw:.2} sf={sf} cover_ok={cover_ok} base_ok={base_ok} hits {hits}({h0}->{h1})"
        );
        assert!(
            h1 == h0,
            "停稳后「加载中」计数应零增长：{h0}->{h1}"
        );
    }

    /// **D2（2026-12-01 用户反馈 1）渲染层连线红测「占位随重着色」**：Facing 深跳远页停稳后，
    /// 把目标页底图源全部清空（`cover/prev_cover/prefetch_cover/mid/thumb/zoom_base` —— 模拟
    /// 就绪内容到达前的**新进页**）再刷新帧 → 渲染层必然走占位分支（`loading_placeholder_hits`
    /// 增 ≥1），断言产线渲染**实际使用**的占位底色 = `placeholder_paper_bg`：`set_recolor(Night)`
    /// → `#202020`（重着色纸色，深档与就绪内容零亮度跳变）；随后 `set_recolor(None)` → 清底
    /// 再刷新 → 白纸（Folio 一致）。判别/先红后绿：把 `placeholder_paper_bg` 锁回恒白
    /// `PDF_PAPER_BG_LIGHT` → Night 段红（K153/K173：断言渲染层观测 `obs.last_placeholder_paper`、
    /// 非镜像 getter；撤「占位随重着色」= 红）。
    #[gpui::test]
    async fn paged_placeholder_bg_follows_recolor_night_then_white(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = pdf_path_of();
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        // 夹具页数自适应（本机 target/pdf测试2.pdf 87 页、深档假设 259 页——按 page_count 取
        // 冷页，两尺寸通用，K194）。
        let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count());
        assert!(n >= 40, "测试文档应足够深跳，实际 {n} 页");
        // 先定重着色档（Night）再进 Facing：占位色随视图 `self.recolor` 直接消费（同步生效，
        // 不依赖 worker 回传）。占位底色 = 重着色纸色（与就绪内容零亮度跳变）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
                v.set_recolor(
                    Some(crate::recolor::RecolorParams {
                        bg: [0x20, 0x20, 0x20],
                        ink: Some([0xD8, 0xD8, 0xD8]),
                    }),
                    vcx,
                );
            });
        });
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, vcx);
            });
        });
        paged_settle(cx, &holder);

        // 观测量：最近一帧任一占位分支实际使用的占位底色（None = 从未渲染过占位）。
        let read_ph = |cx: &mut gpui::VisualTestContext| -> Option<gpui::Hsla> {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .obs
                    .last_placeholder_paper
                    .get()
            })
        };
        let read_hits = |cx: &mut gpui::VisualTestContext| -> u64 {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .obs
                    .loading_placeholder_hits
                    .get()
            })
        };
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
                    v.scroll_to_page(page);
                    vcx.notify();
                });
            });
        };
        // 清空指定页槽的全部底图源（模拟「就绪内容尚未到达」的新进页 → 必然走占位分支）。
        let clear_bases = |holder: &Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>>,
                           cx: &mut gpui::VisualTestContext,
                           pages: std::ops::Range<usize>| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                    for p in pages {
                        if let Some(s) = v.slots.get_mut(p) {
                            s.cover = None;
                            s.prev_cover = None;
                            s.prefetch_cover = None;
                            s.mid = None;
                            s.thumb = None;
                            s.zoom_base.clear();
                        }
                    }
                });
            });
        };
        // 刷新若干帧，直到占位分支命中 ≥1（清底 + notify → 下一帧必走占位）。
        let refresh_until_ph_hit = |holder: &Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>>,
                                    cx: &mut gpui::VisualTestContext,
                                    target: u64| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |_v, vcx| vcx.notify());
            });
            let mut latched = 0u64;
            for _ in 0..120 {
                let _ = cx.refresh();
                cx.run_until_parked();
                latched = cx.update(|_w, cx| {
                    holder
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .obs
                        .loading_placeholder_hits
                        .get()
                });
                if latched >= target {
                    break;
                }
            }
            latched
        };

        // 深跳冷页（末页带）→ 停稳（目标页已就绪内容/瓦片）。
        let last = n.saturating_sub(2);
        jump(&mut *cx, last);
        paged_settle(cx, &holder);
        // 清空冷页底图源 + 刷新 → 占位分支必命中，渲染层底色必须 = Night 纸色。
        let h_pre = read_hits(cx);
        clear_bases(&holder, &mut *cx, last..n.min(last + 4));
        let hits_night = refresh_until_ph_hit(&holder, &mut *cx, h_pre + 1);
        assert!(hits_night > h_pre, "清底后布局占位分支应命中（新进页占位渲染）");
        assert_eq!(
            read_ph(cx),
            Some(<gpui::Hsla>::from(gpui::rgb(0x202020))),
            "Night 重着色下渲染层占位底色必须 = 重着色纸色 #202020（撤重着色跳变 = 红）"
        );
        // 关重着色 → 再清冷页底图源 + 刷新 → 占位底色回落白纸（Folio 一致）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
                v.set_recolor(None, vcx);
            });
        });
        paged_settle(cx, &holder);
        let h2 = read_hits(cx);
        clear_bases(&holder, &mut *cx, last..n.min(last + 4));
        let hits_white = refresh_until_ph_hit(&holder, &mut *cx, h2 + 1);
        assert!(hits_white > h2, "关重着色后清底仍应命占位分支");
        assert_eq!(
            read_ph(cx),
            Some(<gpui::Hsla>::from(gpui::white())),
            "无重着色下渲染层占位底色必须 = 白纸（Folio 一致）"
        );
    }

    /// T2（B 线红绿）：分页 Facing 模式停稳在页 200 后，封面密度 = 分页卡宽口径
    /// `cover_scale(dims[200], page_cell_width(200), sf)`（不再按连续 page_width ~2.1× 过采样）。
    /// 演算：zoom_c=(636.4/840).max(1)=1、cap=min(1.5×1×2,16)=3.0、
    /// raw=636.4×2/595.28≈2.138、cover=min(2.138, 4.0)=2.138。（cell_w 636.4 与 Single 同值，
    /// 密度只依赖卡宽不依赖列数，锚保持。）
    #[gpui::test]
    async fn paged_cover_density_follows_cell_width(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = pdf_path_of();
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(200);
                cx.notify();
            });
        });
        paged_settle(cx, &holder);
        let (cw, got, expected, cover_ok) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sf = _w.scale_factor();
            let cw = v.page_cell_width(200);
            let expected = crate::pdf::layout::cover_scale(v.dims[200], cw, sf);
            (cw, v.slots[200].cover_scale, expected, v.slots[200].cover.is_some())
        });
        eprintln!("[PAGED-T2] cw={cw:.2} cover_scale={got:.4} expected={expected:.4} cover_ok={cover_ok}");
        assert!(
            (got - expected).abs() <= 1e-4,
            "封面密度应走分页卡宽口径：cover_scale={got:.4} expected={expected:.4}"
        );
        assert!(cover_ok, "页 200 封面应在槽");
    }

    /// T3：切 Facing 跳页 40 → 行 20 = 页 40/41 并排，断言两页底图链非空 + 静置零增长
    /// （密度/深跳驻留断言由 T1/T2 收口，本测试只守「Facing 行并排两页的调度」）。
    #[gpui::test]
    async fn paged_zooms_and_facing_keep_base_and_density(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = pdf_path_of();
        assert!(pdf_path.exists(), "测试 PDF 应存在");

        struct PageProbe {
            pdf: Entity<crate::pdf::PdfViewer>,
        }
        impl Render for PageProbe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                gpui::div().size_full().child(self.pdf.clone())
            }
        }

        let holder: Rc<RefCell<Option<Entity<crate::pdf::PdfViewer>>>> = Rc::default();
        let (_root, cx) = cx.add_window_view(|_window, cx| {
            let pdf = cx.new(|cx| crate::pdf::PdfViewer::new(pdf_path.clone(), cx));
            *holder.borrow_mut() = Some(pdf.clone());
            PageProbe { pdf }
        });
        cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(900.)));
        let mut loaded = false;
        for _ in 0..400 {
            cx.run_until_parked();
            loaded = cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().read(cx).is_loaded()
            });
            if loaded {
                break;
            }
        }
        assert!(loaded, "应加载完成");
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let set_mode = |cx: &mut gpui::VisualTestContext, mode: crate::pdf::view::PageMode| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_page_mode(mode, cx);
                });
            });
        };
        let jump = |cx: &mut gpui::VisualTestContext, page: usize| {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.scroll_to_page(page);
                    cx.notify();
                });
            });
        };
        let read_hits = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .obs.loading_placeholder_hits
                    .get()
            })
        };
        set_mode(&mut *cx, crate::pdf::view::PageMode::Facing);
        paged_settle(cx, &holder);
        // Facing：行 20 = 页 40/41 并排，断言两页底图链非空 + 静置零增长（无占位）。
        set_mode(&mut *cx, crate::pdf::view::PageMode::Facing);
        paged_settle(cx, &holder);
        jump(&mut *cx, 40);
        paged_settle(cx, &holder);
        let (b40, b41) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let base = |p: usize| {
                let s = &v.slots[p];
                s.cover.is_some()
                    || s.prev_cover.is_some()
                    || s.prefetch_cover.is_some()
                    || s.mid.is_some()
                    || s.thumb.is_some()
            };
            (base(40), base(41))
        });
        let h0 = read_hits(cx);
        for _ in 0..5 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
        }
        let h1 = read_hits(cx);
        eprintln!("[PAGED-T3-facing] base40={b40} base41={b41} hits {h0}->{h1}");
        assert!(b40, "Facing 页 40 底图链应非空");
        assert!(b41, "Facing 页 41 底图链应非空");
        assert!(h1 == h0, "Facing：停稳后计数应零增长 {h0}->{h1}");
    }

    // ---- 模式切换对齐复现（2026-11-20 诊断红测，K177 几何推导）----
    // 锚点与 A/B 线共用：target/pdf测试2.pdf（259 页 A4，AR=w/h≈0.7071），窗口 1500×900、
    // sf=2、zoom=1。用户真机：同一阅读位置，连续显示第 10/28 页，切 Facing 显示 39|40/109|110
    // （页号 ≈4× 跳变）且内容整体偏上。本组锁定「连续 → Facing 切模式不重锚 scroll」机制。
    //
    // 几何（K177 演算，1500×900、A4、zoom=1）：
    //   连续：page_width = (1500−2×20)×1 = 1460；页高 disp = 1460/0.7071 ≈ 2064.9；
    //     page_tops[9] = 16 + 9×(2064.9+14) ≈ 18725.8（第 10 页顶对齐视口顶）。
    //   Facing：content_w = 1460、cap_w = (1460−PAGED_GAP_X=1)/2 = 729.5、fit_w = 900×0.7071
    //     → cell_w=636.4、cell_h=900、row_top[r] = 20 + r×(900+PAGED_GAP_Y=6) = 20+906r；
    //     行 4 = 页 9|10（含第 10 页）。
    //   关键判据：set_page_mode 只翻状态（open.rs:823-832 不动 scroll offset）→ 切模式后
    //     scroll_y 像素保持。若正确语义是「页对应」，应把连续「当前页 10」换算成 Facing
    //     行 4 顶（row_top[4]=20+4×906=3644）→ 仍见第 10 页；实况 scroll_y≈18725.8 未换算，
    //     落到行 20（row_top[20]=18140，页 41|42）→ 页号 ≈41/10≈4.1× 跳变（用户所见「对不上」）。
    //     页高比 disp/(row/2) ≈ 2064.9/456 ≈ 4.5 → 「≈4×」主要来自几何：分页每行两页按视口高
    //     适配（高 900），连续单页按视口宽适配（高 ≈2064.9），同一像素位覆盖的内容跨度相差
    //     ≈4.5×；但「切模式后保持的是像素不是页」这一选择本身是换算 bug——用户期望页对应。
    // T-A：连续第 10 页顶对齐视口顶 → 切 Facing → current_page() 应仍 ≈10（±2），实况 41 → 红。
    #[gpui::test]
    async fn mode_switch_continuous_to_facing_preserves_visible_page(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        // 连续：滚动到第 10 页（index 9）顶对齐视口顶（scroll_to_page 连续口径 = -page_tops[9]）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(9);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 40);
        let (_sy0, cont_page, cont_disp_h) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y);
            let p = v.current_page().map(|(p, _)| p).unwrap_or(0);
            let dh = v
                .page_tops
                .get(1)
                .zip(v.page_tops.first())
                .map(|(t1, t0)| t1 - t0 - config::pdf::PAGE_GAP)
                .unwrap_or(0.0);
            (sy, p, dh)
        });
        assert_eq!(cont_page, 10, "前提：连续模式应显示第 10 页，实况 {cont_page}");
        assert!(
            cont_disp_h > 500.0,
            "前提：连续页高应显著（实况 {cont_disp_h:.1}px）"
        );
        // 切换 Facing（真实路径 = shell status_bar.rs:590 的 set_page_mode，不重锚 scroll）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        // 读 Facing 实况 + 页对应期望（行 4 = 页 9|10）。
        let (facing_page, ..) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let (r0, _) = l.first_visible_row(-sy, vh.max(1.0)).expect("应有首可见行");
            (
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                sy,
                vh,
                r0,
                l.row_top[r0],
                l.row_top[1] - l.row_top[0],
                l.row_page_start[4] + 1,
            )
        });
        assert!(
            (facing_page as i64 - 10).abs() <= 2,
            "连续→Facing 应保持「当前页」：连续第 10 页 → Facing 首可见页应 ≈10（=行 4/页 9|10），实况 {facing_page}（页 41|42 ≈{:.1}× 跳变；scroll_y 未按分页布局换算，纯像素保留）",
            facing_page as f32 / 10.0
        );
    }

    // T-B：连续 → Facing 后「首可见行顶部与视口顶对齐」（无偏上）。期望 = 页对应 + 行顶对齐：
    // 首可见行 = 行 4（含第 10 页）、sy1 恰好 = row_top[4]（视口顶贴行顶，无半行裁切）。
    // 实况：sy1 仍为连续 scroll_y0 ≈18725.8 → 首可见行 r0=20，视口顶落在行 20 内
    //   +465.8px 处（行顶已在视口上缘之上）→ 内容整体偏上/半行裁切（用户「偏上」观测）。
    #[gpui::test]
    async fn facing_switch_content_aligned_to_row_top(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(9);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 40);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        let (sy1, r0, row_top_r0, r0_expect, _row4_top) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            let (r0, _) = l.first_visible_row(-sy, vh.max(1.0)).expect("应有首可见行");
            (
                sy,
                r0,
                l.row_top[r0],
                9 / l.cols,
                l.row_top[9 / l.cols],
            )
        });
        let delta = (sy1 - row_top_r0).abs();
        assert_eq!(
            r0, r0_expect,
            "Facing 首可见行应为第 10 页所在行（page/cols = 9/2 = 行 4），实况行 {r0}"
        );
        assert!(
            delta <= 1.0,
            "Facing 首可见行顶部应与视口顶对齐（无偏上）：delta=视口顶−行顶={delta:.1}px（实况 sy1={sy1:.1} 未按行界重锚，行顶已在视口上缘之上，内容整体偏上）"
        );
    }

    // ---- Facing 缩放清晰（设备量化 + 横滚补偿 + 高倍瓦片供给稳定）判别式三连（2026-12-01，K173 先红后绿）----

    /// T-F1 判别式（Facing 缩放文字清晰，根因 A）：Facing 页卡显示宽须经**设备像素网格量化**
    /// （与连续 `page_width()` 同款）——`paged_display_rect(page).w × sf` 恒整数，且位图宽
    /// （`page_bitmap_size` = ceil）== 显示设备宽（round）逐纹素 1:1（零下采样）。
    /// 撤量化（`paged_rect_from_layout` 改回 `cw=r.w·z`）→ 含 <0.5 设备分数档出现「位图宽 =
    /// ceil > 显示宽 = round」的 1px 下采样 → 红（随缩放各档不同 fraction 清晰↔模糊周期交替，
    /// 即用户反馈 2 与连续 mod-4 同因、Facing 漏修）。
    /// K177 真实几何：`dev_w = page_card_display_w·sf` 断言整数、`bmp_w == dev_w.round()`；
    /// K190 参数化多 zoom 档（含一个构造 <0.5 分数的档保判别力）；K185 真实宿主（真实 viewer +
    /// Facing 布局快照）。判别式：撤本修复（cw 不量化）→ `zoom=zi` 档 `dev_w` 分数 0.25 → 红。
    #[gpui::test]
    async fn facing_device_quantized_card_width_ones_one(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        zoom_wait_frames(cx, 12);
        // 读 fit（zoom=1）卡宽与 sf（K177：dev1 = cell_w·sf）。
        let (cw0, sf) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let r = v.paged_display_rect(0).expect("页 0 应有显示矩形");
            (r.w, _w.scale_factor())
        });
        assert!(cw0 > 50.0, "前置：应有真实 Facing 卡宽，实际 {cw0}");
        // 构造一个「未量化必落 0.25 设备分数」的 zoom 档（dev1·zi = floor(dev1)+0.25，K177
        // 演算：分数 <0.5 → 撤量化时显示宽 round < 位图宽 ceil → 1px 下采样），保证判别力；
        // 其余为自然 1.12^k / 常用档。
        let dev1 = cw0 * sf;
        let zi = ((dev1.floor() + 0.25) / dev1).clamp(0.5, 8.0);
        let mut zooms: Vec<f32> = vec![1.0, 1.12, 1.25, 1.4, 1.6, 2.0, 2.5, 3.0, 4.0];
        zooms.push(zi);
        for z in zooms {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_zoom_abs(z, cx);
                });
            });
            zoom_wait_frames(cx, 3);
            let (dev_w, bmp_w, disp_w) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sf = _w.scale_factor();
                let r = v.paged_display_rect(0).expect("页 0 应有显示矩形");
                let card_w = r.w;
                let dim = v.dims[0];
                let scale = crate::pdf::layout::render_scale(card_w, sf, dim.0);
                let bmp = crate::pdf::layout::page_bitmap_size(dim, scale);
                (card_w * sf, bmp.0 as f32, card_w)
            });
            let dev_round = dev_w.round();
            assert!(
                (dev_w - dev_round).abs() <= 1e-3,
                "[T-F1] zoom={z} Facing card_w·sf={dev_w:.3} 应落在设备像素网格（未量化 → 0/1px 下采样糊因）"
            );
            assert!(
                (bmp_w - dev_round).abs() <= 1e-3,
                "[T-F1] zoom={z} 位图宽 {bmp_w:.1} 应 == 显示设备宽 {dev_round:.1}（1:1 无下采样；显示宽 {disp_w:.2}）"
            );
        }
    }

    /// T-F2 判别式（Facing 横向滚动补偿，根因 B）：Facing 横向溢出（高倍 spread>视口）时
    /// `page_visible_rect` 的可见切片必须按 `−scroll.offset().x` 偏移（对准真实屏显切片，
    /// 对齐连续分支）；否则派发/组齐/S5 对账全按 x=0 切片、与屏显切片错开（>500% 闪烁）。
    /// K177 独立真几何：`off_x=−offset.x`、`card_left=paged_display_rect.x`，切片左缘
    /// `vx0=(off_x−card_left).clamp(0,card_w)`。判别式：撤补偿 → 切片恒从 0 → 红。
    #[gpui::test]
    async fn facing_visible_rect_compensates_horizontal_scroll(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                v.set_zoom_abs(2.5, cx); // 高倍横向溢出（spread>视口）
            });
        });
        zoom_wait_frames(cx, 10);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(50.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 6);
        // 前置：横向溢出成立（spread > 视口）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let l = v.paged_layout_cell.borrow();
                let layout = l.as_ref().expect("Facing 应有分页快照");
                let spread = layout.spread_max * v.zoom.max(0.01);
                let viewport_w = f32::from(v.scroll.bounds().size.width);
                assert!(spread > viewport_w, "前置：Facing spread 应 > 视口（横向溢出）");
            });
        });
        // 横向右移 150css（offset.x 变小 = 内容右移 → 页左缘滚出屏）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let off = v.scroll.offset();
                v.scroll
                    .set_offset(gpui::point(gpui::px(off.x.as_f32() - 150.0), off.y));
            });
        });
        zoom_wait_frames(cx, 4);
        let (page, card_left, card_w, got, off_x, vw, scrollx) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let pw = v.page_width();
            let sy = f32::from(-v.scroll.offset().y);
            let vh = f32::from(v.scroll.bounds().size.height);
            // Facing 分支不读 wrap_w/page_width（唯一显示矩形源 paged_display_rect），占位即可。
            let wrap_w = pw;
            let l = v.paged_layout_cell.borrow();
            let layout = l.as_ref().expect("Facing 应有分页快照");
            let sy_fit = -(sy.max(0.0) / v.zoom.max(0.01));
            let vh_fit = f32::from(v.scroll.bounds().size.height) / v.zoom.max(0.01);
            let (r0, _) = layout.first_visible_row(sy_fit, vh_fit).expect("应有首可见行");
            let page = layout.row_page_start[r0];
            let rect = v.paged_display_rect(page).expect("页应有显示矩形");
            let got = v
                .page_visible_rect(page, sy, vh, pw, wrap_w)
                .expect("页应可见");
            (
                page,
                rect.x,
                rect.w,
                got,
                f32::from(-v.scroll.offset().x),
                f32::from(v.scroll.bounds().size.width),
                f32::from(v.scroll.offset().x),
            )
        });
        assert!(
            scrollx.abs() > 1e-3,
            "[T-F2] 前置：应有横向滚动 offset.x={scrollx}"
        );
        // K177 独立真几何（不引用生产 page_visible_rect 的计算本身，公式直接由补偿语义推导）。
        let exp0 = (off_x - card_left).clamp(0.0, card_w);
        let exp1 = (off_x - card_left + vw).clamp(0.0, card_w);
        assert!(
            exp0 > 0.5,
            "[T-F2] 前置：横向滚动后页左缘应已滚出屏外（exp0={exp0:.2}>0 才能判别切片非贴 0）"
        );
        assert!(
            (got.0 - exp0).abs() <= 0.01 && (got.2 - exp1).abs() <= 0.01,
            "[T-F2] 页 {page} 可见切片应对准真实屏显 [{exp0:.1}..{exp1:.1}]（x-scroll 补偿 −{scrollx:.0}）：实际 [{:.1}..{:.1}]",
            got.0, got.2
        );
    }

    /// T-F3 判别式（Facing 高倍瓦片供给稳定，根因 C 收口）：Facing 高倍（render_scale 严格超
    /// COVER_SCALE_CAP → 纯瓦片供给）+ 横向滚动≠0 停稳后，**真实屏显切片**
    /// （独立几何按 −scroll.x 推算，不引用生产 page_visible_rect）内瓦片须在当前密度 1:1 全齐，
    /// 且静置 N 帧无 toggle（屏显底签名稳定，无横跳转态；2026-12-07 Option-1 后 zoom_base 恒空、
    /// 该签名分量恒真）。
    /// 判别式：撤 ②（不补偿横滚）→ 派发按 x=0 切片 → 真切片的右缘列缺瓦片 → 红；撤 ① 由
    /// T-F1 单独判别。K185 真实宿主；K190 高倍参数。①+② 落定后本测试绿 = C 由错切片/亚像素
    /// 根因吸收、无需单独改供给节奏（红测以「静止 N 帧签名不变」守住）。
    #[gpui::test]
    async fn facing_high_zoom_stable_full_tiles_after_settle(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use std::time::Duration;
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        zoom_wait_frames(cx, 8);
        // 推到高倍（Facing 密度 ≈ 连续一半 → zoom≈2 即越过 COVER_SCALE_CAP；推到 4+ 纯 1:1
        // 瓦片供给）。距窗内 1.12^k 步进连滚（≈ D2 armed 场景）。
        let mut z = 0.0f32;
        for _ in 0..40 {
            cx.simulate_event(zoom_wheel(true, 240.0));
            zoom_wait_frames(cx, 2);
            z = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).zoom);
            if z >= 4.0 {
                break;
            }
        }
        assert!(z >= 4.0, "[T-F3] 应推到 zoom≥4：实际 {z}");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(50.min(v.page_count().saturating_sub(2)));
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 6);
        // 横向右移 300css（真切片与 x=0 切片错开 ≥1 瓦片格 → 判别力；300 << max_sx≈spread−视口）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _| {
                let off = v.scroll.offset();
                v.scroll
                    .set_offset(gpui::point(gpui::px(off.x.as_f32() - 300.0), off.y));
            });
        });
        // quiesce：armed 清 + cover/tile 在途清 + 稳定帧（独立于连续口径的 zoom_blur_ledger）。
        let quiesce = |cx: &mut gpui::VisualTestContext| -> bool {
            let mut stable = 0u32;
            for _ in 0..1500 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                let busy = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.zoom_armed || !v.pending_cover.is_empty() || !v.pending_tiles.is_empty()
                });
                if !busy {
                    stable += 1;
                    if stable >= 10 {
                        return true;
                    }
                } else {
                    stable = 0;
                }
            }
            false
        };
        assert!(quiesce(&mut *cx), "[T-F3] 高倍 Facing 应 quiescent");
        // 独立真几何快照 = 首可见行行首页：真实屏显切片瓦片覆盖 + 屏显底签名（zoom_base 清/
        // 密度匹配/缺口数）。返回 (page, miss, first_col, zoom_base_cleared, covered)。
        let snap = |cx: &mut gpui::VisualTestContext| -> Option<(usize, u32, u32, bool, bool)> {
            cx.update(|w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sf = w.scale_factor();
                let sy = f32::from(-v.scroll.offset().y);
                let sy_fit = -(sy.max(0.0) / v.zoom.max(0.01));
                let vh_fit = f32::from(v.scroll.bounds().size.height) / v.zoom.max(0.01);
                let (r0, _) = {
                    let l = v.paged_layout_cell.borrow();
                    l.as_ref()?.first_visible_row(sy_fit, vh_fit)?
                };
                let page = {
                    let l = v.paged_layout_cell.borrow();
                    l.as_ref()?.row_page_start[r0]
                };
                let r = v.paged_display_rect(page)?;
                let off_x = f32::from(-v.scroll.offset().x);
                let vw = f32::from(v.scroll.bounds().size.width);
                let vx0 = (off_x - r.x).clamp(0.0, r.w);
                let vx1 = (off_x - r.x + vw).clamp(0.0, r.w);
                let vh = f32::from(v.scroll.bounds().size.height);
                let vy0 = (sy - r.y).clamp(0.0, r.h);
                let vy1 = (sy + vh - r.y).clamp(0.0, r.h);
                if vx1 <= vx0 || vy1 <= vy0 {
                    return None;
                }
                let dim = v.dims[page];
                let scale = crate::pdf::layout::render_scale(r.w, sf, dim.0);
                let bmp = crate::pdf::layout::page_bitmap_size(dim, scale);
                let rng = crate::pdf::layout::visible_tile_range_axis(
                    bmp,
                    r.w,
                    r.h,
                    (vx0, vy0, vx1, vy1),
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_MARGIN,
                    config::pdf::TILE_MARGIN_COL,
                )?;
                let s = &v.slots[page];
                let cur_density = (s.tile_scale - scale).abs() <= 1e-4;
                let mut miss = 0u32;
                if cur_density && !s.tiles.is_empty() {
                    for row in rng.0..=rng.2 {
                        for col in rng.1..=rng.3 {
                            if !s.tiles.contains_key(&(row, col)) {
                                miss += 1;
                            }
                        }
                    }
                } else {
                    miss = u32::MAX;
                }
                let covered =
                    crate::pdf::layout::tile_range_all_in_slot(&s.tiles, rng.0, rng.1, rng.2, rng.3);
                Some((page, miss, rng.1, s.zoom_base.is_empty(), covered))
            })
        };
        let s0 = snap(&mut *cx).expect("[T-F3] 首可见页应有真切片");
        eprintln!(
            "[T-F3] settled z={z:.2} page={} miss={} first_col={} zoom_base_cleared={} covered={}",
            s0.0, s0.1, s0.2, s0.3, s0.4
        );
        // 判别 A：真实屏显切片在当前密度下瓦片 1:1 全齐（撤 ② → 派发 x=0 切片 → 真切片右缘
        // 列缺瓦片 → covered=false / miss>0 → 红）。
        assert!(
            s0.1 == 0 && s0.4,
            "[T-F3] 停稳后真实屏显切片瓦片应 1:1 全齐（miss={} covered={}；x-scroll 补偿缺失则派发/对账与屏显切片错开）",
            s0.1, s0.4
        );
        // 判别 B：静置 N 帧屏显底签名不变（组齐清定、无横跳转态）。
        for _ in 0..10 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        let s1 = snap(&mut *cx).expect("[T-F3] 首可见页应有真切片");
        assert!(
            s1 == s0,
            "[T-F3] 静置后屏显底签名应稳定不变（无横跳）：{s1:?} vs {s0:?}"
        );
    }

    // T-C（对称红测，K177）：Facing → Continuous 双向页对应——Facing 显第 10 页所在行
    // （行 4 = 页 9|10，current_page = 行首页 row_page_start[4]+1 = 9）→ 切 Continuous →
    // 首可见页应仍 ≈ 同一页（9）。修复前只翻状态不动 scroll：Facing 滚动位 sy ≈ row_top[4]
    // = 3644 px，切 Continuous 后同一像素 (3644−16)/(2064.9+14) ≈ 1.75 行 → 首可见页 2
    // （≈9 跳变，与 T-A 同根因反向）。
    //
    // 期望推导（K177，pdf测试2.pdf A4 AR=w/h≈0.7071、窗口 1500×900、zoom=1）：
    //   Facing：scroll_to_page(9) → r = 9/2 = 4 → row_top[4] = 20 + 4×(900+6) = 3644；
    //     current_page = row_page_start[4]+1 = (4×2)+1 = 9；reading_progress 读 (8, 0.0)
    //     （行首页 index 8 = row_page_start[4]）。
    //   Continuous（页对应重锚后）：sy = page_tops[8] + 0 = 16 + 8×(2064.9+14) ≈ 16647.2
    //     → first_visible_page = 8（index）→ 首可见页 8+1 = 9 ＝ Facing 的 9。
    #[gpui::test]
    async fn mode_switch_facing_to_continuous_preserves_visible_page(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        // Facing：跳页 9（index 9）→ 行 4 顶（页 9|10 所在行）对齐视口顶。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(9);
                cx.notify();
            });
        });
        paged_settle(cx, &holder);
        let (facing_page, sy0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let p = v.current_page().map(|(p, _)| p).unwrap_or(0);
            let sy = f32::from(-v.scroll.offset().y);
            (p, sy)
        });
        assert_eq!(facing_page, 9, "前提：Facing 行 4 行首页应 = 9（页 9|10 所在行）");
        // 切 Continuous（真实路径 = set_page_mode，不重锚 scroll）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
            });
        });
        zoom_wait_frames(cx, 40);
        let (cont_page, sy1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let p = v.current_page().map(|(p, _)| p).unwrap_or(0);
            let sy = f32::from(-v.scroll.offset().y);
            (p, sy)
        });
        eprintln!(
            "[MODE-TC] facing_page={facing_page} sy0={sy0:.1} | cont_page={cont_page} sy1={sy1:.1} (未重锚={:.1}px)",
            (sy1 - sy0).abs()
        );
        assert!(
            (cont_page as i64 - facing_page as i64).abs() <= 1,
            "Facing→Continuous 应保持「当前页」：Facing 首可见页 {facing_page} → Continuous 应 ≈同页，实况 {cont_page}（滚动像素未按连续页列换算，{:.1}px 深向差）",
            (sy1 - sy0).abs()
        );
    }

    // T-D（边界，K177）：末行 ragged——259 页 A4、Facing cols=2 → rows=ceil(259/2)=130；
    // 行 0..128 各 2 页、末行 129 仅 1 页（页 258）。scroll_to_page(258) 到末行顶 → 切
    // Continuous → 再切 Facing → 断言不 panic、首可见页 = 末页 259、滚动被夹在合法量程。
    // 恢复侧边界（open.rs restore_pending 分页分支）：`r = (page/cols).min(rows-1)` 对
    // page 258 → r = 129（==rows−1，不越界）；`row_page_start[r+1]` 末行取
    // (130×2).min(259)=259，区间 [258,259) 有效（ragged 无越界）。
    #[gpui::test]
    async fn mode_switch_ragged_last_row_preserves_boundary(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).page_count());
        assert!(n >= 259, "夹具应 ≥259 页（末行 ragged 需奇数页），实际 {n}");
        // Facing → scroll_to_page(258)（0 基末页）→ 末行 129 顶对齐视口顶。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(258);
                cx.notify();
            });
        });
        paged_settle(cx, &holder);
        let (facing_page, l_ok, sy0, max0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            assert_eq!(l.rows, 130, "259 页 Facing → 130 行");
            let vh = f32::from(v.scroll.bounds().size.height);
            let max = (l.total_height - vh).max(0.0);
            // 末行页区间端点：row_page_start[129]=258、row_page_start[130]=min(260,259)=259。
            let ok = l.row_page_start.len() == l.rows + 1
                && l.row_page_start[129] == 258
                && l.row_page_start[130] == 259;
            (
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                ok,
                sy,
                max,
            )
        });
        assert!(l_ok, "末行 row_page_start 区间应 [258,259)（ragged 不越界）");
        assert!(
            (facing_page as i64 - 259).abs() <= 1,
            "Facing 末行首可见页应 = 259（末页），实况 {facing_page}"
        );
        assert!(
            sy0 <= max0 + 0.5,
            "Facing 末行滚动应被夹在分页量程内：sy={sy0:.1} ≤ max={max0:.1}"
        );
        // 切 Continuous：restore 连续分支 k = 258（page_tops[258]）→ 首可见页 259。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
            });
        });
        zoom_wait_frames(cx, 40);
        let (cont_page, sy1, total_h) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                f32::from(-v.scroll.offset().y).max(0.0),
                v.total_height,
            )
        });
        assert!(
            (cont_page as i64 - 259).abs() <= 1,
            "Facing→Continuous 末页应保持 259，实况 {cont_page}"
        );
        assert!(
            sy1 <= total_h.max(0.0) + 0.5,
            "连续末页滚动应被夹在连续量程内：sy={sy1:.1} ≤ total={total_h:.1}"
        );
        // 再切回 Facing：r = min(258/2, 130−1) = 129 → row_top[129]（末行顶）→ 首可见页 259。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        let (facing2_page, sy2, max2) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            let vh = f32::from(v.scroll.bounds().size.height);
            (v.current_page().map(|(p, _)| p).unwrap_or(0), sy, (l.total_height - vh).max(0.0))
        });
        eprintln!(
            "[MODE-TD] n={n} facing={facing_page} cont={cont_page} facing2={facing2_page} sy0={sy0:.0} sy1={sy1:.0} sy2={sy2:.0} max0={max0:.0} max2={max2:.0}"
        );
        assert!(
            (facing2_page as i64 - 259).abs() <= 1,
            "Facing→Continuous→Facing 末页应保持 259，实况 {facing2_page}"
        );
        assert!(sy2 <= max2 + 0.5, "二次 Facing 末行滚动应仍在分页量程内");
    }

    // T-E（边界）：同帧连续两次 set_page_mode（Facing → Continuous，中间无帧泵）→
    // last-writer-wins：最终 page_mode=Continuous、滚动 = 连续第 10 页位（无残留中间 pending
    // 把位置带偏）。K177：连续第 10 页（index 9）在位 → 第一次 Facing 捕获 (9,0) 挂 pending；
    // 第二次 Continuous 因分页快照未装配回落连续口径再捕获 (9,0) **覆写** pending → 下一帧
    // restore 落地 page_tops[9] → 首可见页 10。若残留第一次的中间位（Facing row_top[4] 类）
    // 即位置被带偏。
    #[gpui::test]
    async fn mode_switch_rapid_double_flip_last_writer_wins(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        // 连续：滚动到第 10 页顶（index 9）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.scroll_to_page(9);
                cx.notify();
            });
        });
        zoom_wait_frames(cx, 40);
        let (p0,) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.current_page().map(|(p, _)| p).unwrap_or(0),)
        });
        assert_eq!(p0, 10, "前提：连续模式应显示第 10 页");
        // 同帧双翻转（中间不泵帧）：先 Facing 再 Continuous。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
            });
        });
        zoom_wait_frames(cx, 40);
        let (pm, p1, sy1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.page_mode(),
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                f32::from(-v.scroll.offset().y),
            )
        });
        eprintln!(
            "[MODE-TE] p0={p0} pm={pm:?} p1={p1} sy1={sy1:.1}（连续第 10 页顶应≈{:.1}）",
            sy1
        );
        assert_eq!(pm, crate::pdf::view::PageMode::Continuous, "双翻转末态应为 Continuous（last-writer-wins）");
        assert!(
            (p1 as i64 - 10).abs() <= 1,
            "双翻转后应停在第 10 页：实况 {p1}（残留中间 pending 会把位置带偏）"
        );
    }

    // T-F（边界，K177/K190 frac>0 参数化）：连续第 10 页中部（frac≈0.5）→ 切 Facing →
    // 目标页 10 仍可见（行 4 含页 9|10，current_page = 行首页 9 ∈ [9,11]），且行内 frac 保留
    // （sy − row_top[4]×zoom ≈ 0.5×row_h×zoom；距行顶 450px，自由滚动无吸附、不贴顶）→
    // 切回 Continuous → 回到「Facing 行首页」index 8（1 基页 9）附近、
    // frac≈0.5 保留。「页对应而非像素对应」在 frac>0 也成立。
    // 自我证（K177）：sy = page_tops[9] + 0.5·disp_h → reading_progress 连续分支读 (9, ≈0.5)。
    // 注：Facing→Continuous 的「同页」指 Facing 行首页（reading_progress 分页口径 =
    // row_page_start[r0]=8），非原 1 基页 10——既有分页口径语义（与 T-C 一致，非回归）。
    #[gpui::test]
    async fn mode_switch_mid_page_frac_preserved(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        // 连续：滚到第 10 页中部（frac=0.5），并 self 证 reading_progress 读 (9, ≈0.5)。
        let sy0 = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let disp_h = v
                .page_tops
                .get(1)
                .zip(v.page_tops.first())
                .map(|(t1, t0)| t1 - t0 - config::pdf::PAGE_GAP)
                .unwrap_or(0.0);
            v.page_tops[9] + 0.5 * disp_h
        });
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                v.scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-sy0)));
            });
        });
        zoom_wait_frames(cx, 10);
        let (p0, f0) = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .reading_progress()
                .map(|(p, f, _)| (p, f))
                .expect("应读到进度")
        });
        assert_eq!(p0, 9, "前提：目标页应为第 10 页（index 9）");
        assert!(
            (f0 - 0.5).abs() < 0.01,
            "前提：第 10 页应停在页内 50%（frac≈0.5），实况 {f0}"
        );
        // 切 Facing：restore 分页分支 r=9/2=4、sy = row_top[4]×zoom + frac×row_h×zoom。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        let (facing_page, offset_f, row_h_read, frac_f, page10_visible) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let zoom = v.zoom.max(0.01);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let vh = f32::from(v.scroll.bounds().size.height);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            let (r0, _) = l.first_visible_row(-(sy / zoom), vh / zoom).unwrap_or((0, 0));
            let row_top = l.row_top[r0];
            let row_h = l.row_height(r0).max(f32::EPSILON);
            // 页 10（index 9）可见 ⇔ 落在首可见行页区间 [row_page_start[r0], row_page_start[r0+1]-1]。
            let vis_start = l.row_page_start[r0];
            let vis_end = l.row_page_start[r0 + 1].saturating_sub(1);
            (
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                sy - row_top * zoom,
                row_h,
                ((sy / zoom - row_top) / row_h).clamp(0.0, 1.0),
                vis_start <= 9 && 9 <= vis_end,
            )
        });
        eprintln!(
            "[MODE-TF] p0={p0} f0={f0:.3} | facing_page={facing_page} offset_f={offset_f:.1} row_h={row_h_read:.1} frac_f={frac_f:.3} page10_visible={page10_visible}"
        );
        assert!(
            (facing_page as i64 - 9).abs() <= 2,
            "切 Facing 后目标页仍可见：首可见行页应在 9±2，实况 {facing_page}"
        );
        assert!(page10_visible, "切 Facing 后第 10 页应在首可见行页区间内");
        assert!(
            (offset_f - 0.5 * row_h_read).abs() < 1.0,
            "行内 frac 应保留（offset≈0.5×行高 {row_h_read:.1}）：实况 offset={offset_f:.1}（页对应而非像素对应）"
        );
        assert!((frac_f - 0.5).abs() < 0.01, "Facing 侧 reading_progress frac≈0.5，实况 {frac_f}");
        // 切回 Continuous：restore 连续分支 k = row_page_start[4] = 8、frac≈0.5 保留。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
            });
        });
        zoom_wait_frames(cx, 40);
        let (pm, p2, f2) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
            (v.page_mode(), v.current_page().map(|(p, _)| p).unwrap_or(0), rp.1)
        });
        eprintln!("[MODE-TF-cont] pm={pm:?} p2={p2} f2={f2:.3}");
        assert_eq!(pm, crate::pdf::view::PageMode::Continuous, "切回后应为 Continuous");
        assert!(
            (p2 as i64 - 9).abs() <= 1,
            "切回 Continuous 应回到 Facing 行首页（1 基页 9≈原页 10 附近）：实况 {p2}"
        );
        assert!(
            (f2 - 0.5).abs() < 0.05,
            "切回后页内 frac 应≈0.5 保留：实况 {f2}"
        );
    }

    // ---------------------------------------------------------------------------
    // 诊断红测（K144/K177/K182）：Facing 读「一行 spread 的右页（奇页）」→ 切 Continuous
    // 丢失读者实际页（整页回退），进提示的「跳到不同页」。
    // 根因（file:line 见报告）：reading_progress() 分页分支（open.rs:453-458）恒返回
    // `page = row_page_start[r0]`——**行的左/偶页**，r0 行的右/奇页即使正被阅读也不进
    // `(page, frac)`；ensure_window 连续分支（open.rs:1727-1733）按 `k = page` 落地
    // → 锚到行左页顶 + frac×左页高 → 视口整体回退一页（右页读者所见「内容跳走」）。
    //
    // 红测形态 = 往返零漂移（确定性能钉「读者实际在读的页」，无需猜测在哪一列）：
    //   连续定位「第 10 页（index 9，Facing 行的右列）中部 frac≈0.5，current_page=10」
    //   → 切 Facing（restore 分页分支 r=9/2=4 → 行 4 = 页 9|10，页 10 在右列，
    //     reading_progress 实况却捕获行左页 index 8、frac≈0.5）
    //   → 切回 Continuous → 应仍第 10 页 (index 9, frac 0.5)、current_page=10。
    //   实况（bug）：回落后 first_visible_page = index 8 → current_page=9，整页回退。
    //
    // 演算（K177，pdf测试2.pdf 全 A4 793×1123 AR≈0.70614、窗口 1500×900、zoom=1）：
    //   连续：base_w = min(1460, 900×AR≈635.5) = 635.5 → disp_h≈900；page_tops[9] =
    //     PAGE_PAD_Y + 9×(900+6) = 20+8154 = 8174；sy = page_tops[9] + 0.5×disp_h
    //     → first_visible_page = index 9（1 基页 10）、reading_progress (9, 0.5)。
    //   Facing：cell_w = min((1460−1)/2=729.5, 900×AR≈635.5)=635.5 → cell_h≈900；
    //     row_top[4] = 20+4×906 = 3644。restore 分页分支 sy = 3644 + 0.5×900 = 4094
    //     → first_visible_row = 4（页区间 [8,9] 含页 10）；reading_progress 分页分支
    //     捕获 page = row_page_start[4] = 8（左页，**丢失右页 9**）、frac = (4094−3644)/900
    //     ≈ 0.5。current_page（分页）= row_page_start[4]+1 = 9。
    //   Facing→Continuous：restore 连续分支 k = 8 → sy = page_tops[8] + 0.5×900
    //    → first_visible_page = 8 → current_page = 9（期望 10）→ 红。
    // 命名带 `zoom`（z 排后）：红测 panic 会毒化共享 pdfium 锁（test_util::lock）级联后续
    // 同进程测试——排在既有 mode_switch_* 之后，保证全量 filter 跑时既有 3 条通过仍先绿。
    #[gpui::test]
    async fn mode_switch_zoom_facing_right_page_to_continuous_preserves_odd_focused_page(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        // 红测毒化共享 pdfium 锁后仍要跑自己断言：锁容错获取（本进程串行、无并发 pdfium）。
        let _guard = crate::pdf::test_util::lock().lock().unwrap_or_else(|e| e.into_inner());
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                v.set_zoom(1.0);
            });
        });
        zoom_wait_frames(cx, 4);
        // 连续：定位第 10 页（index 9）中部 frac=0.5（live page_tops 手算，K177 演算）。
        let sy0 = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            assert!(v.page_count() >= 10, "夹具应 ≥10 页，实际 {}", v.page_count());
            let disp_h = v
                .page_tops
                .get(1)
                .zip(v.page_tops.first())
                .map(|(t1, t0)| t1 - t0 - config::pdf::PAGE_GAP)
                .expect("应有连续页高");
            v.page_tops[9] + 0.5 * disp_h
        });
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                v.scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-sy0)));
            });
        });
        zoom_wait_frames(cx, 8);
        let (p0, f0, cp0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let rp = v.reading_progress().map(|(p, f, _)| (p, f)).expect("应读到进度");
            (rp.0, rp.1, v.current_page().map(|(p, _)| p).unwrap_or(0))
        });
        assert_eq!(p0, 9, "前提：连续应定位第 10 页（index 9），实况 {p0}");
        assert_eq!(cp0, 10, "前提：连续 current_page 应为 10，实况 {cp0}");
        assert!(
            (f0 - 0.5).abs() < 0.02,
            "前提：连续页内 frac≈0.5，实况 {f0}"
        );
        // 切 Facing：restore 分页分支 r=9/2=4 → 行 4（页 9|10）顶 + 0.5×行高。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
            });
        });
        paged_settle(cx, &holder);
        // Facing 实况取证（bug 证据）：首可见行应含页 10；reading_progress 却捕获行左页 index 8。
        let (facing_page, capt_page, capt_frac, row_has_10) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let l = v.paged_layout_cell.borrow();
            let l = l.as_ref().expect("Facing 应有分页快照");
            let zoom = v.zoom.max(0.01);
            let sy = f32::from(-v.scroll.offset().y).max(0.0);
            let vh = f32::from(v.scroll.bounds().size.height);
            let (r0, _) = l
                .first_visible_row(-(sy / zoom), vh / zoom)
                .expect("应有首可见行");
            let vis_start = l.row_page_start[r0];
            let vis_end = l.row_page_start[r0 + 1].saturating_sub(1);
            let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
            (
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                rp.0,
                rp.1,
                vis_start <= 9 && 9 <= vis_end,
            )
        });
        assert!(
            row_has_10,
            "前提：Facing 首可见行应含第 10 页（index 9），实况 facing_page={facing_page}"
        );
        eprintln!(
            "[DIAG] 切 Facing 后：current_page={facing_page}（行左页），reading_progress 捕获 (page={capt_page}, frac={capt_frac:.3})——捕获的竟是行左偶页 index {capt_page}，右列奇页 index 9 已丢失"
        );
        // 切回 Continuous：应回到读者实际在读的页——第 10 页（index 9、frac 0.5）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
            });
        });
        zoom_wait_frames(cx, 10);
        let (pm, cp1, p1, f1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
            (
                v.page_mode(),
                v.current_page().map(|(p, _)| p).unwrap_or(0),
                rp.0,
                rp.1,
            )
        });
        eprintln!(
            "[DIAG] 切回 Continuous：pm={pm:?} current_page={cp1} reading_progress=(page={p1}, frac={f1:.3})——期望 current_page=10=(index 9)、frac 0.5"
        );
        assert_eq!(
            pm,
            crate::pdf::view::PageMode::Continuous,
            "切回应为 Continuous"
        );
        // 红测断言（用户可感知）：往返后应仍在第 10 页（index 9）、frac≈0.5 保留。
        assert!(
            cp1 == 10,
            "Facing→Continuous 往返应仍回到切前读的第 10 页（current_page=10）：实况 {cp1}——Facing 侧把读者实际在读的右列奇页(index 9)捕获成行左页(index 8)，连续侧按 index 8 锚定，整页回退（用户所见「跳到不同页」）"
        );
        assert!(
            p1 == 9,
            "往返后 reading_progress 页应为第 10 页（index 9）：实况 {p1}（=index {p1} 第 {} 页）",
            p1 + 1
        );
        assert!(
            (f1 - 0.5).abs() < 0.05,
            "往返后页内 frac 应≈0.5 保留：实况 {f1}"
        );
    }

    /// 诊断红测（K190 参数化，同根因）：同一 Facing 右列奇页→连续 丢页 bug 在
    /// **zoom≠1**（0.75 / 1.5）同样成立。frac 是无量纲比例（Facing 行高 × zoom 与连续
    /// 页高 × zoom 同比伸缩），page 选择根本不依赖 zoom——只依赖「行左页 vs 行右页」的
    /// 二分/整除（r=page/cols），故 off-by-one 页回退随 zoom 不变。往返零漂移契约同
    /// 上：连续第 10 页（index 9）中部 → Facing → 切回 Continuous 应仍第 10 页。
    /// 命名带 `zoom`（z 排后）：红测 panic 毒化共享 pdfium 锁，排后避免干扰既有绿测。
    #[gpui::test]
    async fn mode_switch_zoom_facing_right_page_roundtrip_preserves_odd_page_any_zoom(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        // 红测毒化共享 pdfium 锁后仍要跑自己断言：锁容错获取（本进程串行、无并发 pdfium）。
        let _guard = crate::pdf::test_util::lock().lock().unwrap_or_else(|e| e.into_inner());
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        for zoom in [0.75f32, 1.5] {
            // 连续：绝对缩放 → 定位第 10 页（index 9）中部 frac=0.5（live page_tops 手算）。
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.set_zoom(zoom);
                });
            });
            zoom_wait_frames(cx, 4);
            let sy0 = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let disp_h = v
                    .page_tops
                    .get(1)
                    .zip(v.page_tops.first())
                    .map(|(t1, t0)| t1 - t0 - config::pdf::PAGE_GAP)
                    .expect("应有连续页高");
                v.page_tops[9] + 0.5 * disp_h
            });
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-sy0)));
                });
            });
            zoom_wait_frames(cx, 6);
            let (p0, f0, cp0) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let rp = v.reading_progress().map(|(p, f, _)| (p, f)).expect("应读到进度");
                (rp.0, rp.1, v.current_page().map(|(p, _)| p).unwrap_or(0))
            });
            assert_eq!(p0, 9, "zoom={zoom} 前提：连续应定位第 10 页（index 9），实况 {p0}");
            assert_eq!(cp0, 10, "zoom={zoom} 前提：current_page 应为 10，实况 {cp0}");
            assert!(
                (f0 - 0.5).abs() < 0.02,
                "zoom={zoom} 前提：页内 frac≈0.5，实况 {f0}"
            );
            // → Facing（r=9/2=4）→ 切回 Continuous。
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                });
            });
            paged_settle(cx, &holder);
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
                });
            });
            zoom_wait_frames(cx, 10);
            let (cp1, p1, f1) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                (
                    v.current_page().map(|(p, _)| p).unwrap_or(0),
                    rp.0,
                    rp.1,
                )
            });
            eprintln!(
                "[DIAG-zoom] zoom={zoom} 往返后 current_page={cp1} reading_progress=(page={p1}, frac={f1:.3})——期望 (10, index 9, 0.5)"
            );
            assert!(
                cp1 == 10 && p1 == 9,
                "zoom={zoom} 往返应仍回到第 10 页（current_page=10, page index=9）：实况 current_page={cp1}, page={p1}——Facing 侧按行左页(index 8)回退一页"
            );
            assert!(
                (f1 - 0.5).abs() < 0.05,
                "zoom={zoom} 往返后页内 frac 应≈0.5 保留：实况 {f1}"
            );
        }
    }

    /// 等价覆盖红测（K190 参数化：奇偶双列 + 多 zoom）+ 既有红测 2 钉奇页（右列）：本测试
    /// 补齐**偶页（左列）对称面** + zoom∈{1.2, 2.0} 档——连续→Facing→连续 往返零漂移
    /// 对两列都成立。机制（sticky 列记忆 → 精确换算，open.rs `facing_anchor_col`）：
    /// Facing restore 按恢复页 `page % cols` 钉列，`reading_progress` 分页分支按同列解析
    /// prop `page = row_page_start[r0] + facing_anchor_col`、frac 分母用 `cell_h[page]`
    /// （页内比例）→ 偶页（index 8, col 0）与奇页（index 9, col 1）往返互为精确逆。
    /// K190：zoom 是纯倍数，页/列选择是整除/取模（`r = page/cols`、`col = page % cols`）→
    /// 往返结果随 zoom 不变（与既有红测 0.75/1.5 结论同源）。
    #[gpui::test]
    async fn mode_switch_facing_roundtrip_preserves_odd_and_even_page_any_zoom(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        // 红测毒化共享 pdfium 锁后仍要跑自己断言：锁容错获取（本进程串行、无并发 pdfium）。
        let _guard = crate::pdf::test_util::lock().lock().unwrap_or_else(|e| e.into_inner());
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        for zoom in [0.75f32, 1.2, 2.0] {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.set_zoom(zoom);
                });
            });
            zoom_wait_frames(cx, 4);
            for target in [8usize, 9] {
                // 连续：定位目标页中部 frac=0.5（live page_tops 手算，K177 演算）。
                let sy0 = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    assert!(v.page_count() > target, "夹具应 >{target} 页，实际 {}", v.page_count());
                    let disp_h = v
                        .page_tops
                        .get(1)
                        .zip(v.page_tops.first())
                        .map(|(t1, t0)| t1 - t0 - config::pdf::PAGE_GAP)
                        .expect("应有连续页高");
                    v.page_tops[target] + 0.5 * disp_h
                });
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                        v.scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-sy0)));
                    });
                });
                zoom_wait_frames(cx, 6);
                let (p0, f0, cp0) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).expect("应读到进度");
                    (rp.0, rp.1, v.current_page().map(|(p, _)| p).unwrap_or(0))
                });
                assert_eq!(p0, target, "zoom={zoom} 前提：连续定位第 {} 页(index {target})，实况 {p0}", target + 1);
                assert_eq!(cp0, target + 1, "zoom={zoom} 前提：current_page 应为 {}(index {target})，实况 {cp0}", target + 1);
                assert!(
                    (f0 - 0.5).abs() < 0.02,
                    "zoom={zoom} 前提：页内 frac≈0.5，实况 {f0}"
                );
                // → Facing：restore 按 page%cols 钉 sticky 列 → 读 reading_progress 应仍目标页。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                    });
                });
                paged_settle(cx, &holder);
                let (fp, ff, row_has_target) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let l = v.paged_layout_cell.borrow();
                    let l = l.as_ref().expect("Facing 应有分页快照");
                    let zoom_l = v.zoom.max(0.01);
                    let sy = f32::from(-v.scroll.offset().y).max(0.0);
                    let vh = f32::from(v.scroll.bounds().size.height);
                    let (r0, _) = l
                        .first_visible_row(-(sy / zoom_l), vh / zoom_l)
                        .expect("应有首可见行");
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                    (
                        rp.0,
                        rp.1,
                        l.row_page_start[r0] <= target && target <= l.row_page_start[r0 + 1].saturating_sub(1),
                    )
                });
                assert!(row_has_target, "zoom={zoom} 前提：Facing 首可见行应含目标页(index {target})");
                assert_eq!(
                    fp, target,
                    "zoom={zoom} Facing 侧应解析到目标页(index {target})：实况 {fp}——sticky 列未按 page%cols 钉"
                );
                assert!(
                    (ff - 0.5).abs() < 0.05,
                    "zoom={zoom} Facing 侧页内 frac 应≈0.5（cell_h[page] 分母）：实况 {ff}"
                );
                // → 切回 Continuous：应仍回目标页/frac≈0.5（偶页往返对称于奇页）。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
                    });
                });
                zoom_wait_frames(cx, 10);
                let (p1, f1, cp1) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                    (rp.0, rp.1, v.current_page().map(|(p, _)| p).unwrap_or(0))
                });
                eprintln!(
                    "[MODE-EQ] zoom={zoom} target={target} 往返后 current_page={cp1} reading_progress=(page={p1}, frac={f1:.3})——期望 (index {target}, 0.5)"
                );
                assert_eq!(
                    p1, target,
                    "zoom={zoom} 切回 Continuous 应仍回目标页(index {target})：实况 {p1}"
                );
                assert_eq!(
                    cp1,
                    target + 1,
                    "zoom={zoom} 切回 current_page 应为 {}(index {target})：实况 {cp1}",
                    target + 1
                );
                assert!(
                    (f1 - 0.5).abs() < 0.05,
                    "zoom={zoom} 切回页内 frac 应≈0.5 保留：实况 {f1}"
                );
            }
        }
    }

    /// 等价覆盖（sticky 列的第二确定性锚源 = Facing 内 `scroll_to_page` 导航钉列）：
    /// Facing 里 `scroll_to_page(奇页 9 / 偶页 8)` → `scroll_to_page` 按 `target % cols` 写
    /// `facing_anchor_col` → `reading_progress` 分页分支按同列解析到目标页；切 Continuous
    /// （`k = target` 顶）再切回 Facing（restore 按 `page % cols` 重钉）仍保持目标页——
    /// 「Facing 内翻到右/奇页再切走」的路径不丢列（用户实测场景，open.rs scroll_to_page）。
    /// K190：zoom∈{0.75, 1.2, 2.0} 参数化（列选择是 `page % cols`，随 zoom 不变）。
    #[gpui::test]
    async fn mode_switch_facing_origin_navigation_anchors_column_any_zoom(
        cx: &mut gpui::TestAppContext,
    ) {
        skip_if_missing_pdf_fixture!();
        let _guard = crate::pdf::test_util::lock().lock().unwrap_or_else(|e| e.into_inner());
        let holder = zoom_holder();
        let (_root, cx) = zoom_add_window(cx, &holder, "pdf测试2.pdf");
        for zoom in [0.75f32, 1.2, 2.0] {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.set_zoom(zoom);
                });
            });
            zoom_wait_frames(cx, 4);
            for target in [8usize, 9] {
                // 进 Facing → scroll_to_page 跳页（导航锚事件：钉 target % cols）。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                    });
                });
                paged_settle(cx, &holder);
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                        v.scroll_to_page(target);
                    });
                });
                paged_settle(cx, &holder);
                let (fp0, ff0) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                    (rp.0, rp.1)
                });
                assert_eq!(
                    fp0, target,
                    "zoom={zoom} Facing scroll_to_page({target}) 后应解析到该页：实况 {fp0}——scroll_to_page 未按 target%cols 钉列"
                );
                assert!(
                    ff0.abs() < 0.02,
                    "zoom={zoom} 跳页行顶对齐 frac≈0：实况 {ff0}"
                );
                // → 切 Continuous（k = target 顶）→ 应保持目标页。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_page_mode(crate::pdf::view::PageMode::Continuous, cx);
                    });
                });
                zoom_wait_frames(cx, 10);
                let (pc, _fc) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                    (rp.0, rp.1)
                });
                assert_eq!(
                    pc, target,
                    "zoom={zoom} Facing→Continuous 应保持目标页(index {target})：实况 {pc}"
                );
                // → 切回 Facing：restore 按 page%cols 重钉 → 仍目标页。
                cx.update(|_w, cx| {
                    holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                        v.set_page_mode(crate::pdf::view::PageMode::Facing, cx);
                    });
                });
                paged_settle(cx, &holder);
                let (fp1, _ff1) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    let rp = v.reading_progress().map(|(p, f, _)| (p, f)).unwrap_or((0, 0.0));
                    (rp.0, rp.1)
                });
                assert_eq!(
                    fp1, target,
                    "zoom={zoom} Continuous→Facing 往返应仍目标页(index {target})：实况 {fp1}"
                );
            }
        }
    }
