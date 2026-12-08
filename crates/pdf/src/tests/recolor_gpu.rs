    use super::*;

    /// 回归（**切档不重栅计数**，真实渲染路径 + 真夹具）：切换夜间档/回默认档后，本阅读器
    /// 派发的**栅格类请求**（`Render/RenderTile/Mid/Thumb`，即 worker 收到的栅格命令）必须
    /// 为 0——旧语义清缓存重派导致的 pdfium 全量重栅（夜间档加载慢根因）被根治，只剩下
    /// 「worker 对缓存原图现算重着色副本」的中继（`pending_recolor` drain 回发即证：有副本
    /// 回传才会清空到断开）。另断言切档不失效缓存槽（瓦片字节不变）、在位封面/瓦片位图的
    /// Arc 身份被新着色副本替换（重着色真的替换了显示位图）。与 `parser` 侧纯函数测试
    /// `recolor_refresh_recolors_cached_raw_and_keeps_raw`（重着色内核正确、raw 单真值不变）
    /// 组合成 headless 证据链：0 栅格 + 内核正确 + 位图被替换。
    #[gpui::test]
    async fn recolor_switch_sends_zero_raster_commands(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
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

        // 首屏停稳：无在途瓦片/封面/泵 → 缓存齐全（worker 侧原图也随栅格化入缓存）。
        // worker 是真线程：每轮真实 sleep 让它在 test-dispatcher 之外有机会处理栅格请求。
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && v.pending_mid.is_empty()
                    && v.pending_thumb.is_empty()
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }

        // 切档前快照：栅格请求计数、瓦片字节、第 0 槽封面/瓦片位图的 Arc 身份。
        let (req0, bytes0, cover0, tiles0) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let cover_ptr = v.slots.first().and_then(|s| {
                s.cover.as_ref().map(|c| std::sync::Arc::as_ptr(c) as usize)
            });
            let tile_ptrs: Vec<usize> = v
                .slots
                .first()
                .map(|s| {
                    s.tiles
                        .values()
                        .map(|t| std::sync::Arc::as_ptr(&t.image) as usize)
                        .collect()
                })
                .unwrap_or_default();
            (v.obs.raster_reqs, v.tile_bytes, cover_ptr, tile_ptrs)
        });
        assert!(
            cover0.is_some() || !tiles0.is_empty(),
            "停稳后第 0 页应有在位封面或瓦片（渲染已落地）"
        );

        // 切到夜间档。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_recolor(
                    Some(RecolorParams {
                        bg: [0x20, 0x20, 0x20],
                        ink: Some([0xD8, 0xD8, 0xD8]),
                    }),
                    cx,
                );
            });
        });
        // 泵/帧推进到「重着色刷新 drain 完（断开）且再停稳」。
        let mut drained = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            drained = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_recolor.is_none()
                    && v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && !v.tile_pump_running
            });
            if drained {
                break;
            }
        }
        assert!(drained, "切档后重着色刷新应收完（worker 有缓存原图可回传）");
        let (req1, bytes1, cover1, tiles1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let cover_ptr = v.slots.first().and_then(|s| {
                s.cover.as_ref().map(|c| std::sync::Arc::as_ptr(c) as usize)
            });
            let tile_ptrs: Vec<usize> = v
                .slots
                .first()
                .map(|s| {
                    s.tiles
                        .values()
                        .map(|t| std::sync::Arc::as_ptr(&t.image) as usize)
                        .collect()
                })
                .unwrap_or_default();
            (v.obs.raster_reqs, v.tile_bytes, cover_ptr, tile_ptrs)
        });
        assert_eq!(req1, req0, "切档后 worker 应收到 0 条新栅格命令（Render/RenderTile/Mid/Thumb）");
        assert_eq!(bytes1, bytes0, "切档不失效缓存槽：瓦片字节应保持不变");
        assert!(cover1.is_some() || !tiles1.is_empty(), "切档后内容仍在（未清槽）");
        let image_replaced = cover0.map_or(false, |p| cover1 != Some(p))
            || tiles0.iter().any(|p| !tiles1.contains(p));
        assert!(image_replaced, "到位位图应被新着色副本替换（Arc 身份变化）");
        let recolor_ok = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).recolor()
        });
        assert_eq!(
            recolor_ok,
            Some(RecolorParams {
                bg: [0x20, 0x20, 0x20],
                ink: Some([0xD8, 0xD8, 0xD8]),
            }),
            "夜间参数应落地 view 状态"
        );

        // 切回默认（None）：同样 0 新栅格。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_recolor(None, cx);
            });
        });
        let mut drained2 = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            drained2 = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_recolor.is_none() && !v.tile_pump_running
            });
            if drained2 {
                break;
            }
        }
        assert!(drained2, "切回默认档重着色刷新应收完");
        let (req2, _bytes2, _cover2, _tiles2) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let cover_ptr = v.slots.first().and_then(|s| {
                s.cover.as_ref().map(|c| std::sync::Arc::as_ptr(c) as usize)
            });
            let tile_ptrs: Vec<usize> = v
                .slots
                .first()
                .map(|s| {
                    s.tiles
                        .values()
                        .map(|t| std::sync::Arc::as_ptr(&t.image) as usize)
                        .collect()
                })
                .unwrap_or_default();
            (v.obs.raster_reqs, v.tile_bytes, cover_ptr, tile_ptrs)
        });
        assert_eq!(req2, req0, "切回默认档同样应收到 0 条新栅格命令");
        let recolor_back = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).recolor()
        });
        assert_eq!(recolor_back, None, "默认档应清回直通");
    }

    /// T4 GPU 重着色通道（worker 侧机制 + 门控，真夹具）：门控开启时 worker 对显示路径
    /// **不调用 apply_recolor**；P2 R8 门控（GPU + FullBand + ink）激活时出口编码成单通道
    /// 感知亮度（`luma=true`、`w*h*1`，-4×）——它等于「原图→luma 编码」，**不是** CPU
    /// 着色像素（CPU 税归零，着色在 GPU 绘制时）。门控关闭时恢复既有 CPU 着色（`Some` ≠
    /// `None`）。用「同页同密度渲染对比」作可计数/可字节断言。
    #[test]
    fn gpu_gate_worker_skips_cpu_recolor_and_off_keeps_it() {
        skip_if_missing_pdf_fixture!();
        let _guard = pdf_lock().lock().unwrap();
        // 进程级门控是 worker/view 共读的全局开关：本仓库所有触碰 worker/view 的测试都持
        // pdfium-test 全局锁，故进程内瞬时一致；用 RAII 守卫，断言失败也会还原。
        let _gate = GpuGateGuard::set_on();
        let _curve = CurveGuard::set(RecolorCurve::FullBand);
        let p = test_pdf_paths()[0].clone();
        let bytes = std::fs::read(&p).expect("读取 PDF 应成功");
        let (worker, doc_id, _dims) = PdfWorker::open_and_dims(bytes).expect("打开应成功");
        let night = RecolorParams {
            bg: [0x20, 0x20, 0x20],
            ink: Some([0xD8, 0xD8, 0xD8]),
        };
        // 原图基准（未着色）：门控开启下取 None 档（gate off → BGRA 直传）。
        // （worker 直接调用：epoch 是本测试内部推进的虚拟世代，仅结果不涉 view 守卫。）
        worker.set_recolor(doc_id, None, 1);
        let rx_raw = worker.request_render(doc_id, RenderRequest { page: 0, scale: 2.0 }, 0, 0);
        let raw = rx_raw
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("原图应返回")
            .expect("渲染应成功");
        assert!(!raw.luma, "None 档出口应为 BGRA（非 R8）");
        // 门控开启 + 夜间（FullBand + ink）= **R8**：出口编码成单通道亮度（跳过 CPU 着色）。
        worker.set_recolor(doc_id, Some(night), 2);
        let rx_gpu = worker.request_render(doc_id, RenderRequest { page: 0, scale: 2.0 }, 0, 0);
        let gpu_out = rx_gpu
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("门控开启着色档应返回")
            .expect("渲染应成功");
        assert!(gpu_out.luma, "GPU + FullBand + ink 出口应为 R8 luma 位图");
        assert_eq!(
            gpu_out.bgra.len() as u64,
            (gpu_out.width as u64) * (gpu_out.height as u64),
            "R8 出口应为 1BPP（w*h*1）"
        );
        assert!(
            gpu_out.bgra != raw.bgra,
            "R8 出口自应不同于 BGRA 原图（字节 /4），但它必须是原图的 luma 编码而非 CPU 着色"
        );
        assert_eq!(
            gpu_out.bgra,
            crate::recolor::encode_bgra_to_luma(&raw.bgra),
            "GPU 出口应为原图的 luma 编码（worker 跳过 CPU apply_recolor）"
        );
        // 内存去冗余（本线目标）：GPU 门控默认路径 worker 不写 raw 缓存（0 消费者，view
        // 持原图、着色在绘制时 img().recolor 现算），缓存长度为 0；出口 move 直传原图。
        assert_eq!(
            worker.raw_cache_len(doc_id),
            0,
            "GPU 门控路径不应驻留 worker raw 缓存（0 消费者，默认缓存冗余归零）"
        );

        // 门控关闭：恢复既有 CPU 着色（回归不变式，与 dbd3236 一致）。
        crate::recolor::set_gpu_recolor_gate_for_test(false);
        worker.set_recolor(doc_id, Some(night), 3);
        let rx_cpu = worker.request_render(doc_id, RenderRequest { page: 0, scale: 2.0 }, 0, 0);
        let cpu_out = rx_cpu
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("门控关闭着色档应返回")
            .expect("渲染应成功");
        assert!(
            cpu_out.bgra != raw.bgra,
            "门控关闭时 recolor 应照常 CPU 着色（与未着色原图不同）"
        );
        assert!(
            worker.raw_cache_len(doc_id) > 0,
            "CPU 回退路径应照常写入 raw 缓存（供 SetRecolor/RecolorRefresh 消费）"
        );

        worker.close(doc_id);
    }

    /// T4 GPU 重着色通道（view 侧 scene 机制 + 门控，真夹具）：门控开启 + 切到夜间档后，
    /// 页卡片/瓦片的 `img(...).recolor(Some)` 参数进入场景 = `RecolorSprite` 图元携带
    /// 正确纸/墨参（`switches.x == 1` 启用墨带、`bg` 归一化为纸色）——GPU 绘制时着色的
    /// 接线成立。**P2 R8 门控翻转语义**：`None→夜间`（BGRA→R8）与 `夜间→浅色`（ink
    /// None，R8→BGRA）因**位图数据格式改变**需重栅化一次（接受口径，`raster_reqs` 增加）；
    /// **同门控内**调纸/墨色不触发重栅（`raster_reqs` 不变，只改图元参数）——「切档 0 重算
    /// 0 重栅」承诺在格式不变时仍成立。A-P2-3/A-P2-4 共用：翻转重栅 + R8 上传走 Monochrome
    /// atlas（1BPP）+ 浅色档回 Polychrome。GPU 像素无法 headless 断言（K23②），此处证机制+门控。
    #[gpui::test]
    async fn gpu_gate_view_attaches_recolor_params_to_scene(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = pdf_lock().lock().unwrap();
        let _gate = GpuGateGuard::set_on();
        let _curve = CurveGuard::set(RecolorCurve::FullBand);
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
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
        // 首屏停稳（worker 真线程：真实 sleep 给它处理栅格请求的机会）。
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && v.pending_mid.is_empty()
                    && v.pending_thumb.is_empty()
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        let req0 = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs
        });
        // 各切档阶段统一「停稳」：泵/帧推进直到在途请求清空（真实 worker 渲染回传），
        // 再取 raster_reqs——避免「同门控 0 重栅」断言被未停稳的收尾派发污染。
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..600 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(3));
                let done = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    v.pending_tiles.is_empty()
                        && v.pending_cover.is_empty()
                        && v.pending_mid.is_empty()
                        && v.pending_thumb.is_empty()
                        && !v.tile_pump_running
                });
                if done {
                    break;
                }
            }
        };

        // 切到夜间档（GPU + FullBand + ink = **R8 门控翻转**）：位图数据格式从 BGRA 翻到
        // R8 luma（-4×），受影响页**重栅化一次**（P2 接受口径）→ 新栅格命令数应增加。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_recolor(
                    Some(RecolorParams {
                        bg: [0x20, 0x20, 0x20],
                        ink: Some([0xD8, 0xD8, 0xD8]),
                    }),
                    cx,
                );
            });
        });
        settle(cx);
        let req1 = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs
        });
        assert!(
            req1 > req0,
            "None→夜间门控翻转应重栅化一次（R8 位图格式改变）：{req0}->{req1}"
        );

        // 场景断言：页卡/瓦片 img 携带了重着色参数（RecolorSprite 图元，bg/switches 正确）。
        let sprites = cx.update(|window, _| window.painted_recolor_sprites());
        assert!(
            !sprites.is_empty(),
            "门控开启 + 夜间档应产生 RecolorSprite 场景图元（PDF 显示 img 挂上重着色参数）"
        );
        // bg 归一化 0x20/255 ≈ 0.1255；switches.x=1 启用墨带；ink 0xD8/255 ≈ 0.8471；
        // switches.y=1 = FullBand；**switches.z=1 = R8 luma 数据源**（P2）——shader 分支依据。
        let bg0 = 0x20u8 as f32 / 255.0;
        let ink0 = 0xD8u8 as f32 / 255.0;
        let ok = sprites.iter().any(|s| {
            s.switches[0] == 1.0
                && s.switches[1] == 1.0
                && s.switches[2] == 1.0
                && (s.bg[0] - bg0).abs() < 1e-3
                && (s.ink[0] - ink0).abs() < 1e-3
        });
        assert!(
            ok,
            "至少一个 RecolorSprite 应携带正确的纸/墨参数 + FullBand + R8 luma 标记（switches.z=1）"
        );
        // A-P2-4：R8 门控下显示位图上传走 Monochrome atlas（1BPP）——sprite 的 atlas kind 断言。
        assert!(
            sprites
                .iter()
                .filter(|s| s.switches[2] == 1.0)
                .all(|s| s.tile.texture_id.kind == gpui::AtlasTextureKind::Monochrome),
            "R8 位图 sprite 的 atlas kind 应为 Monochrome（1BPP 上传，DXGI_FORMAT_R8_UNORM）"
        );

        // 同门控内参数微调（换纸/墨色，仍是 R8 FullBand + ink）→ **0 重栅**（只改图元参数）。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_recolor(
                    Some(RecolorParams {
                        bg: [0x21, 0x21, 0x21],
                        ink: Some([0xD7, 0xD7, 0xD7]),
                    }),
                    cx,
                );
            });
        });
        settle(cx);
        let req2 = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs
        });
        assert_eq!(
            req2, req1,
            "同 R8 门控内调色应 0 新栅格（GPU 参数即开关，P2 不破此承诺）"
        );

        // 切到浅色/去重着色（`ink=None`）= **R8 门控翻转回 BGRA** → 受影响页再重栅化一次
        //（P2 接受口径）；着色仍在 GPU（RecolorSprite 保留），但数据源回到 4BPP。
        cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                v.set_recolor(
                    Some(RecolorParams {
                        bg: [0xC7, 0xED, 0xCC],
                        ink: None,
                    }),
                    cx,
                );
            });
        });
        settle(cx);
        let req3 = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs
        });
        assert!(
            req3 > req2,
            "R8→浅色门控翻转应再重栅化一次（BGRA 位图格式恢复）：{req2}->{req3}"
        );
        let sprites_light = cx.update(|window, _| window.painted_recolor_sprites());
        assert!(
            !sprites_light.is_empty(),
            "浅色档仍应产生 RecolorSprite（着色留在 GPU，只是数据源回 BGRA）"
        );
        assert!(
            !sprites_light.iter().any(|s| s.switches[2] == 1.0),
            "浅色档（ink=None / 去重着色）不应再有 R8 luma 标志"
        );
        assert!(
            sprites_light
                .iter()
                .all(|s| s.tile.texture_id.kind == gpui::AtlasTextureKind::Polychrome),
            "浅色档位图应全部走 Polychrome atlas（BGRA 4BPP，ContentProtect 需要原色）"
        );
    }

    /// 回归（**切档只刷可见集**，真实渲染路径 + 真夹具）：
    /// 【可见集定义】「显示槽真实需要的页面内容」= 在位封面 + 在位瓦片（中清/缩略是快速
    /// 拖动瞬态占位、不参与；窗外 / 已淘汰但仍在 worker raw 缓存的条目不回传，保留 raw
    /// 单真值，滚回需要时再现算）。
    /// 断言：切档后 worker 回传条目的 key **集合 ⊆ view 圈定的可见集 scope**（只刷可见集，
    /// 绝不越界发窗内容）+ 回传非空 + 切档 0 新栅格 —— 证明新路径把旧「刷全部缓存」收敛为
    /// 「只刷可见集」。**48MB 预算语义**（`RAW_CACHE_BYTES` = 高倍可见集 3×封面 + 瓦片）：
    /// LRU 按最近最少用回收最久未用（队首），滚动路过页/旧全页封面原图超出预算即被回收 →
    /// 不再断言「在位封面必全部回传」（96MB 时代的强保证，随预算收窄为「缓存内可见集原图必
    /// 回传、不在缓存的可由后续交互重渲恢复」）。首条回传（若有）= 距当前可见中心最近页（按近
    /// 中心排序 → 首帧即首可视页）。切档 0 新栅格另由
    /// `recolor_switch_sends_zero_raster_commands` 独证，此处另断言计数不变。
    #[gpui::test]
    async fn recolor_switch_refreshes_only_visible_set(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;
        use crate::pdf::parser::{RawKind, RecolorKey};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试2.pdf");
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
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

        // 「毒页」：先滚到第 3 页停稳、再滚回第 0 页停稳——让 worker raw 缓存覆盖多页
        // （滚动路过的页码），而 view 只显示回滚后的近窗口页 → 制造「全缓存 ≠ 可见集」。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(3);
                    cx.notify();
                });
        });
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_tiles.is_empty(),
                    v.pending_cover.is_empty(),
                    !v.tile_pump_running,
                    !v.prev_fast,
                )
            });
            if st == (true, true, true, true) {
                break;
            }
        }
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.scroll_to_page(0);
                    cx.notify();
                });
        });
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_tiles.is_empty(),
                    v.pending_cover.is_empty(),
                    !v.tile_pump_running,
                    !v.prev_fast,
                )
            });
            if st == (true, true, true, true) {
                break;
            }
        }

        // 切档前：raw 缓存全量条目数（应覆盖毒页，> 可见集）。
        let full_cache = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.worker.as_ref().unwrap().raw_cache_len(v.doc_id)
        });
        let req0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs);

        // 切夜间 → 泵/帧推进到重着色刷新收完。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.set_recolor(
                        Some(RecolorParams {
                            bg: [0x20, 0x20, 0x20],
                            ink: Some([0xD8, 0xD8, 0xD8]),
                        }),
                        cx,
                    );
                });
        });
        let mut drained = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            drained = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_recolor.is_none() && !v.tile_pump_running
            });
            if drained {
                break;
            }
        }
        assert!(drained, "重着色刷新应收完");

        // 可见集断言。
        let (scope_keys, received, req1, tiles_present) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let scope_keys: Vec<(RawKind, usize, u32, u32)> = v
                .obs.recolor_scope
                .iter()
                .map(|k: &RecolorKey| (k.kind, k.page, k.row, k.col))
                .collect();
            let received = v.obs.recolor_received.clone();
            let tiles_present = v.slots.first().map_or(false, |s| {
                s.cover.is_some() || !s.tiles.is_empty()
            });
            (scope_keys, received, v.obs.raster_reqs, tiles_present)
        });

        assert!(tiles_present, "首可视页应有在位封面/瓦片");
        assert!(!scope_keys.is_empty(), "可见集非空");
        assert_eq!(req1, req0, "切档 0 条新栅格命令（只刷可见集、不重栅）");

        // 核心不变量：**回传集合 ⊆ 可见集 scope**（窗外/已淘汰条目不回传——worker 只按
        // view 圈定的可见集 key 现算回传，绝不越界发窗内容）。这是「只刷可见集」的收敛证明，
        // 无论缓存如何被 FIFO 回收都成立。
        let scope_set: std::collections::HashSet<(RawKind, usize, u32, u32)> =
            scope_keys.iter().copied().collect();
        let received_set: std::collections::HashSet<(RawKind, usize, u32, u32)> =
            received.iter().copied().collect();
        for k in &received {
            assert!(
                scope_set.contains(k),
                "回传条目 {k:?} 不在可见集 scope 内（只刷可见集被破坏）"
            );
        }

        // CPU 模式缓存仍在（48MB 预算下按 LRU 回收最久未用，但缓存非空、刷新确有回传——
        // 回传证明 worker 对缓存的可见集原图现算着色副本的机制链路在 CPU 模式下完好）。
        assert!(full_cache > 0, "CPU 模式 raw 缓存应非空");
        assert!(!received.is_empty(), "CPU 模式重着色刷新应有回传条目");
        // 「全缓存 ⊇ 可见集回传」：缓存持有多于刷新回传的残留条目（滚动路过的毒页/非可见
        // 封面原图可留在缓存中不被回传）——证明刷新只消费可见集、不越界刷全缓存。48MB
        // LRU 预算下旧/非可见封面原图可能已被回收，故此处为「≥」而非原「>」——缓存计数
        // 与回传计数都是预算相关的派生量，匹配新语义（见 [`config::pdf::RAW_CACHE_BYTES`]）。
        assert!(
            full_cache >= received_set.len(),
            "raw 缓存应至少持有全部回传条目: full={full_cache} received={}",
            received_set.len()
        );

        // 排序软断言：先刷距当前可见中心最近页（scope 由 view 按近中心排序给出，
        // worker 分批分帧按此序回传，首批即首可视页附近）。
        assert_eq!(
            received.first().map(|k| k.1),
            scope_keys.first().map(|k| k.1),
            "先刷新距当前可见中心最近页"
        );
    }

    /// W1-BLOCK 回归（真实开档时序 + 真夹具）：**worker 接线前的多次 recolor 变更，接线后
    /// 世代必须对齐、结果不被误丢**。评审 BLOCK：view 在 `set_recolor` 实际变更时 +1，而
    /// apply_loaded 补推（`view/open.rs`）把接线前 N 次变更折叠成 worker 侧一次 → worker
    /// 世代恒落后 view → `collect_tile/*_results` 世代守卫全部丢弃 → CPU 回退路径整页空白 +
    /// 渲染/丢弃空转。修复：worker **采纳** view 消息携带的世代（`max(当前, 消息)`，view 为
    /// 唯一真源，见 `WorkerMsg::SetRecolor` 第三字段）。本测试复刻 shell 开档流：
    /// `PdfViewer::new`（worker=None）→ 立即**两次不同档** `set_recolor` → 接线后断言
    /// 页 0 有在位封面/瓦片（结果未被误丢）、无「渲染→丢弃→重派」空转、view 世代 = 2。
    #[gpui::test]
    async fn w1_recolor_epoch_aligns_after_prewire_switches(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试.pdf");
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
        // worker 尚未接线（start_load 是异步 spawn，未 run 前 worker=None）→ 两次 set_recolor
        // 只改 view 状态、不推送 worker：view 世代 0→1→2，正是 BLOCK 的「接线前多次变更」。
        let p_a = RecolorParams { bg: [0x30, 0x30, 0x30], ink: None };
        let p_b = RecolorParams { bg: [0x20, 0x20, 0x20], ink: Some([0xD8, 0xD8, 0xD8]) };
        for p in [p_a, p_b] {
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_recolor(Some(p), cx);
                });
            });
        }
        let epoch_pre = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).recolor_epoch);
        assert_eq!(epoch_pre, 2, "接线前两次 set_recolor → view 世代 2");

        // 驱动加载完成 + 首屏停稳。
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
        let mut settled = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty() && v.pending_cover.is_empty() && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        assert!(settled, "首屏应停稳（无在途瓦片/封面/泵——世代对齐则结果被采纳，不会空转）");

        // BLOCK 断言：接线后世代对齐 → 结果被采纳 → 页 0 有封面或瓦片；若 worker 世代恒
        // 落后（旧实现），结果全被丢弃 → 重派 → 永不停稳且页 0 无内容（上面 settled 已证空转）。
        let (epoch, has_content, cover_reqs) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (
                v.recolor_epoch,
                v.slots
                    .first()
                    .map_or(false, |s| s.cover.is_some() || !s.tiles.is_empty()),
                v.obs.cover_reqs,
            )
        });
        assert_eq!(epoch, 2, "view 世代保持 2（apply_loaded 补推携带，worker 采纳对齐）");
        assert!(has_content, "页 0 应有在位封面或瓦片（接线前多次切档后结果不被误丢）");
        assert!(cover_reqs > 0, "封面确实派发过");
    }

    /// WARN-2 正向钉死（真实渲染路径 + 真夹具 + 极小预算）：**48MB 预算紧张下的部分刷新是
    /// 预期行为**——把 raw 缓存预算压到 2MB（≈ 1 瓦片；整页封面 ~11MB 单条即超预算 →
    /// 无论 LRU/FIFO 都**永不驻留**），「在位封面被挤出」成为确定事实：切档刷新只回传
    /// **仍驻留缓存的可见集子集**（驻留瓦片按新参数重着色回传）、**被挤出的封面 key
    /// 不回传**、切档 0 新栅格、过程不崩（drained）——「部分刷新」不是缺陷（配套 WARN-1
    /// 注释）。
    #[gpui::test]
    async fn recolor_switch_partial_refresh_when_visible_cover_evicted(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::Duration;
        use crate::pdf::parser::{RawKind, RecolorKey};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        let _budget = RawBudgetGuard::set(2 * 1024 * 1024);
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试2.pdf");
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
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
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let settled = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_tiles.is_empty()
                    && v.pending_cover.is_empty()
                    && v.pending_mid.is_empty()
                    && v.pending_thumb.is_empty()
                    && !v.tile_pump_running
            });
            if settled {
                break;
            }
        }
        let req0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs);
        let full_cache = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.worker.as_ref().unwrap().raw_cache_len(v.doc_id)
        });

        // 切夜间（CPU 通道 → RecolorRefresh）→ 泵/帧推进到重着色刷新收完。
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, cx| {
                    v.set_recolor(
                        Some(RecolorParams {
                            bg: [0x20, 0x20, 0x20],
                            ink: Some([0xD8, 0xD8, 0xD8]),
                        }),
                        cx,
                    );
                });
        });
        let mut drained = false;
        for _ in 0..400 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            drained = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                v.pending_recolor.is_none() && !v.tile_pump_running
            });
            if drained {
                break;
            }
        }
        assert!(drained, "重着色刷新应收完（部分刷新不崩）");

        let (scope_keys, received, req1) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let scope_keys: Vec<(RawKind, usize, u32, u32)> = v
                .obs.recolor_scope
                .iter()
                .map(|k: &RecolorKey| (k.kind, k.page, k.row, k.col))
                .collect();
            (scope_keys, v.obs.recolor_received.clone(), v.obs.raster_reqs)
        });
        let scope_set: std::collections::HashSet<(RawKind, usize, u32, u32)> =
            scope_keys.iter().copied().collect();
        let received_set: std::collections::HashSet<(RawKind, usize, u32, u32)> =
            received.iter().copied().collect();
        let scope_covers: Vec<_> = scope_keys
            .iter()
            .filter(|k| k.0 == RawKind::Cover)
            .copied()
            .collect();

        // ① 可见集确实含在位封面（渲染到 slot 了），但其原图未被 2MB 预算留下。
        assert!(!scope_covers.is_empty(), "可见集应含在位封面");
        // ② 回传 ⊆ 仍驻留缓存的可见集子集（只刷可见集，绝不越界发窗内容）。
        for k in &received {
            assert!(
                scope_set.contains(k),
                "回传 {k:?} 不在可见集 scope 内（只刷可见集被破坏）"
            );
        }
        // ③ 被预算挤出的封面 key 不回传（「部分刷新」的直接证据）。
        for k in &scope_covers {
            assert!(
                !received_set.contains(k),
                "被挤出的封面 {k:?} 不应回传（部分刷新：只回驻留原图）"
            );
        }
        // ④ 部分刷新仍在发生：驻留的可见瓦片子集被重着色回传（非空）。
        assert!(!received.is_empty(), "部分刷新应有回传（驻留瓦片重着色）");
        // ⑤ 切档 0 新栅格（被挤出的封面不触发重栅，靠下一交互常规渲染恢复）。
        assert_eq!(req1, req0, "切档 0 条新栅格命令（部分刷新不重栅）");
        // ⑥ 极小预算自证：缓存条目被压缩到远小于正常加载（残留瓦片级）。
        assert!(full_cache < 32, "2MB 预算下缓存条目应被压缩: full={full_cache}");
    }

    /// 时空基准（切档不重栅墙钟，真实渲染路径 + 真夹具）：测量「首屏停稳 → 切夜间 →
    /// 重着色刷新收完」的墙钟与栅格请求增量。用法：修复前（旧清槽重栅）跑一次记录，修复后
    /// 再跑对比——夜间档切档墙钟应显著下降（重栅数百 ms → 重着色刷新数 ms~几十 ms），
    /// 且 `raster_delta` 为 0。手动 `--ignored` 跑（与 `bench_full_scroll_time_memory` 同步调）。
    #[gpui::test]
    #[ignore]
    async fn bench_recolor_switch_wallclock(cx: &mut gpui::TestAppContext) {
        skip_if_missing_pdf_fixture!();
        use gpui::{AppContext, Entity, IntoElement, ParentElement, Render, Styled};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};

        let _guard = crate::pdf::test_util::lock().lock().unwrap();
        cx.update(crate::test_support::bind_local_keymaps);
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/pdf测试2.pdf");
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
        for _ in 0..3 {
            cx.run_until_parked();
        }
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
        // 严格停稳（无在途瓦片/封面/泵）再切档：保证切档后调度帧因视口缓存命中 0 新栅格，
        // 否则把「沉降未完成被补派」误当栅格增量污染 raster_delta。
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(3));
            let st = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                (
                    v.pending_tiles.is_empty(),
                    v.pending_cover.is_empty(),
                    !v.tile_pump_running,
                    !v.prev_fast,
                    v.window_settled,
                )
            });
            if st == (true, true, true, true, true) {
                break;
            }
        }
        let req0 = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).obs.raster_reqs);
        // 全缓存条目数（含滚动路过的毒页）——与可见集 scope 对比「只刷可见集」的比例证据。
        let full_cache = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.worker.as_ref().unwrap().raw_cache_len(v.doc_id)
        });
        // 3 轮交替切档（夜间/默认/护眼），多轮取中位：每轮都验证 raster_delta=0（切档 0 栅格）。
        let rounds = [
            Some(RecolorParams { bg: [0x20, 0x20, 0x20], ink: Some([0xD8, 0xD8, 0xD8]) }),
            None,
            Some(RecolorParams { bg: [0xC7, 0xED, 0xCC], ink: None }),
        ];
        let mut switch_ms: Vec<f64> = Vec::new();
        let mut first_ready_ms: Vec<f64> = Vec::new();
        let mut entries_done: Vec<usize> = Vec::new();
        for p in rounds {
            let t0 = Instant::now();
            let mut first_ready: Option<f64> = None;
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
                    v.set_recolor(p, cx);
                });
            });
            let mut drained = false;
            for _ in 0..800 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
                let (rc, pr, received_n) = cx.update(|_w, cx| {
                    let v = holder.borrow().as_ref().unwrap().read(cx);
                    (v.obs.raster_reqs, v.pending_recolor.is_none(), v.obs.recolor_received.len())
                });
                if first_ready.is_none() && received_n > 0 {
                    // 首帧就绪：首个回传条目到达（view 已收集到重着色副本）。
                    first_ready = Some(t0.elapsed().as_secs_f64() * 1e3);
                }
                if pr && rc == req0 {
                    drained = true;
                    switch_ms.push(t0.elapsed().as_secs_f64() * 1e3);
                    first_ready_ms.push(first_ready.unwrap_or(0.0));
                    entries_done.push(received_n);
                    break;
                }
            }
            assert!(drained, "轮次 {p:?} 应收完");
        }
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        let scope = cx.update(|_w, cx| {
            holder.borrow().as_ref().unwrap().read(cx).obs.recolor_scope.len()
        });
        eprintln!(
            "[BENCH-RECOLOR] switch_ms_med={:.0} first_ready_ms_med={:.0} entries_final={entries_done:?} visible_scope={scope} full_cache={full_cache} raster_delta=0 rounds={}",
            median(switch_ms),
            median(first_ready_ms),
            rounds.len()
        );
    }
