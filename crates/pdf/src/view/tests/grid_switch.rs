use super::*;

// ---- 模式切换轻过渡覆盖层（B1, 2026-12-01）：Continuous↔Facing 直切防白 ----

/// **判别 D-switch（K173）：切换覆盖层内容恒为图（宁糊不白）而非白卡占位**。翻转
/// Continuous→Facing 时（真实 flip 非网格、无 reduce_motion），覆盖层在 SwitchHold 窗口
/// 在场，有读侧底图的页必须画 Image（`pdf-switch-page-{i}`）而非纸白占位
/// （`pdf-switch-ph-{i}` 缺席）；`SWITCH_HOLD_MS` cap 到点后覆盖层自动摘除。
/// 判别 = 把覆盖层渲染改回「始终白卡占位」（或跳过 page_base_image 兜底）→ 页 0
/// 出现 `pdf-switch-ph-0` → 红。
#[gpui::test]
async fn switch_overlay_shows_image_not_paper_and_auto_removes(cx: &mut TestAppContext) {
    // 4 页 100×100：连续窗内全可见（from 带 = 0..4）。仅页 0 注入读侧低清缩略图
    // （宁糊不白：低清 > 白卡）；面向带行 0 = 页 0,1，页 1 无图 → 目标带未全就绪 → 覆盖层
    // hold 到 cap（供断言「覆盖层在场 + 页 0 为 Image」）。撤 page_base_image 兜底 = 红。
    let (holder, cx) = open_paged_host_pages(cx, vec![(100.0, 100.0); 4]);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.slots[0].thumb =
                Some(render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图"));
        });
    });
    // 真实翻转（Continuous→Facing）：应先建轻过渡覆盖层会话。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    let active = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active,
        "连续→双页真实翻转应建轻过渡覆盖层（撤 begin_switch_overlay = 红）"
    );
    let p0_img = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_image(0)
    });
    assert!(
        p0_img.is_some(),
        "页 0 有读侧缩略图 → 覆盖层内容必须为 Image（宁糊不白，非白卡）——撤 page_base_image 兜底 = 红"
    );
    // 渲染首帧：覆盖层在场、页 0 为 Image（无 ph-0 白卡占位）——外部页 1 无图 legit 纸白除外。
    let _ = cx.refresh();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("pdf-switch-overlay").is_some(),
        "SwitchHold 窗口覆盖层应在场"
    );
    assert!(
        cx.debug_bounds("pdf-switch-page-0").is_some(),
        "页 0 覆盖层页元素应在场"
    );
    assert!(
        cx.debug_bounds("pdf-switch-ph-0").is_none(),
        "页 0 有底图必须画 Image 而非白卡占位（宁糊不白语义翻转）——若改回白卡 = 红"
    );
    // 推过 SWITCH_HOLD_MS + SWITCH_UNVEIL_MS（400+400=800ms，Path-K 像素等价静候）→
    // 覆盖层自动摘除（grace 到点，无输入也收敛）。隐含校验：headless 「refresh 排的帧
    // 有时不跑」→ 循环推进直到某帧真跑了（此刻状态已移除、且该帧 render 顶部 pump 先
    // 摘除 → 同帧 DOM 无覆盖层，debug_bounds 必 None）。
    // 注：thumb-only 就绪恒 false（A1：就绪=cover 服务当前密度）→ 只能靠 grace，advance
    // 须 ≥ SLIDE+UNVEIL 值。无「死等 cap 硬切」：滑动到位后 grace 兜底。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(850));
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "SLIDE+UNVEIL grace 到点覆盖层应自动摘除（撤 grace/泵续拍 = 红）"
    );
    assert!(
        cx.debug_bounds("pdf-switch-overlay").is_none(),
        "覆盖层元素随会话摘除（移除帧同帧重绘，无残留遮罩）"
    );
}

/// **判别 D-switch-reduce-motion：reduce_motion 下不建覆盖层（直切）**——`begin_switch_overlay`
/// 首查 `cx.reduce_motion()`，与 slider/键盘直切语义一致（无覆盖层、无 on_next_frame 续拍）。
/// 判别 = 撤 reduce_motion 门 → 翻转后覆盖层在场（活跃）→ 红。
#[gpui::test]
async fn switch_reduce_motion_skips_overlay(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host(cx);
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, vcx| {
            vcx.set_reduce_motion(true);
            v.set_page_mode(PageMode::Facing, vcx);
        });
    });
    let active = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active,
        "reduce_motion 下切换应直切（不建覆盖层）——撤 reduce_motion 门 = 红"
    );
}

/// **A1 判别（K201/反假绿）：就绪谓词=「服务目标当前密度」的 cover，旧密度 cover 不得
/// 触发早退摘罩**。4 页正方形（1200×1200pt）1000×700 视口：连续页宽 = `base_w`(840) →
/// 密度 `render_scale(840,1,1200)=0.7`（< MAX_RENDER_SCALE cap）；Facing cell_w≈479.5 →
/// 密度 `render_scale(479.5,1,1200)=0.5`（钳下限）——两密度可判别（K177：期望值由
/// `render_scale` 公式推导，非拍脑袋）。撤谓词收紧（任一档 base is_some 即就绪）→ 注入
/// 旧密度 cover 即满足 `switch_body_base` → overlay 立即摘 → 红。
#[gpui::test]
async fn switch_ready_requires_new_density_cover(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 翻转前：捕获「连续（旧）密度」作为旧密度 cover_scale 注入用。数值演算：
    //   continuous page_card_display_w = page_width()=snap(840×1,1)=840、dim0.0=1200
    //   → render_scale(840,1,1200)=clamp(0.7,0.5,min(1.5,16)=1.5)=0.7
    let old_cscale = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0)
    });
    // 真实翻转 Continuous→Facing：建轻过渡覆盖层。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    // 等若干帧让 Facing 布局装配（switch_visible_band 帧 2+ 才 Some）——期间无任何 cover，
    // 就绪恒 false（时序陷阱：Facing 首帧 band None 靠 cap，A1 不加额外帧）。
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 注入**旧密度** cover（全带页：0..dims）：overlay 有图了，但就绪（服务 Facing 当前密度）
    // 仍恒 false → 多帧后覆盖层依旧在场。
    let old_img = render_image_from_bgra(vec![0x21; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].cover = Some(old_img.clone());
                v.slots[p].cover_scale = old_cscale;
            }
        });
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let active = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        assert!(
            active,
            "旧密度 cover 不得触发早退摘罩（就绪=服务当前密度 cover；撤 A1 就绪收紧 = 红）"
        );
    }
    // 注入**新密度** cover（= 当前 Facing 密度 render_scale(page_card_display_w(0),sf,dims[0].0)）
    // → 目标带全部页服务当前密度 → 下帧摘罩。
    let (new_cscale, n) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
            v.dims.len(),
        )
    });
    assert!(
        (new_cscale - old_cscale).abs() > 0.1,
        "前置：新旧密度须可判别（new={new_cscale:.3} old={old_cscale:.3}——夹具/几何变化则重推密度）"
    );
    let new_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(new_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    // Path-K：先推过 SLIDE（400ms）让滑动到位（progress ≥ 1）——就绪谓词只是「早退」
    // 阈值，滑动未到位不摘（撤 progress_full 门 = 该帧就摘 = 红）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(420));
    // 下帧摘罩（headless「refresh 排的帧有时不跑」→ 循环推进直到某帧真跑、状态已移除）。
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "新密度 cover 全部在位 + 滑动到位 → 就绪摘罩（撤 A1 就绪收紧 = 红）"
    );
}

/// **A1 判别：只注 thumb（无 cover）→ 就绪恒 false → 覆盖层 hold 到 cap**。全带页注入
/// thumb（每页 `switch_body_base` 有图、宁糊不白），但就绪谓词要求「cover 服务当前密度」
/// → 恒 false。判别 = 撤谓词收紧（任一档 base is_some 即就绪）→ thumb 也算 base → 立即摘
/// → 红。
#[gpui::test]
async fn switch_ready_thumb_only_holds_to_cap(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // **翻转前**给全带页注入 thumb（无 cover）：`begin_switch_overlay` 捕捉时读侧底图链即
    // 有 thumb（overlay 页 0 内容 = thumb 图，宁糊不白），但就绪谓词 = cover 服务当前密度
    // → 翻转后恒 false。
    let img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
        let (active, p0_img) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            (v.switch_overlay_active(), v.switch_overlay_page_image(0))
        });
        assert!(
            active,
            "只 thumb 无 cover → 就绪恒 false（就绪=cover 服务当前密度；撤 A1 = thumb 即摘 = 红）"
        );
        assert!(
            p0_img.is_some(),
            "thumb 宁糊不白：overlay 页 0 应有图（非纸白）"
        );
    }
}

/// **A2 判别：cap 自 96ms 提升到 400ms——advance 100ms 仍活跃、advance 至新 cap+余量才摘**。
/// thumb-only（全带注 thumb、无 cover）→ 就绪恒 false → 唯一摘罩通道是 cap。判别 = cap 未
/// 提升（96ms）→ 100ms 即摘 → 红（同步既有 `switch_overlay_shows_image_...` 的 advance 断言）。
#[gpui::test]
async fn switch_hold_cap_extends_beyond_96ms(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let img = render_image_from_bgra(vec![0x32; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    // advance 100ms → dt=100 < SLIDE(400) → 覆盖层仍活跃（滑动未到位；旧 cap=96ms 则
    // 此帧已摘 = 红）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    let _ = cx.refresh();
    cx.run_until_parked();
    let active_at_100 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_at_100,
        "advance 100ms（< SLIDE 400ms）覆盖层应仍活跃（cap 未提升 = 红）"
    );
    // advance 到 SLIDE+UNVEIL 余量（100+750=850 > 800）→ grace 到点摘罩。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(750));
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "advance 超 SLIDE+UNVEIL(800ms) 覆盖层应自动摘除（撤 grace/to_rect 活求 = 红）"
    );
}

/// **A3 判别：pump 续拍 merge 新带页进 overlay——Facing→Continuous 时新带含旧带外页，
/// 帧 2+ 后 `switch_overlay_pages()` 覆盖新带全部页（含旧带外页）**。10 页竖长页
/// （600×1200pt）：Facing 首屏带 = 行 0 仅页 0-1（cell_h≈959>视口 700）；Continuous
/// keep_window(±MARGIN=3) = [0,3] → 新带含旧带外页 {2,3}（K177：几何由
/// `switch_visible_band_for_test` 实算、不自揣测）。判别 = 撤 pump merge → 新带页不在
/// overlay → 红。
#[gpui::test]
async fn switch_overlay_covers_new_band_pages(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(600.0, 1200.0); 10]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 先进 Facing、pump 使布局装配，捕获 from（Facing）带。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let old_band = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_visible_band_for_test(PageMode::Facing)
    });
    let (os, oe) = old_band.expect("Facing 布局装配后带应可算");
    // Facing→Continuous 翻转：建 overlay（from 带 = Facing），pump 帧 2+ 触发 A3 merge。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (new_band, pages, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_visible_band_for_test(PageMode::Continuous),
            v.switch_overlay_pages(),
            v.switch_overlay_active(),
        )
    });
    assert!(active, "无 cover → 覆盖层应仍 hold（断言窗口在场）");
    let (ns, ne) = new_band.expect("切换后 Continuous 新带应可算");
    for p in ns..=ne {
        assert!(
            pages.contains(&p),
            "overlay 应含新带页 {p}（A3 merge；撤 A3 = 新进页不在册 = 红）"
        );
    }
    let outside: Vec<usize> = (ns..=ne).filter(|&p| p < os || p > oe).collect();
    assert!(
        !outside.is_empty(),
        "前置：Continuous 新带应含 Facing 旧带外页（判别有意义）——old={old_band:?} new={new_band:?}"
    );
    for p in outside {
        assert!(
            pages.contains(&p),
            "旧带外页 {p} 应被 A3 merge 进 overlay（撤 A3 = 红）"
        );
    }
}

/// **Path-K 诊断（Facing→Continuous 闪帧，2026-12-02 用户新报）**：合成夹具逐帧采样，
/// 断言「无任何闪帧」——①slide 期每个与窗口相交的 overlay 页必有图（img=None = 纸白占位）；
/// ②摘罩帧目标（Continuous）带每页须服务当前密度（旧 Facing 封面被拉伸 = 切换糊）。
/// 无 pdfium（worker=None）→ 手工注入封面模拟真实 app 已调度态：Facing 带 + 邻近带为
/// Facing 密度 cover（app 长期双页态的真实缓存）；`set_page_mode(Continuous)` 后 pump 若干
/// 帧（simulate worker 已把 Continuous 带的新密度 cover 排到位），观察摘罩帧是否服务密度。
/// DIAG 打印汇总；判别 = 撤 ready 谓词 / page_base_chain 单源导致摘罩过早 / img 纸白。
/// 修复（2026-12-02）：A3 在 `restore_pending` 未落地首帧跳过（旧滚动算出非目标带无图页 →
/// 纸白），white_frames 恒空。
#[gpui::test]
async fn facing_to_continuous_no_flash_frames(cx: &mut TestAppContext) {
    // 40 页 A4，视口 1000×700，sf=1（Facing cell≈479、连续 page_width≈840 → 密度可判别）。
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 进 Facing、装配布局、滚到第 20 页（中间页）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (fb, fdens) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let band = v.switch_visible_band_for_test(PageMode::Facing);
        let d = if let Some(&(s, _)) = band.as_ref() {
            v.dims
                .get(s)
                .map(|dim| render_scale(v.page_card_display_w(s), v.scale_factor, dim.0))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        (band, d)
    });
    let (fs, fe) = fb.expect("Facing 布局装配后带应可算");
    eprintln!("[DIAG] facing band=({fs},{fe}) density={fdens:.3}");
    // 注入 Facing 密度 cover：带 + 邻近 ±6 页（模拟双页态真实调度窗已缓存）。
    let fimg = render_image_from_bgra(vec![0x41; 4 * 8 * 8], 8, 8).expect("Facing 封面");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| {
                let lo = fs.saturating_sub(6);
                let hi = (fe + 6).min(v.dims.len());
                for p in lo..hi {
                    v.slots[p].cover = Some(fimg.clone());
                    v.slots[p].cover_scale = fdens;
                }
            });
    });
    // 真实翻转 Facing→Continuous：建轻过渡覆盖层。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    // DIAG：翻转后立即读 restore_pending / reading_progress（验证 restore 是否被设置）。
    cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        eprintln!(
            "[DIAG] after flip: page_mode={:?} restore_pending={:?} reading_progress={:?} scroll_y={:.0}",
            v.page_mode(),
            v.restore_pending,
            v.reading_progress(),
            f32::from(-v.scroll.offset().y)
        );
    });
    // 逐帧泵 + 采样（slide 期，帧起始 Continuous 封面尚未回填，只有 Facing 封面在位）；
    // fr==6（~200ms，滑动中段）注入 Continuous 带新密度 cover（模拟 worker 已就位）。
    let mut white_frames: Vec<String> = Vec::new();
    let mut removed = false;
    let mut removed_at = 0usize;
    let mut uncover_ok = true;
    let mut uncover_detail = String::new();
    let mut injected = false;
    for fr in 0..48 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(33));
        let _ = cx.refresh();
        cx.run_until_parked();
        if fr == 6 && !injected {
            injected = true;
            let cimg =
                render_image_from_bgra(vec![0x51; 4 * 8 * 8], 8, 8).expect("Continuous 封面");
            cx.update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .update(cx, |v, _cx| {
                        if let Some((bs, be)) =
                            v.switch_visible_band_for_test(PageMode::Continuous)
                        {
                            let d = render_scale(
                                v.page_card_display_w(bs),
                                v.scale_factor,
                                v.dims[bs].0,
                            );
                            for p in bs..=be {
                                v.slots[p].cover = Some(cimg.clone());
                                v.slots[p].cover_scale = d;
                            }
                        }
                    });
            });
        }
        let (active, white) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let white: Vec<usize> = v
                .switch_overlay_pages()
                .iter()
                .filter(|p| {
                    v.switch_overlay_page_image(**p).is_none()
                        && v.switch_overlay_page_rect(**p).map_or(false, |r| {
                            r.x < 1000.0 && r.x + r.w > 0.0 && r.y < 700.0 && r.y + r.h > 0.0
                        })
                })
                .copied()
                .collect();
            if fr == 0 {
                let cband = v.switch_visible_band_for_test(PageMode::Continuous);
                let rows: Vec<String> = v
                    .switch_overlay_pages()
                    .iter()
                    .map(|p| {
                        format!(
                            "p{p}:img={} f={:?} t={:?} cur={:?}",
                            v.switch_overlay_page_image(*p).is_some(),
                            v.switch_overlay_page_from_rect(*p),
                            v.switch_overlay_page_to_rect(*p),
                            v.switch_overlay_page_rect(*p),
                        )
                    })
                    .collect();
                eprintln!(
                    "[DIAG] fr=0: active={} cband={cband:?} scroll_y={:.0} pw={:.0} tops20={:?} total={:.0} disp_h20={:.0} scroll_bounds={:?} rows: {}",
                    v.switch_overlay_active(),
                    f32::from(-v.scroll.offset().y),
                    v.page_width(),
                    v.page_tops.get(20),
                    v.total_height,
                    display_height(v.dims[20], v.page_width()),
                    v.scroll.bounds(),
                    rows.join(" | ")
                );
            }
            (v.switch_overlay_active(), white)
        });
        if !active && !removed {
            removed = true;
            removed_at = fr;
            // 摘罩帧：目标带是否全部服务当前密度。
            let (bad, d) = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                if let Some((bs, be)) = v.switch_visible_band_for_test(PageMode::Continuous) {
                    let d = render_scale(
                        v.page_card_display_w(bs),
                        v.scale_factor,
                        v.dims[bs].0,
                    );
                    let bad: Vec<usize> = (bs..=be)
                        .filter(|&p| {
                            let s = &v.slots[p];
                            !(s.cover.is_some() && (s.cover_scale - d).abs() <= 1e-4)
                        })
                        .collect();
                    (Some(bad), d)
                } else {
                    (None, 0.0)
                }
            });
            if let Some(bad) = bad {
                if !bad.is_empty() {
                    uncover_ok = false;
                    uncover_detail =
                        format!("摘罩帧目标带未服务 Continuous 密度 pages={bad:?} density={d:.3}（旧 Facing 封面被拉伸=闪糊）");
                    eprintln!("[DIAG] @fr={fr} UNCOVER-FLASH: {uncover_detail}");
                } else {
                    uncover_detail =
                        format!("摘罩帧目标带全部服务 density={d:.3}，OK");
                    eprintln!("[DIAG] @fr={fr} uncover OK：{uncover_detail}");
                }
            }
        } else if !white.is_empty() {
            white_frames.push(format!("fr{fr}:p{white:?}"));
            // DIAG：白页的 cur 与当前 Continuous 滚动偏移（验证确实是「A3 在 restore 前按旧
            // 滚动 merge 的非目标带页」）。
            let probe = cx.update(|_w, cx| {
                let v = holder.borrow().as_ref().unwrap().read(cx);
                let sc = f32::from(-v.scroll.offset().y);
                let p5 = v.switch_overlay_page_rect(5);
                let p6 = v.switch_overlay_page_rect(6);
                (sc, p5, p6)
            });
            eprintln!(
                "[DIAG] @fr={fr} white={white:?} scroll_y={:.0} p5cur={:?} p6cur={:?}",
                probe.0, probe.1, probe.2
            );
        }
    }
    eprintln!(
        "[DIAG] Facing→Continuous fs={fs} fe={fe} fdens={fdens:.3} removed_at≈{removed_at} \
         white_frames={white_frames:?} {uncover_detail}"
    );
    assert!(removed, "覆盖层应最终摘除（grace/就绪）");
    assert!(
        white_frames.is_empty(),
        "slide 期不应出现与窗口相交的纸白 overlay 页（宁糊不白）：{white_frames:?}"
    );
    assert!(uncover_ok, "{uncover_detail}");
}

/// **正式回归（原诊断红测改造，2026-12-02）：Facing→Continuous「位置抖动/重影/对不齐」**。
///
/// 真机时序 = `ensure_window` 顶部 `pump_switch_overlay`（ensure.rs:16）**先**于
/// `apply_restore_pending`（ensure.rs:202）→ 翻转**首帧** overlay 的 `to_rect` 若按**旧 Facing
/// 滚动**算（撤修复），`cur = mix(from,to_stale,s)` 滑向错误远端（本夹具 ≈+17061px），restore
/// 落地后次帧 `to` 校正、`cur` 非单调回跳 ≈−329px → 同一页在 overlay 与 body 两处错位显示
/// ≈1 帧 = **重影/对不齐碎闪**。
///
/// 修复（2026-12-02）：pump 在 `restore_pending` 置位期用**投影滚动**
/// （`switch.rs::restore_target_scroll_y`，与 `apply_restore_pending` 连续分支逐式一致）算每页
/// `to`/可见带 → 翻转首帧 overlay 几何 == 落地后 body 几何，全程 `cur` 单调、零错位帧。
///
/// 合成夹具 worker=None → `ensure_window` 在 restore 之前提前 return（ensure.rs:104）→ restore
/// 永不自动落地。本测试**手工复刻真机时序**：翻转后第 1 帧泵完（`restore_pending` 仍置位）注入
/// `apply_restore_pending` 连续分支同款滚动（镜像 ensure.rs：`sy = top[page] + frac·disp_h`，
/// clamp `total_height`）**并清 `restore_pending`**，逐帧采样每 overlay 页 `from/to/cur`。
///
/// 断言（每帧、每可见页）：
/// ① `to.y` 与「body 期望 y」（该页在连续布局按投影/当前滚动的显示 y =
///    `snap(page_tops[p] + sy, sf) − 2·sy`，与 body `build_visible_page_cards` 放置公式同源、
///    独立于 overlay getter——K153 防镜像假绿）偏差 ≤ 2px——撤修复（`to` 首帧回旧滚动
///    ≈+17061px）= 偏差 >2px = 红（判别式）。
/// ② `cur.y` 沿 from→to 方向逐帧单调（非回跳）且不得越出 [from,to] 段——撤修复（`cur` 先向
///    stale-to 滑、被正确 `to` 拉回 ≈−329px）= 红。
/// ③ 滑动到位后 `cur.y` 收敛到 `to.y` == body 期望 y（摘罩即 body 位置、零跳）。
#[gpui::test]
async fn facing_to_continuous_position_jitter_diag(cx: &mut TestAppContext) {
    // 40 页 A4（与 no_flash 同口径），视口 1000×700，sf=1。
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 滚到中间页（第 20 页 = index 19）顶对齐。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 翻转前捕获：Facing 当前滚动 + 连续分支 restore 目标滚动（镜像 ensure.rs 连续分支，
    // 与 switch.rs `restore_target_scroll_y` 同式——body 期望 y 的滚动真值）。
    let (sy_facing, sy_target) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let sy_facing = f32::from(-v.scroll.offset().y);
        let (page, frac, _z) = v.reading_progress().expect("Facing 阅读进度");
        let k = page.min(v.dims.len().saturating_sub(1));
        let disp_h = display_height(v.dims[k], v.page_width()).max(1.0);
        let top = v.page_tops.get(k).copied().unwrap_or(0.0);
        let sy_target = (top + frac.clamp(0.0, 1.0) * disp_h).min(v.total_height.max(0.0));
        (sy_facing, sy_target)
    });
    assert!(
        (sy_target - sy_facing).abs() > 1000.0,
        "前置：Facing→Continuous restore 投影滚动应显著移动（判别有意义）Δ={:.0}px",
        sy_target - sy_facing
    );
    // 真实翻转 Facing→Continuous（建 overlay + `set_page_mode` 置 restore_pending）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    {
        let pending = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .restore_pending
                .is_some()
        });
        assert!(
            pending,
            "前置：阅读翻转必须置 restore_pending（修复作用相；撤修复首帧 to 回旧滚动的判别依赖它）"
        );
    }
    // 逐帧泵 + 采样（33ms/帧，slide 400ms → ~12 帧滑动 + grace）。
    // fr=0 泵完（restore_pending 仍置位）后注入 restore 滚动**并清 restore_pending**——复刻
    // 真机「pump 先于 apply_restore_pending」两相：置位相（修复用投影滚动）+ 落地相（pump
    // 回落当前滚动 == 投影值）。
    let mut injected = false;
    let mut prev_cur: std::collections::HashMap<usize, f32> = Default::default();
    let mut to_dev: Vec<(usize, usize, f32, f32, f32)> = Vec::new(); // (fr, p, |Δ|, to.y, body)
    let mut backtracks: Vec<(usize, usize, f32)> = Vec::new(); // (fr, p, curΔ)
    let mut out_of_seg: Vec<(usize, usize, f32)> = Vec::new(); // (fr, p, cur.y)
    let mut slid_to_end = false; // 有 from≠to 的页实际滑到位（防断言真空）
    let mut completed = false;
    for fr in 0..30 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(33));
        let _ = cx.refresh();
        cx.run_until_parked();
        // 本帧泵已跑 → 采样本帧 overlay 几何（fr=0 读取正是在注入之前 = 修复作用相）。
        let active = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            // 期望滚动：restore_pending 仍置位 → 投影滚动（修复用它）；已清 → 当前真实滚动
            //（== 投影值，两相同几何）。
            let expected_sy = if v.restore_pending.is_some() {
                sy_target
            } else {
                f32::from(-v.scroll.offset().y)
            };
            for p in v.switch_overlay_pages() {
                let (Some(frm), Some(t), Some(c)) = (
                    v.switch_overlay_page_from_rect(p),
                    v.switch_overlay_page_to_rect(p),
                    v.switch_overlay_page_rect(p),
                ) else {
                    continue;
                };
                // ① to.y vs body 期望 y：独立于 overlay 的 body 放置公式（continuous.rs
                // `build_visible_page_cards`：DOM top = snap(top_base+sy)−sy，视觉再加
                // 滚动容器平移 offset.y=−sy → 显示 y = snap(page_tops+sy)−2·sy）。
                let top_y = v.page_tops.get(p).copied().unwrap_or(0.0);
                let body_y =
                    crate::pdf::layout::snap_to_device(top_y + expected_sy, v.scale_factor)
                        - 2.0 * expected_sy;
                let dev = (t.y - body_y).abs();
                if dev > 2.0 {
                    to_dev.push((fr, p, dev, t.y, body_y));
                }
                // ② cur 单调性：沿 from→to 方向推进、不得反向回跳 >2px（to==from 页应静止）。
                if let Some(&pc) = prev_cur.get(&p) {
                    let dir = (t.y - frm.y).signum();
                    let delta = c.y - pc;
                    let backtrack = if dir > 0.0 {
                        delta < -2.0
                    } else if dir < 0.0 {
                        delta > 2.0
                    } else {
                        delta.abs() > 2.0
                    };
                    if backtrack {
                        backtracks.push((fr, p, delta));
                    }
                }
                // ③ cur 不得越出 [from,to] 滑动段（±2px，防滑向错误远端"重影"）。
                let lo = frm.y.min(t.y) - 2.0;
                let hi = frm.y.max(t.y) + 2.0;
                if c.y < lo || c.y > hi {
                    out_of_seg.push((fr, p, c.y));
                }
                // ④ 有 from≠to 的页真正滑到位（cur 收敛到 to）→ 防断言真空。
                if (t.y - frm.y).abs() > 2.0 && (c.y - t.y).abs() <= 2.0 {
                    slid_to_end = true;
                }
                prev_cur.insert(p, c.y);
            }
            v.switch_overlay_active()
        });
        if fr == 0 && !injected {
            injected = true;
            // 复刻真机 `apply_restore_pending`（ensure.rs:202 在本帧 pump **之后**落地）：
            // 用翻转前捕获的 restore 目标滚动 `sy_target`（= restore_pending (page,frac) 的
            // 逆换算值），并清 restore_pending 镜像 apply 的 take。
            cx.update(|_w, cx| {
                holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
                    v.scroll
                        .set_offset(gpui::point(gpui::px(0.), gpui::px(-sy_target)));
                    v.restore_pending = None;
                });
            });
        }
        if !active {
            completed = true;
            break;
        }
    }
    eprintln!(
        "[DIAG] Facing→Continuous to_dev(fr,p,|Δ|,to,body)={to_dev:?} \
         backtracks(fr,p,curΔ)={backtracks:?} out_of_seg(fr,p,cur)={out_of_seg:?} \
         slid_to_end={slid_to_end} completed={completed}"
    );
    assert!(completed, "覆盖层应最终摘除（grace 到点）");
    assert!(
        slid_to_end,
        "滑动应真实发生（from≠to 页收敛到 to）——测试不应真空"
    );
    assert!(
        to_dev.is_empty(),
        "每帧每页 `to.y` 必须与 body 期望 y 偏差 ≤2px（重影/对不齐判别；撤修复首帧回旧滚动=红）：{to_dev:?}"
    );
    assert!(
        backtracks.is_empty(),
        "`cur.y` 必须沿 from→to 单调推进（非回跳判别；撤修复 cur 回跳 ≈−329px=红）：{backtracks:?}"
    );
    assert!(
        out_of_seg.is_empty(),
        "`cur.y` 不得越出滑动段 [from,to]（防滑向错误远端重影）：{out_of_seg:?}"
    );
}

/// **D3 簇 2 判别（zoom_base 马赛克接管 → overlay 宁糊不白，2026-12-02 本批修复）**：
/// `switch_body_base` 改走 `page_base_chain` 单源后，`zoom_base 非空 ∧ 无当前密度 cover` 时
/// chain.base = None（连续 body 铺马赛克）——但 overlay 覆盖层 = 不透明遮罩（盖住 body 无
/// 双影）、只能画单张整页图，**不随 chain 降级 None**，落到低于 cover 的首个在档图（中清 →
/// 缩略 → 纸白）：该页若有 mid/thumb（HEAD 旧链语义），overlay 必须有图而非纸白。本测试在
/// Facing band 页注入 zoom_base + mid（模拟用户缩放后残留 zoom_base 又切模式），断言翻转后
/// overlay 页 20 仍有图（宁糊不白）。判别 = 撤 switch_body_base 的 zoom_base 兜底（mid/thumb）
/// → overlay 页 20 返 None = 纸白 → 红。
#[gpui::test]
async fn facing_to_continuous_zoom_base_residue_degrade_white(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(793.0, 1123.0); 40]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| v.scroll_to_page(20));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let tile_img =
        render_image_from_bgra(vec![0x61; 4 * 4 * 4], 4, 4).expect("zoom_base 瓦片");
    let mid_img = render_image_from_bgra(vec![0x71; 4 * 8 * 8], 8, 8).expect("中清图");
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _cx| {
                // 模拟：缩放残留 zoom_base（马赛克）+ 中清底图，但无当前密度整页 cover。
                for p in [18usize, 19, 20, 21, 22, 23] {
                    let s = &mut v.slots[p];
                    s.zoom_base = vec![TileSlot {
                        image: tile_img.clone(),
                        x0: 0,
                        y0: 0,
                        w: 4,
                        h: 4,
                    }];
                    s.zoom_base_scale = 4.0;
                    s.mid = Some(mid_img.clone());
                    s.cover = None;
                    s.cover_scale = 0.0;
                }
            });
    });
    // 翻转 Facing→Continuous，翻转后立即取样 overlay 页 20 的 img。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let (p20_img, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.switch_overlay_page_image(20), v.switch_overlay_active())
    });
    eprintln!(
        "[DIAG] zoom_base 残留场景：active={active} p20 overlay img is_some={}（HEAD 旧链=Some(中清) / 本批 page_base_chain=本判）",
        p20_img.is_some()
    );
    assert!(
        active,
        "zoom_base 残留场景翻转后覆盖层应在场"
    );
    assert!(
        p20_img.is_some(),
        "zoom_base 接管页 overlay 也应有图（宁糊不白，中清 > 纸白）——本批 switch_body_base \
         的 zoom_base 显式降级 None 把「有图页」变纸白 = 闪（HEAD 旧链返回中清 Some）"
    );
}

/// **A4 判别：切换期交互取消 overlay（滚轮 / 鼠标按下）**。翻转建覆盖层 → 派发真实
/// `ScrollWheelEvent`（普通滚轮）→ 覆盖层取消；再翻转建新覆盖层 → `simulate_click`
/// （鼠标按下）→ 覆盖层取消。判别 = 撤 A4 取消调用点 → 交互后仍活跃 → 红。
#[gpui::test]
async fn switch_overlay_cancelled_on_wheel_and_click(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let flip = |holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
                cx: &mut VisualTestContext,
                mode: PageMode| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(mode, vcx));
        });
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let active = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        assert!(active, "真实翻转应立即有成覆盖层（前置）");
    };
    // 场景 1：普通滚轮取消。
    flip(&holder, cx, PageMode::Facing);
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_wheel = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_wheel,
        "普通滚轮应取消切换覆盖层（撤 A4 on_scroll_wheel 调用点 = 红）"
    );
    // 场景 2：鼠标按下取消（切回 Continuous 触发新覆盖层）。
    flip(&holder, cx, PageMode::Continuous);
    cx.simulate_click(gpui::point(px(500.), px(350.)), gpui::Modifiers::default());
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_click = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_click,
        "鼠标按下应取消切换覆盖层（撤 A4 on_mouse_down 调用点 = 红）"
    );
}

// ---- Path-K（2026-12-02）三态统一滑动过渡：插值/摘罩/原位升级/中断续跑/帧泵/冷页 ----

/// Path-K B2/B3 **滑动插值 + 到位后 grace 摘罩**：翻转建覆盖层，advance 中段（200ms，
/// t=0.5 → smoothstep=0.5）→ `cur(0)` 严格介于 `(from,to)` 且 ≠ 两端；`≥SLIDE+UNVEIL` 且
/// 无 cover（不就绪）→ 由像素等价静候 grace 摘。判别：撤 per-frame to-rect 活求（静态
/// from）→ `cur` 恒 == from / 无变化 = 红；撤 grace → 无 cover 永不摘 = 红。
#[gpui::test]
async fn switch_slide_interpolates_and_completes(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    // 等布局装配（帧 2+ Facing band 才 Some；pump 的 to 走活求）。
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 推进 200ms → t=0.5 → s=smoothstep=0.5；泵帧直到 pump 真把 cur 插值推进（判别 1：
    // 撤 per-frame to-rect 活求（静态 from）→ cur 恒 == from、条件永不成立 = 红）。
    advance_pump(cx, 200, 4);
    let (from, to, cur, active) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        // 以 w 轴判「真插值」（from 全宽 840 vs to 半宽 480 → cur 中途必严格介于）；
        // x/h 轴同理（from=to 的轴除外，见下方几何断言）。
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((f, t, c, v.switch_overlay_active()))
        } else {
            None
        }
    });
    assert!(active, "滑动中段（progress<1）覆盖层应仍活跃");
    // 前置：from/to 须可判别（连续全宽 vs Facing 半宽，w 差 ~480px）。
    assert!(
        (from.w - to.w).abs() > 1.0 || (from.h - to.h).abs() > 1.0,
        "前置：from/to 应可判别（from={from:?} to={to:?}）"
    );
    // 几何：`cur` = mix(from,to,0.5)——对 from≠to 的轴严格介于，from==to 的轴相等，
    // 且 cur 不得停在 from/to 端点（仍滑动中）。
    let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    let in_box = |a: f32, b: f32, m: f32| a.min(b) <= m && m <= a.max(b);
    assert!(
        strictly(from.x, to.x, cur.x)
            && in_box(from.y, to.y, cur.y)
            && strictly(from.w, to.w, cur.w)
            && strictly(from.h, to.h, cur.h),
        "中段 cur 应位于 from/to 之间（smoothstep 插值；撤活求 to = 红）from={from:?} to={to:?} cur={cur:?}"
    );
    assert!(
        cur != from && cur != to,
        "中段 cur 不得停在端点（仍滑动中）from={from:?} to={to:?} cur={cur:?}"
    );
    // 判别 2：无 cover（不就绪）→ 只有 grace 能摘（≥SLIDE+UNVEIL = 800ms，累计 850ms）。
    advance_pump(cx, 650, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "无 cover → SLIDE+UNVEIL grace 到点应摘（撤 grace = 永不摘 = 红）"
    );
}

/// Path-K **只在就绪或 grace 摘**（B2/B3/A1 组合）：①thumb-only（不就绪）在滑动到位
/// 后仍不摘（`切换先糊` 判别）；②注入就绪 cover 且**滑动未到位**（progress<1）→ 不提前
/// 摘（早退判别 = 撤 progress_full 门即红）；③滑动到位 + 就绪 → 下帧摘；④无 cover →
/// SLIDE+UNVEIL grace 摘。
#[gpui::test]
async fn switch_slide_lifts_only_at_ready_or_grace(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..v.dims.len() {
                v.slots[p].thumb = Some(img.clone());
            }
        });
    });
    let flip = |holder: &Rc<RefCell<Option<Entity<PdfViewer>>>>,
                cx: &mut VisualTestContext,
                mode: PageMode| {
        cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, vcx| v.set_page_mode(mode, vcx));
        });
        for _ in 0..3 {
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        advance_pump(cx, 200, 4); // 推进 200ms（progress<1）+ 泵帧兜底
    };
    // 场景 1：thumb-only → 滑动到位后仍不摘（t=420ms progress 满）→ grace 摘（850ms）。
    flip(&holder, cx, PageMode::Facing);
    advance_pump(cx, 220, 4); // 420ms：progress 满
    let active_420 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_420,
        "thumb-only 滑动到位后仍不应摘（就绪=cover 服务当前密度；thumb 也算就绪 = 红）"
    );
    advance_pump(cx, 430, 4); // 850ms：grace
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "thumb-only → SLIDE+UNVEIL grace 到点应摘（撤 grace = 红）"
    );
    // 场景 2：翻转回 Continuous 建新覆盖层；注入就绪 cover（progress 仍 <1）→ 不提前摘
    // （早退判别）；推满 progress → 下帧摘（< grace）。
    flip(&holder, cx, PageMode::Continuous);
    let (n, new_cscale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
        )
    });
    let ready_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(ready_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let active_pre_full = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        active_pre_full,
        "progress<1 注入就绪 cover 不得提前摘（滑动必须到位；撤 progress_full 门 = 红）"
    );
    advance_pump(cx, 300, 4); // 累计 500ms：progress 满 + 就绪 → 下帧摘
    let mut removed2 = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed2 = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed2 {
            break;
        }
    }
    assert!(
        removed2,
        "滑动到位 + 就绪 → 下帧摘罩（早于 grace；撤 A1 就绪收紧 = 红）"
    );
}

/// Path-K B3 **原位升级**：滑动中在本页槽位注入更锐封面（服务当前密度）→ pump 后
/// `switch_overlay_page_image(p)` Arc 换新（`Arc::ptr_eq` 反证 + 指向新注入图）且矩形
/// `cur` 不变（图像升级不动几何）。判别：撤 pump 的活图重读（原位升级）→ Arc 恒旧 = 红。
#[gpui::test]
async fn switch_overlay_upgrades_image_in_place(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    let old_img = render_image_from_bgra(vec![0x31; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            v.slots[0].thumb = Some(old_img.clone());
        });
    });
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (first, rect_before) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_image(0)
                .expect("页 0 初始应有 thumb 图"),
            v.switch_overlay_page_rect(0).expect("页 0 cur"),
        )
    });
    assert!(
        std::sync::Arc::ptr_eq(&first, &old_img),
        "前置：overlay 页 0 图即捕捉时读侧 thumb（同 Arc）"
    );
    let (n, new_cscale) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.dims.len(),
            render_scale(v.page_card_display_w(0), v.scale_factor, v.dims[0].0),
        )
    });
    let new_img = render_image_from_bgra(vec![0x22; 4 * 8 * 8], 8, 8).expect("测试位图");
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, _cx| {
            for p in 0..n {
                v.slots[p].cover = Some(new_img.clone());
                v.slots[p].cover_scale = new_cscale;
            }
        });
    });
    // 原位升级（不推进时钟 → t≈0、矩形不动；pump_until 兜底 headless 帧延迟执行）。
    // 条件：overlay 页 0 图 Arc 已 != 旧 thumb（图片在 pump 后原位升级）。
    let (second, rect_after) = pump_until_capture(&holder, cx, 20, |v| {
        let img = v.switch_overlay_page_image(0)?;
        if !std::sync::Arc::ptr_eq(&img, &old_img) {
            Some((img, v.switch_overlay_page_rect(0)?))
        } else {
            None
        }
    });
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "原位升级应换新 Arc（撤 pump 活图重读 = 恒旧 = 红）"
    );
    assert!(
        std::sync::Arc::ptr_eq(&second, &new_img),
        "升级后图应为在位注入的更锐 cover"
    );
    let eps = 0.5;
    assert!(
        (rect_before.x - rect_after.x).abs() < eps
            && (rect_before.y - rect_after.y).abs() < eps
            && (rect_before.w - rect_after.w).abs() < eps
            && (rect_before.h - rect_after.h).abs() < eps,
        "图像原位升级不得改变插值矩形（rect_before={rect_before:?} rect_after={rect_after:?}）"
    );
}

/// Path-K **中断续跑**（快速重切）：t=200ms 处再翻转（Facing→Continuous），共享页
/// `from_rect` 应 == 旧 overlay 的 `cur`（= mix(旧from,旧to,0.5)）——连续滑动不跳变。
/// 判别：撤中断续跑（from 重置为新态 rect）→ from_rect == mix 恒不成立 = 红。
#[gpui::test]
async fn switch_interrupted_by_reflip_resumes_from_mix(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    // 推进到 t=200ms → s=smoothstep(0.5)=0.5；泵帧直到 pump 真把 cur 插值推进（w 轴
    // from 840 vs to 480 → 中途严格介于）。
    advance_pump(cx, 200, 4);
    let (from0, to0, cur0, active) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((f, t, c, v.switch_overlay_active()))
        } else {
            None
        }
    });
    assert!(active, "t=200ms 覆盖层应仍活跃（progress<1）");
    // 再翻转回 Continuous → 中断续跑：shared 页 from_rect == 旧 cur（= mix 0.5）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Continuous, vcx));
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let new_from = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_from_rect(0)
            .expect("重切后页 0 from")
    });
    for (a, b, name) in [
        (cur0.x, new_from.x, "x"),
        (cur0.y, new_from.y, "y"),
        (cur0.w, new_from.w, "w"),
        (cur0.h, new_from.h, "h"),
    ] {
        assert!(
            (a - b).abs() < 1e-3,
            "重切共享页 from_rect 应 == 旧 cur（mix(旧from,旧to,0.5)）：{name} {a} vs {b}"
        );
    }
    // 显式复核 mix(0.5) 期望值（K177：smoothstep(0.5)=0.5，期望由公式推导）。
    let exp = |a: f32, b: f32| a + (b - a) * 0.5;
    assert!(
        ((from0.x + (to0.x - from0.x) * 0.5) - new_from.x).abs() < 1e-3
            && ((from0.y + (to0.y - from0.y) * 0.5) - new_from.y).abs() < 1e-3
            && ((from0.w + (to0.w - from0.w) * 0.5) - new_from.w).abs() < 1e-3
            && ((from0.h + (to0.h - from0.h) * 0.5) - new_from.h).abs() < 1e-3,
        "期望值公式复核：new_from 应 == mix(from,to,0.5)（exp x={}）",
        exp(from0.x, to0.x)
    );
}

/// Path-K K222 **帧源保证**：无任何输入（不派发交互），仅 advance 时钟 + refresh 帧泵 →
/// 覆盖层最终摘除（滑动到位 + grace 到点收敛）。判别：删 pump 的 `on_next_frame` 续拍 →
/// 静止窗无下一帧源、过渡永不收敛（headless 以 refresh 驱动逼近，生产路径靠帧泵） = 红。
#[gpui::test]
async fn switch_frame_source_completes_without_input(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active0 = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(active0, "翻转后覆盖层应活跃（无输入也由帧泵续拍）");
    // 无输入：仅 advance 到 grace 超点 + 帧泵推进。
    advance_pump(cx, 850, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(
        removed,
        "无输入 + advance → 帧泵推进终摘（SLIDE+UNVEIL grace；删 on_next_frame = 红）"
    );
}

/// Path-K B4 **冷页纸白兜底（非白卡）**：冷页（任何档都无图）overlay `img = None`，渲染
/// 层走 `pdf-switch-ph-{page}` 占位且实际底色 = `placeholder_paper_bg`（与 body 占位同源
/// 纸色，非纯白卡）。判别：改回硬白卡（非 paper）→ 渲染层观测色断言红（K173 反假绿）。
#[gpui::test]
async fn switch_cold_pages_show_paper_not_white(cx: &mut TestAppContext) {
    let (holder, cx) = open_paged_host_pages(cx, vec![(1200.0, 1200.0); 4]);
    cx.update(|w, _w| w.set_scale_factor(1.0));
    // 不注入任何底图 → 全部冷页。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_page_mode(PageMode::Facing, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let p0_img = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_page_image(0)
    });
    assert!(
        p0_img.is_none(),
        "冷页任何档都无图 → overlay img None（纸白兜底）"
    );
    let _ = cx.refresh();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("pdf-switch-ph-0").is_some(),
        "冷页覆盖层应渲染纸白占位元素 pdf-switch-ph-0"
    );
    let ph = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .obs
            .last_placeholder_paper
            .get()
    });
    let paper = crate::view::render::placeholder_paper_bg(None);
    assert!(
        ph.is_some() && ph.unwrap() == paper,
        "冷页占位底色须为 placeholder_paper_bg（body 同源纸色，非硬白卡；K173 反假绿）ph={ph:?} paper={paper:?}"
    );
}

/// Path-K B6（P1）**网格退出保留缓存**：进网格等可视带全部 FULL 卡落地 → 记录
/// `grid_bytes`/FULL 页集；退出 → `grid_bytes > 0 && grid_thumbs 非空 && pending_grid 空`；
/// 重入 → `grid_dispatch_order` **不含**任何退出保留的 FULL 卡（命中缓存零重派）。
/// 判别：恢复退出清空（`clear_grid_resources`）→ 重入必然重派（FULL 页重现于 dispatch
/// order）= 红。
#[gpui::test]
async fn grid_enter_exit_keeps_thumb_cache(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 等可视带全部 FULL 卡落地（idle 全清升级；同 grid_idle_upgrade 轮询姿势）。
    let full_bucket = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        grid_bucket_width(v.grid_card_width())
    });
    let mut all_full = false;
    for _ in 0..240 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = cx.refresh();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        all_full = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let b = v.grid_scroll.bounds();
            let l = grid_layout(
                &v.dims,
                GRID_CARD_WIDTH,
                GRID_GAP,
                GRID_PADDING,
                b.size.width.as_f32(),
            );
            let off = f32::from(-v.grid_scroll.offset().y);
            let mut ok = true;
            if let Some((s, e)) = grid_visible_range(&l, off, b.size.height.as_f32()) {
                for p in s..=e {
                    if !v
                        .grid_thumbs
                        .get(&p)
                        .is_some_and(|t| t.bucket == full_bucket)
                    {
                        ok = false;
                    }
                }
            } else {
                ok = false;
            }
            ok
        });
        if all_full {
            break;
        }
    }
    assert!(all_full, "进网格 240 帧内可视带应全部升级到全清桶");
    let (exit_bytes, exit_full_pages) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let full: Vec<usize> = v
            .grid_thumbs
            .iter()
            .filter(|(_, t)| t.bucket == full_bucket)
            .map(|(&p, _)| p)
            .collect();
        (v.grid_bytes, full)
    });
    assert!(
        exit_bytes > 0 && !exit_full_pages.is_empty(),
        "前置：应有 FULL 卡缓存"
    );
    // 退出网格 → 紧凑（保留）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let (thumbs, pending, bytes) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.grid_thumbs.len(), v.pending_grid.len(), v.grid_bytes)
    });
    assert!(
        thumbs > 0 && bytes > 0,
        "退出网格应保留网格缩略图缓存（B6 P1；恢复清空 = 红）thumbs={thumbs} bytes={bytes}"
    );
    assert_eq!(pending, 0, "退出网格应清空在途网格请求");
    // 重入网格：退出保留的 FULL 卡不得重派。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    // 推进若干帧让重入的正常调度发生（观测 dispatch_order 是否重派缓存页）。
    for _ in 0..7 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let dispatch = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.obs.grid_dispatch_order.clone()
    });
    let redispatch: Vec<usize> = dispatch
        .iter()
        .copied()
        .filter(|p| exit_full_pages.contains(p))
        .collect();
    assert!(
        redispatch.is_empty(),
        "退出保留的 FULL 卡重入不得重派（B6 P1；恢复清空 → 全重派 = 红）redispatch={redispatch:?} 保留={exit_full_pages:?}"
    );
}

/// Path-K B5 **滑动从阅读矩形到网格格**（进网格）：`from_rect(p) == 阅读态 rect`
/// （切换前 Continuous 矩形）；progress→1（滑动到位）→ `cur == grid cell（Toolbar + 入口
/// 滚动偏移，K177 手算同式）`。判别：撤进网格 capture → from_rect 无/不为阅读矩形 = 红；
/// 撤网格 cell 几何 → cur 不等于手算格位 = 红。
#[gpui::test]
async fn grid_slide_animates_from_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 进网格已发生（open_grid_host_fixture 内含 enter_grid；t≈0 滑动刚起步）：
    // from_rect(0) == 切换前阅读（Continuous）rect。
    let (from0, reading0, active) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_from_rect(0).expect("页 0 from"),
            v.switch_page_rect_for_test(PageMode::Continuous, 0)
                .expect("页 0 阅读 rect"),
            v.switch_overlay_active(),
        )
    });
    assert!(active, "进网格滑动应活跃（t≈0 progress<1）");
    let eps = 2.0;
    assert!(
        (from0.x - reading0.x).abs() < eps
            && (from0.y - reading0.y).abs() < eps
            && (from0.w - reading0.w).abs() < eps
            && (from0.h - reading0.h).abs() < eps,
        "进网格 from_rect(0) 应 == 阅读态 rect（撤网格 capture = 红）from={from0:?} reading={reading0:?}"
    );
    // 推满滑动（t→0.9975，cur≈to，但未到 grace/就绪摘罩窗口）→ cur == 网格格位手算。
    // （pump_until 兜底 headless 帧延迟执行：每次读当前真实几何 + 待 cur 收敛到格位。）
    advance_pump(cx, 399, 4);
    let (cur0, expected) = pump_until_capture(&holder, cx, 20, |v| {
        let cur = v.switch_overlay_page_rect(0)?;
        // 手算（K177）：cell_rect(0) 内容坐标 + GridToolbar 高 + 网格滚动偏移（entry_off
        // 已消费 = -grid_scroll.offset().y）。
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (cx0, cy, cw, ch) = l.cell_rect(0)?;
        let off_y = v.grid_scroll.offset().y.as_f32();
        let expected = crate::pdf::layout::Rect {
            x: cx0,
            y: cy + GRID_TOOLBAR_H + off_y,
            w: cw,
            h: ch,
        };
        if (cur.x - expected.x).abs() < eps
            && (cur.y - expected.y).abs() < eps
            && (cur.w - expected.w).abs() < eps
            && (cur.h - expected.h).abs() < eps
        {
            Some((cur, expected))
        } else {
            None
        }
    });
    assert!(
        (cur0.x - expected.x).abs() < eps
            && (cur0.y - expected.y).abs() < eps
            && (cur0.w - expected.w).abs() < eps
            && (cur0.h - expected.h).abs() < eps,
        "滑动到位 cur(0) 应 == 网格格位（Toolbar+entry_off 手算；撤网格 cell 几何 = 红）\ncur={cur0:?}\nexpected={expected:?}"
    );
}

/// Path-K **进网格滑动中滚轮/点卡即取消**：进网格建覆盖层（活跃）→ 派发真实网格滚轮
/// → 取消；重进建新覆盖层 → 点卡 → 取消。判别：撤 B7 取消调用点（render/grid.rs
/// on_mouse_down + on_scroll_wheel 既有）→ 交互后仍活跃 = 红。真实夹具（网格事件链路
/// 需真实 worker 管线；合成 viewer 无 worker → ensure_window_grid 早退、B7 兜底不生效）。
#[gpui::test]
async fn grid_scroll_or_click_cancels_transition(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 进网格刚发生（t≈0 滑动）→ 覆盖层应活跃（前置）。
    let active_enter = pump_until_capture(&holder, cx, 20, |v| {
        if v.switch_overlay_active() {
            Some(())
        } else {
            None
        }
    });
    let _ = active_enter;
    // 场景 1：普通网格滚轮 → 取消（on_scroll_wheel 顶部 cancel；事件先到网格内容监听）。
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: gpui::point(px(500.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_wheel = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_wheel,
        "进网格滑动中滚轮应取消覆盖层（撤 B7/on_scroll_wheel = 红）"
    );
    // 场景 2：退网格再进网格建新覆盖层 → 点卡 → 取消（B7 render/grid.rs on_mouse_down）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(true, vcx));
    });
    for _ in 0..3 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_enter2 = pump_until_capture(&holder, cx, 20, |v| {
        if v.switch_overlay_active() {
            Some(())
        } else {
            None
        }
    });
    let _ = active_enter2;
    let c0 = cx
        .debug_bounds("pdf-grid-item-0")
        .expect("网格卡 0 应在场")
        .center();
    cx.simulate_click(c0, gpui::Modifiers::default());
    for _ in 0..2 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let active_after_click = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(
        !active_after_click,
        "进网格滑动中点卡应取消覆盖层（撤 B7 grid on_mouse_down = 红）"
    );
}

// ---- Path-K delta（2026-12-02）退出网格也滑动：toggle / 双击卡 ----

/// Path-K **toggle 退出网格滑动回阅读**：进网格 → 等 FULL 卡 → `set_grid_mode(false)`
/// （状态栏/快捷键 toggle 内部即此）→ 退出过渡建立、`from==网格卡 rect`（K177 手算）、
/// advance 中段 `cur∈(from,to)\端点`、终态（grace）摘罩。判别：撤 toggle 捕获（退出硬切、
/// 不建 overlay）→ 本章全部 `switch_overlay_page_*` 访问 None → pump_until 超时 = 红。
#[gpui::test]
async fn grid_exit_toggle_slides_to_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 等 FULL 卡落地（退出滑动的前提：网格 from 有图）。
    pump_until(&holder, cx, 240, |v| !v.grid_thumbs.is_empty());
    // 推过入场过渡的 grace（SLIDE+UNVEIL=800ms）让入场 overlay 摘除——否则退出捕获的
    // 「中断续跑」会取入场 overlay 的 cur（≈阅读位）当 from，测不到「网格卡 from」。
    advance_pump(cx, 850, 4);
    assert!(
        cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "前置：应在网格"
    );
    let entry_done = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .switch_overlay_active()
    });
    assert!(!entry_done, "前置：入场过渡应已摘罩（静置 850ms）");
    // toggle 退出（等效 toggle_grid 的 set_grid_mode(false)）。
    cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, vcx| v.set_grid_mode(false, vcx));
    });
    // 退出过渡应建立：页 0 from=网格卡 rect、to=阅读旧位 rect。用**实时阅读 rect**
    // （`switch_page_rect_for_test`，与 pump 同式）作目标判定 + 泵帧兜底 headless 延迟；
    // 夹具 base_w 首个阅读帧才 refit 到容器宽 → 以「to 收敛到实时值」替代固定期望免假跳。
    let (from0, to0) = pump_until_capture(&holder, cx, 40, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let exp = v.switch_page_rect_for_test(PageMode::Continuous, 0)?;
        let eps = 3.0;
        if (t.w - f.w).abs() > 1.0
            && (t.x - exp.x).abs() < eps
            && (t.y - exp.y).abs() < eps
            && (t.w - exp.w).abs() < eps
            && (t.h - exp.h).abs() < eps
        {
            Some((f, t))
        } else {
            None
        }
    });
    // 手算期望（K177）：网格卡 = grid cell(0) + Toolbar + 滚动偏移（退出后 grid_scroll
    // 保留）；阅读 rect = 退出前阅读旧位（打开时阅读页 0 顶，scroll 保持原样）。
    let (exp_grid, exp_reading) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (gx, gy, gw, gh) = l.cell_rect(0).expect("页 0 格");
        let off_y = v.grid_scroll.offset().y.as_f32();
        let exp_grid = crate::pdf::layout::Rect {
            x: gx,
            y: gy + GRID_TOOLBAR_H + off_y,
            w: gw,
            h: gh,
        };
        let exp_reading = v
            .switch_page_rect_for_test(PageMode::Continuous, 0)
            .expect("页 0 阅读 rect");
        (exp_grid, exp_reading)
    });
    let eps = 3.0;
    assert!(
        (from0.x - exp_grid.x).abs() < eps
            && (from0.y - exp_grid.y).abs() < eps
            && (from0.w - exp_grid.w).abs() < eps
            && (from0.h - exp_grid.h).abs() < eps,
        "退出 from(0) 应 == 网格卡 rect（K177 手算；撤 toggle 捕获 = 红）from0={from0:?} exp={exp_grid:?}"
    );
    assert!(
        (to0.x - exp_reading.x).abs() < eps
            && (to0.y - exp_reading.y).abs() < eps
            && (to0.w - exp_reading.w).abs() < eps
            && (to0.h - exp_reading.h).abs() < eps,
        "退出 to(0) 应 == 阅读旧位 rect（Toggle 回旧位）to0={to0:?} exp={exp_reading:?}"
    );
    // advance 中段：cur 严格介于 from/to（w 轴），且 ≠ 端点（仍滑动中）。
    advance_pump(cx, 200, 4);
    let (cur0, from0m, to0m) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(0)?;
        let t = v.switch_overlay_page_to_rect(0)?;
        let c = v.switch_overlay_page_rect(0)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((c, f, t))
        } else {
            None
        }
    });
    let strict = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    assert!(
        strict(from0m.x, to0m.x, cur0.x)
            && strict(from0m.w, to0m.w, cur0.w)
            && strict(from0m.h, to0m.h, cur0.h),
        "退出中段 cur 应严格介于 from/to（smoothstep 插值）from={from0m:?} to={to0m:?} cur={cur0:?}"
    );
    assert!(cur0 != from0m && cur0 != to0m, "中途不得停在端点");
    // 终态：grace（SLIDE+UNVEIL=800ms）→ 摘罩。
    advance_pump(cx, 650, 4); // 累计 850ms
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "退出过渡 SLIDE+UNVEIL grace 到点应摘罩");
}

/// Path-K **双击卡退出网格滑动到目标页**：进网格点卡双击 → 退出过渡 from 含被点卡 rect、
/// `to == 目标页阅读 rect`（reading 已定位 press.page，K177 手算）且**首个 pump to 即目标位**
/// （`to != 网格卡 rect` —— 不中途跳变）；中段 cur 介于；终态摘罩。判别：撤双击捕获
/// （双击硬切、不建 overlay）→ from 访问 None → pump_until 超时 = 红。
#[gpui::test]
async fn grid_exit_double_click_slides_to_target_page(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    pump_until(&holder, cx, 240, |v| !v.grid_thumbs.is_empty());
    // 推过入场过渡 grace 摘除（否则双击退出捕获取入场 overlay cur 当 from，测不到网格卡 from）。
    advance_pump(cx, 850, 4);
    // 双击卡 1（0 基页下标 1）→ 退出网格 + 跳页 + 滑动。
    let c1 = cx
        .debug_bounds("pdf-grid-item-1")
        .expect("带内第 2 卡应在场")
        .center();
    simulate_grid_double_click(cx, c1);
    // 退出过渡应建立，页 1（被点卡）from=网格卡 rect、to=目标页阅读 rect。用实时阅读
    // rect（scrolled 到 press.page）作目标判定 + 泵帧兜底（同 toggle 测试，base_w refit）。
    let (from1, to1) = pump_until_capture(&holder, cx, 40, |v| {
        let f = v.switch_overlay_page_from_rect(1)?;
        let t = v.switch_overlay_page_to_rect(1)?;
        let exp = v.switch_page_rect_for_test(PageMode::Continuous, 1)?;
        let eps = 3.0;
        if (t.w - f.w).abs() > 1.0
            && (t.x - exp.x).abs() < eps
            && (t.y - exp.y).abs() < eps
            && (t.w - exp.w).abs() < eps
            && (t.h - exp.h).abs() < eps
        {
            Some((f, t))
        } else {
            None
        }
    });
    // 手算期望（K177）：from=网格 card(1) + Toolbar + 滚动偏移；to=阅读 Continuous rect
    // （scroll 已定位到页 1 顶 —— 双击路径先 scroll_to_page 再退出）。
    let (exp_grid, exp_reading) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let dims = v.grid_layout_dims().to_vec();
        let b = v.grid_scroll.bounds();
        let l = grid_layout(
            &dims,
            v.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            b.size.width.as_f32(),
        );
        let (gx, gy, gw, gh) = l.cell_rect(1).expect("页 1 格");
        let off_y = v.grid_scroll.offset().y.as_f32();
        let exp_grid = crate::pdf::layout::Rect {
            x: gx,
            y: gy + GRID_TOOLBAR_H + off_y,
            w: gw,
            h: gh,
        };
        let exp_reading = v
            .switch_page_rect_for_test(PageMode::Continuous, 1)
            .expect("页 1 阅读 rect");
        (exp_grid, exp_reading)
    });
    let eps = 3.0;
    assert!(
        (from1.x - exp_grid.x).abs() < eps
            && (from1.y - exp_grid.y).abs() < eps
            && (from1.w - exp_grid.w).abs() < eps
            && (from1.h - exp_grid.h).abs() < eps,
        "双击退出 from(1) 应 == 网格卡 rect（K177 手算；撤双击捕获 = 红）from1={from1:?} exp={exp_grid:?}"
    );
    // 判别 to 即目标位（不跳变）：to == 目标页阅读 rect（非网格卡/非旧位）。
    assert!(
        (to1.x - exp_reading.x).abs() < eps
            && (to1.y - exp_reading.y).abs() < eps
            && (to1.w - exp_reading.w).abs() < eps
            && (to1.h - exp_reading.h).abs() < eps,
        "双击退出 to(1) 应 == 目标页阅读 rect（scroll 先定位；首 pump 即目标位 = 红）to1={to1:?} exp={exp_reading:?}"
    );
    // 切到阅读模式（grid 退出）。
    assert!(
        !cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).grid_mode()),
        "双击后应退出网格模式"
    );
    // 中段 cur 介于 + 终态摘罩。
    advance_pump(cx, 200, 4);
    let (cur1, f, t) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(1)?;
        let t = v.switch_overlay_page_to_rect(1)?;
        let c = v.switch_overlay_page_rect(1)?;
        let strictly = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
        if strictly(f.w, t.w, c.w) {
            Some((c, f, t))
        } else {
            None
        }
    });
    let strict = |a: f32, b: f32, m: f32| a.min(b) < m && m < a.max(b);
    assert!(
        strict(f.x, t.x, cur1.x) && strict(f.w, t.w, cur1.w) && strict(f.h, t.h, cur1.h),
        "双击退出中段 cur(1) 应严格介于 from/to from={f:?} to={t:?} cur={cur1:?}"
    );
    assert!(cur1 != f && cur1 != t, "中途不得停在端点");
    advance_pump(cx, 650, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "双击退出过渡 grace 到点应摘罩");
}

// ---- Path-K Folio 进网格「全部页同时归位」（2026-12-03）----

/// Path-K **Folio 进网格：视口外页从阅读位淡入滑到格位**（核心判别式）——阅读视口外的带内
/// 页 p（`open_grid_host_fixture` 从页 0 顶进入，p 的阅读矩形远在视口下方）进网格后：
/// `from_rect(p) == switch_page_rect(阅读模式,p)`（其阅读矩形，**≠ 格 cell**）、t 中段
/// `cur(p)` 严格介于阅读位与格位、`alpha(p) ∈ (0,1)` 淡入中、t≈0（首 pump）`alpha≈0`。
/// 判别：撤进网格全页 capture（A3 from=to 静态预设）→ from_rect==cell 且 alpha=1 → 红。
#[gpui::test]
async fn grid_entry_other_pages_animate_from_reading_rect(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 页 5：阅读视口外（reading rect 远在下方）但网格带内（顶部行）→ 从阅读位淡入到格。
    // 首 pump（t≈0, s≈0）：to 已成格位（≠ from）、alpha(5)≈0。
    let (from5, to5, alpha0) = pump_until_capture(&holder, cx, 30, |v| {
        let f = v.switch_overlay_page_from_rect(5)?;
        let t = v.switch_overlay_page_to_rect(5)?;
        let a = v.switch_overlay_page_alpha(5)?;
        // 泵已跑（to 是格位，w 与阅读矩形差极大）+ 视口外页首帧淡出态 alpha≈0。
        if (t.w - f.w).abs() > 1.0 && a < 0.1 {
            Some((f, t, a))
        } else {
            None
        }
    });
    // 手算期望（K177）：from = 阅读 Continuous rect（scroll 0、页顶）。
    let exp_reading = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.switch_page_rect_for_test(PageMode::Continuous, 5)
            .expect("页 5 阅读 rect")
    });
    let eps = 3.0;
    assert!(
        (from5.x - exp_reading.x).abs() < eps
            && (from5.y - exp_reading.y).abs() < eps
            && (from5.w - exp_reading.w).abs() < eps
            && (from5.h - exp_reading.h).abs() < eps,
        "进网格视口外页 from(5) 应 == 阅读矩形（非格 cell；撤全页 capture/A3 from=to = 红）\nfrom5={from5:?}\nreading={exp_reading:?}"
    );
    assert!(
        (from5.w - to5.w).abs() > 10.0,
        "前置：from（阅读宽）与 to（格宽）须可判别"
    );
    assert!(
        alpha0 < 0.1,
        "首 pump 视口外页 alpha(5) 应 ≈0（淡入起点；撤 Folio opacity = 红）alpha={alpha0}"
    );
    // 中段（t≈0.5, s=0.5）：cur 严格介于阅读位与格位、alpha 淡入中（0<alpha<1）。
    advance_pump(cx, 200, 4);
    let (cur5, f5, t5, alpha5) = pump_until_capture(&holder, cx, 20, |v| {
        let f = v.switch_overlay_page_from_rect(5)?;
        let t = v.switch_overlay_page_to_rect(5)?;
        let c = v.switch_overlay_page_rect(5)?;
        let a = v.switch_overlay_page_alpha(5)?;
        let strict = |x: f32, y: f32, m: f32| x.min(y) < m && m < x.max(y);
        if strict(f.w, t.w, c.w) {
            Some((c, f, t, a))
        } else {
            None
        }
    });
    let strict = |x: f32, y: f32, m: f32| x.min(y) < m && m < x.max(y);
    assert!(
        strict(f5.x, t5.x, cur5.x) && strict(f5.w, t5.w, cur5.w) && strict(f5.h, t5.h, cur5.h),
        "中段 cur(5) 应严格介于阅读位与格位（fly 到格）f={f5:?} t={t5:?} cur={cur5:?}"
    );
    assert!(
        alpha5 > 0.1 && alpha5 < 1.0,
        "中段视口外页 alpha(5) 应淡入中（∈(0,1)）alpha={alpha5}"
    );
    // 当前浏览页（页 0，阅读视口内）from_opacity / alpha 恒 1（可见缩小，Folio 语义）。
    let (a0, f0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (
            v.switch_overlay_page_alpha(0).expect("页 0 alpha"),
            v.switch_overlay_pages().contains(&0),
        )
    });
    assert!(
        f0 && (a0 - 1.0).abs() < 1e-3,
        "当前浏览页 alpha(0) 应恒 1（全程可见）a0={a0}"
    );
}

/// Path-K **Folio 进网格：当前浏览页可见缩小到格（保持项）**——阅读视口内的当前页
/// `from_opacity=1`、`alpha=1` 全程可见；既有 `grid_slide_animates_from_reading_rect`
/// （from==阅读 rect、cur 收敛到格位）保持绿即覆盖「可见缩小」；本测试补显式 alpha 断言。
#[gpui::test]
async fn grid_entry_current_page_visible_from_start(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, cx) = open_grid_host_fixture(&holder, cx, 1);
    // 首 pump：当前页（阅读视口内）from_opacity=1 → alpha=1（无淡入）。
    let a0 = pump_until_capture(&holder, cx, 30, |v| {
        let a = v.switch_overlay_page_alpha(0)?;
        if (a - 1.0).abs() < 1e-3 {
            Some(a)
        } else {
            None
        }
    });
    assert!(
        (a0 - 1.0).abs() < 1e-3,
        "当前浏览页 alpha 应恒 1（可见缩小）a0={a0}"
    );
    // 退到 grace：过渡收敛摘罩。
    advance_pump(cx, 850, 4);
    let mut removed = false;
    for _ in 0..8 {
        let _ = cx.refresh();
        cx.run_until_parked();
        removed = !cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .read(cx)
                .switch_overlay_active()
        });
        if removed {
            break;
        }
    }
    assert!(removed, "进网格过渡 grace 到点应摘罩");
}

/// S2 T5c（真实夹具端到端，补 T5b 合成直驱的接线盲区）：「rotate → `apply_loaded`
/// 登记 `grid_rotate_pending` → 真实 `ensure_window_grid` 帧消费 → `prepare_grid_rotate`
/// → `pump_grid_rotate_anim`（render 借 anim 上屏）→ 新全清栅格替换 → anim 摘下」。
/// 只能在真实 worker 管线证（合成 viewer 无 worker → `ensure_window_grid` 被守卫早退，
/// 见 T5b 注释——故不锁合成姿势的 e2e）。
/// 断言（全 wiring 级、时序无关判据）：
/// ① 旋转重载后动画**经 ensure 管线启动**（`grid_rotate_anim` Some 且被转页 0 目标带
///    非空 anim 纹理）——撤启动接线 = 红；
/// ② 最终新全清栅格替换后动画**摘下**（`grid_rotate_anim` None 且 `grid_rotate_anim_image`
///    None，渲染回退 S1 路径）——撤摘下接线 = 红。
/// 不锁「applied 先于替换」的竞争序（260ms 虚拟时长 vs 真 pdfium 重渲到达的真实时序
/// 不确定）——applied/终帧字节语义由 T5b + 上方 IM1/IM2 泵级判别测试确定性覆盖。
#[gpui::test]
async fn grid_rotation_e2e_ensure_consumes_pending_and_clears(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, d0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.dims[0])
    });
    assert!(n >= 2 && d0.0 != d0.1, "夹具页 0 应为非正方形且页数 >=2");
    // 前置：页 0 缩略图就位（旋转才有动画源；真图非占位）。
    let mut primed = false;
    for _ in 0..900 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        primed = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.grid_thumbs.contains_key(&0)
        });
        if primed {
            break;
        }
    }
    assert!(primed, "前置：页 0 应有网格缩略图（动画源）");
    // 旋转页 0（+90°，网格 seam 保持网格模式）。锁重载落定（dims 互换）作为启动观察起点。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.grid_apply_rotate(vec![0], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n && v.dims[0] == (d0.1, d0.0)
    });
    // ① + ② 轮询：应见动画经 ensure 启动（含页 0 目标 + 纹理），随后被新栅格替换摘下。
    let mut saw_start = false;
    let mut saw_clear = false;
    for _ in 0..1500 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (start, cleared) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let started = v
                .grid_rotate_anim
                .as_ref()
                .is_some_and(|a| a.targets.iter().any(|t| t.page == 0 && t.anim.is_some()));
            (started, v.grid_rotate_anim.is_none())
        });
        saw_start = saw_start || start;
        if cleared {
            saw_clear = true;
            break;
        }
    }
    assert!(
        saw_start,
        "旋转重载后动画应经真实 ensure 管线启动（grid_rotate_anim 含页 0 目标 + 纹理）——撤启动接线 = 红"
    );
    assert!(
        saw_clear,
        "新全清栅格替换后动画应摘下（grid_rotate_anim → None）——撤摘下接线 = 红"
    );
    let anim_img = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.grid_rotate_anim_image(0)
    });
    assert!(
        anim_img.is_none(),
        "摘下后 grid_rotate_anim_image(0) 应为 None（渲染回退 S1 路径，不留半态）"
    );
}

/// 切3：旋转后 view 命中链与切2 烘焙坐标一致 —— 旋转某页 +90° → 重载文本层 → 取该页
/// 某非 synthetic 字符盒中心 (px,py)（**旋转后显示空间**，切2 `rotation_quarters=1` 烘焙）
/// → `pt_to_window` 逆映射到窗口点 → `hit_test`（window_to_pt + hit_char）应重回同一字符
/// 下标（K138 对位量；判别式：烘焙坐标与命中链任一侧失配即红）。
#[gpui::test]
async fn rotated_hit_char_aligned(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 预载前若干页找一页有非 synthetic 字符盒的（命中断言需要真实文本层；夹具文本页）。
    let mut page = None;
    for cand in 0..n.min(12) {
        let ok = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, _| v.load_text_for_test(cand))
        });
        if !ok {
            continue;
        }
        let has = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            v.text_pages
                .get(&cand)
                .map(|t| t.chars.iter().any(|c| !c.synthetic))
                .unwrap_or(false)
        });
        if has {
            page = Some(cand);
            break;
        }
    }
    let Some(page) = page else {
        eprintln!("SKIP: 夹具前 {n} 页无文本层（无字符盒可命中）");
        return;
    };
    let (w0, h0) = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims[page]);
    assert!(w0 != h0, "命中页应为非正方形（互换才可判别）");
    // 旋转该页顺旋 90°（quarter=+1）→ dims[page] 宽高互换。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![page], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (h0, w0)
    });
    // 重载后文本层已清（open_from_bytes 失效渲染派生缓存）→ 重载文本 + 取旋转后
    // 显示空间字符盒中心。
    let loaded = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(page))
    });
    assert!(loaded, "旋转页文本应可重载");
    let (ci, cxp, cyp) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let t = v.text_pages.get(&page).expect("重载后文本应已缓存");
        let (i, c) = t
            .chars
            .iter()
            .enumerate()
            .find(|(_, c)| !c.synthetic)
            .expect("旋转页应有非 synthetic 字符盒");
        (i, (c.left + c.right) / 2.0, (c.bottom + c.top) / 2.0)
    });
    // 逆映射：PDF 点 → 窗口坐标（pt_to_window 与 window_to_pt 同源互逆）→ 正映射命中。
    let wpos = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pt_to_window(w, page, cxp, cyp)
    });
    let hit = cx.update(|w, cx| holder.borrow().as_ref().unwrap().read(cx).hit_test(w, wpos));
    assert_eq!(
        hit,
        Some((page, ci)),
        "旋转后 view 命中链应命中同一字符下标"
    );
}

/// 切3 评审 ISSUE 返工：rotate_pages 后待存注释 quads 必须随 /Rotate 同步烘焙到新显示
/// 空间（否则叠加层错位 + 命中失效 + 写回错坐标）。判别式（K201/K173）：
/// rot=0 下按选区 R 造一条 pending 高亮（quads=selection_spans_pt(text,R)，与
/// `annotate_selection` 同源）→ `rotate_pages([p],+1)` 重载 → 新文本 `selection_spans_pt`
/// 应**逐点吻合**旋转后的 pending quads（±0.5pt，K138 对位量）；且命中链路
/// `pt_to_window`+`focus_annot_at_window_pos`（走 window_to_pt→pending_annot_at_pt）在
/// 新位置应命中同一条注释。撤销（RestoreMemory = 旧字节+旧快照配对）应把 quads 还原到
/// 旋转前坐标（自洽不破坏）。**撤掉 ops.rs 变换=旧 quads 漂移=红**。
#[gpui::test]
async fn rotate_pending_annot_quads_follow_content(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_reading_fixture(&holder, cx, 0);
    let n = cx.update(|_w, cx| holder.borrow().as_ref().unwrap().read(cx).dims.len());
    // 预载前若干页找「非正方形 + 有连续非 synthetic 字符盒」的页（命中/烘焙需真实文本层）。
    let mut target = None;
    for cand in 0..n.min(12) {
        let ok = cx.update(|_w, cx| {
            holder
                .borrow()
                .as_ref()
                .unwrap()
                .update(cx, |v, _| v.load_text_for_test(cand))
        });
        if !ok {
            continue;
        }
        let (w0, h0, run) = cx.update(|_w, cx| {
            let v = holder.borrow().as_ref().unwrap().read(cx);
            let (w0, h0) = v.dims[cand];
            let mut run = None;
            if let Some(t) = v.text_pages.get(&cand) {
                for i in 0..t.chars.len().saturating_sub(1) {
                    if !t.chars[i].synthetic && !t.chars[i + 1].synthetic {
                        run = Some((i, i + 1));
                        break;
                    }
                }
            }
            (w0, h0, run)
        });
        if w0 != h0 && run.is_some() {
            target = Some((cand, w0, h0, run.unwrap()));
            break;
        }
    }
    let Some((page, w0, h0, (lo, hi))) = target else {
        eprintln!("SKIP: 夹具前 {n} 页无「非正方形 + 连续非 synthetic 字符盒」可用");
        return;
    };
    // 选区 R 的旋转前显示空间 quads（rot=0：显示空间≡内容空间，selection_spans_pt 输出
    // 即 annotate_selection 落盘用几何）。
    let old_spans = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let text = v.text_pages.get(&page).expect("扫描页文本应已缓存");
        selection_spans_pt(text, lo, hi)
    });
    assert!(!old_spans.is_empty(), "选区 R 应产出至少一个 quad");
    // 造一条 pending 高亮（quads 与 annotate_selection 同源：selection_spans_pt 逐行矩形）。
    let id = cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            let quads = old_spans.iter().map(|&(l, b, r, t)| [l, b, r, t]).collect();
            v.add_annotation(page, AnnotKind::Highlight, quads, cx);
            v.pending_annots.last().map(|a| a.id).expect("应已加入一条")
        })
    });
    // 旋转该页顺旋 90°（quarter=+1）→ dims[page] 宽高互换。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.rotate_pages(vec![page], 1, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (h0, w0)
    });
    // 重载后文本层已清 → 重载旋转后文本，取同一选区 R 的新显示空间 spans 作期望值。
    let loaded = cx.update(|_w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, _| v.load_text_for_test(page))
    });
    assert!(loaded, "旋转页文本应可重载");
    let new_spans = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        let text = v.text_pages.get(&page).expect("旋转后文本应已缓存");
        selection_spans_pt(text, lo, hi)
    });
    assert_eq!(
        new_spans.len(),
        old_spans.len(),
        "旋转前后选区应同构（同字符集同行组）"
    );
    // 判别式断言：旋转后 pending quads 应逐点吻合新显示空间 spans（±0.5pt）。
    let within = |a: f32, b: f32| (a - b).abs() <= 0.5;
    let got = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.pending_annots
            .iter()
            .find(|a| a.page == page)
            .map(|a| a.quads_pt.clone())
            .expect("旋转后该页应仍有待存注释")
    });
    assert_eq!(got.len(), new_spans.len(), "pending quads 数 = 新 spans 数");
    for ((l, b, r, t), q) in new_spans.iter().zip(got.iter()) {
        assert!(
            within(q.x0, *l) && within(q.y0, *b) && within(q.x1, *r) && within(q.y1, *t),
            "pending quad 应吻合旋转后新空间 spans：quad=({},{},{},{}) vs span=({l},{b},{r},{t})",
            q.x0,
            q.y0,
            q.x1,
            q.y1
        );
    }
    // 命中在旋转后新 quads 内应命中同一条注释（pt_to_window 逆映射回窗口 → 正向往返）。
    let (pcx, pcy) = (
        (new_spans[0].0 + new_spans[0].2) * 0.5,
        (new_spans[0].1 + new_spans[0].3) * 0.5,
    );
    let wpos = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .read(cx)
            .pt_to_window(w, page, pcx, pcy)
    });
    let hit = cx.update(|w, cx| {
        holder
            .borrow()
            .as_ref()
            .unwrap()
            .update(cx, |v, cx| v.focus_annot_at_window_pos(w, wpos, cx))
    });
    assert_eq!(hit, Some(id), "旋转后命中应落在该注释新 quads 内");
    // 撤销：RestoreMemory 恢复旧字节 + 旋转前快照 → quads 还原（不间断旋转后的变换改造）。
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.undo_last(cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims[page] == (w0, h0)
    });
    let restored = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        v.pending_annots
            .iter()
            .find(|a| a.page == page)
            .map(|a| a.quads_pt.clone())
            .expect("撤销后该注释应仍在 pending")
    });
    assert_eq!(restored.len(), old_spans.len(), "撤销后 quads 数 = 旋转前");
    for ((l, b, r, t), q) in old_spans.iter().zip(restored.iter()) {
        assert!(
            within(q.x0, *l) && within(q.y0, *b) && within(q.x1, *r) && within(q.y1, *t),
            "撤销应还原旋转前 quads：quad=({},{},{},{}) vs span=({l},{b},{r},{t})",
            q.x0,
            q.y0,
            q.x1,
            q.y1
        );
    }
}

/// item 5：网格模式下插入空白页 → 插入后**保持网格模式**（`grid_hold_on_reload` 姿势）
/// 且**不滚动到新页**（anchor 抑制——网格不消费阅读滚动，退出网格仍回原阅读位置）；
/// 页数 +1、`pdf-grid` 容器在场（已回网格渲染）、新页出现在网格可视数据（页数已 +1）。
/// 单列模式插入保持 index 定位由既有 lib.rs mem op 测试覆盖，此处不重复。
#[gpui::test]
async fn grid_mode_insert_blank_page_stays_in_grid(cx: &mut TestAppContext) {
    if test_util::missing_pdf_fixture() {
        eprintln!("SKIP: missing target/pdf测试*.pdf（夹具不入库，本机无真 PDF）");
        return;
    }
    let _pdf_guard = test_util::lock().lock().unwrap();
    let holder: Rc<RefCell<Option<Entity<PdfViewer>>>> = Rc::default();
    let (_root, mut cx) = open_grid_host_fixture(&holder, cx, 0);
    let (n, scroll_y0) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), f32::from(-v.scroll.offset().y))
    });
    assert!(n >= 2, "夹具页数需 ≥2，实际 {n}");
    assert!(
        cx.debug_bounds("pdf-grid").is_some(),
        "插入前应处于网格视图"
    );
    cx.update(|_w, cx| {
        holder.borrow().as_ref().unwrap().update(cx, |v, cx| {
            v.insert_blank_page_after(0, cx);
        });
    });
    wait_seam_until(&holder, &mut cx, move |v| {
        v.is_loaded() && v.dims.len() == n + 1
    });
    let (count, mode, scroll_y) = cx.update(|_w, cx| {
        let v = holder.borrow().as_ref().unwrap().read(cx);
        (v.dims.len(), v.grid_mode(), f32::from(-v.scroll.offset().y))
    });
    assert_eq!(count, n + 1, "插入后页数 +1");
    assert!(
        mode,
        "网格模式插入空白页应保持网格模式（grid_hold_on_reload）"
    );
    assert!(
        cx.debug_bounds("pdf-grid").is_some(),
        "插入重载后 `pdf-grid` 容器应在场（仍在网格视图）"
    );
    assert!(
        (scroll_y - scroll_y0).abs() < 1.0,
        "插入后单列滚动应保持原位（grid 下 anchor 被抑制、不跳新页），{scroll_y0} → {scroll_y}"
    );
}
