use super::*;

/// 包4 4e 判别：`drain_slot_images` 整槽驱逐**完整性**（K14 防漏收）——全字段注入后调用，
/// 断言：cover / prev_cover / zoom_base 逐片 / thumb / mid / prefetch_cover / tiles 全部被收进
/// `out`（canonical 顺次 = cover→prev→zoom_base→thumb→mid→prefetch→tiles），槽位纹理字段
/// 清空、`zoom_base_scale` 归 0。今后新增纹理字段漏收即红（K14：漏 drop_image 累积显存）。
#[test]
fn drain_slot_images_collects_all_textures_in_order() {
    use crate::pdf::layout::{Slot, TileSlot};
    let make_img = |ch: u8| crate::render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("测试位图");
    let wrap = |img: std::sync::Arc<gpui::RenderImage>| TileSlot { image: img, x0: 0, y0: 0, w: 1, h: 1 };
    let mut slot = Slot::default();
    let (c, pc, z1, z2, th, m, pf, t1) = (
        make_img(1), make_img(2), make_img(3), make_img(4), make_img(5),
        make_img(6), make_img(7), make_img(8),
    );
    slot.cover = Some(c.clone());
    slot.prev_cover = Some(pc.clone());
    slot.zoom_base = vec![wrap(z1.clone()), wrap(z2.clone())];
    slot.zoom_base_scale = 2.0;
    slot.thumb = Some(th.clone());
    slot.mid = Some(m.clone());
    slot.prefetch_cover = Some(pf.clone());
    // 单瓦片（`tiles` 是 HashMap、顺次本就非确定——旧实现亦只保证「全收」，不保证瓦片间序，
    // 故上图只锁确定性部分 + 单瓦片收齐）。
    slot.tiles.insert((0, 0), wrap(t1.clone()));
    let mut out: Vec<std::sync::Arc<gpui::RenderImage>> = Vec::new();
    crate::pdf::view::drain_slot_images(&mut slot, &mut out);
    // canonical 顺次（确定性部分）：cover → prev_cover → zoom_base[z1, z2] → thumb → mid
    // → prefetch_cover → tiles[t1]。
    let expected = vec![&c, &pc, &z1, &z2, &th, &m, &pf, &t1];
    assert_eq!(out.len(), expected.len(), "应收集全部 8 个纹理");
    for (i, (got, want)) in out.iter().zip(expected.iter()).enumerate() {
        assert!(std::sync::Arc::ptr_eq(got, want), "第 {i} 个纹理应为注入顺序的原 Arc（canonical 序）");
    }
    assert!(
        slot.cover.is_none()
            && slot.prev_cover.is_none()
            && slot.thumb.is_none()
            && slot.mid.is_none()
            && slot.prefetch_cover.is_none(),
        "封面族字段应全部 take 清空"
    );
    assert!(slot.zoom_base.is_empty(), "zoom_base 应 drain 清空");
    assert!(slot.tiles.is_empty(), "tiles 应 drain 清空");
    assert_eq!(slot.zoom_base_scale, 0.0, "zoom_base_scale 应随 zoom_base 一并复位");
}

/// **判别 1（禁区证伪：交叉线不是“目标端不重叠→分数 scale 露缝”的几何洞）**：
/// 高倍（> cap）档位下，源端出血重叠恒在（内部接缝 4 bitmap px），且经**统一设备网格**
/// 推导后，相邻瓦片 dest 仍**恒重叠、无几何洞**（同一套整数网格 + 统一步长，重叠恒 ≥1
/// 设备 px）。判据：若把 TILE_BLEED 改 0（破坏源端重叠）→ 判据 1 红。
#[test]
fn crossing_seam_bleed_overlap_plus_snap_stays_covered() {
    let dim = (595.27f32, 841.89f32);
    assert_eq!(
        config::pdf::TILE_BLEED, 2,
        "出血常量应保持 2（源端 4px 重叠的前提）"
    );
    // sf 遍历整数 DPI（1.0 / 1.25 / 2.0）；card_w 取 400% / 450% 显示宽（高倍档）。
    for sf in [1.0f32, 1.25, 2.0] {
        for card_w in [840.0 * 4.0, 840.0 * 4.5] {
            let s = 4.0f32; // 马赛克源密度（上一档 tile_scale，> cap 才触发收割）
            let bmp = page_bitmap_size(dim, s);
            let card_h = display_height(dim, card_w);
            let (rows, cols) =
                crate::pdf::layout::tile_grid(bmp, config::pdf::TILE_SIZE);
            // 列向：源端重叠（页宽不裁剪内部边界时恒 4px，末列邻界 ≥3px）+ 统一网格全部接缝无洞。
            for c in 0..cols.saturating_sub(1) {
                let a = crate::pdf::layout::tile_rect(
                    c,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp,
                )
                .expect("列在页内");
                let b = crate::pdf::layout::tile_rect(
                    c + 1,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp,
                )
                .expect("列在页内");
                let src_overlap = (a.0 + a.2) as i64 - b.0 as i64;
                if (c + 1) * config::pdf::TILE_SIZE + 2 <= bmp.0 {
                    assert_eq!(
                        src_overlap,
                        4,
                        "sf={sf} card_w={card_w} 内部相邻列（col{c} 与后继列）源端应重叠 2×TILE_BLEED=4px"
                    );
                }
                assert!(
                    src_overlap >= 1,
                    "sf={sf} 列源端不得负重叠（末列边界至少 ≥1px）：col{c} 与后继列 {src_overlap}"
                );
                let da = crossing_seam_tile_dest_grid(c, 0, bmp, card_w, card_h, sf).expect("da");
                let db =
                    crossing_seam_tile_dest_grid(c + 1, 0, bmp, card_w, card_h, sf).expect("db");
                assert!(
                    da.2 >= db.0 - 1e-3,
                    "sf={sf} 统一网格相邻列不得出现几何洞（right_a={:.3} < left_b={:.3}）——交叉线不是缺口洞",
                    da.2, db.0
                );
            }
            // 行向：同口径无洞。
            for r in 0..rows.saturating_sub(1) {
                let da = crossing_seam_tile_dest_grid(0, r, bmp, card_w, card_h, sf).expect("da");
                let db =
                    crossing_seam_tile_dest_grid(0, r + 1, bmp, card_w, card_h, sf).expect("db");
                assert!(
                    da.3 >= db.1 - 1e-3,
                    "sf={sf} 统一网格相邻行不得出现几何洞（bottom_a={:.3} < top_b={:.3}）",
                    da.3, db.1
                );
            }
        }
    }
}

/// **判别 a + 内容相位有界（2026-12-07 评审加固，根因：覆盖 ≠ 无缝）**：高倍马赛克（旧密度
/// 上采样，分数 `sx_old/sy_old`）下，**旧码**每张瓦片 quad **独立** snap → 相邻内部瓦片各自
/// “有效设备缩放比（snap 后宽 ÷ 源宽）”逐片不同 → 接缝两侧内容以不同相位重采样 → 交叉线
/// （锁场景须非平凡：旧逐片方向有效缩放差扫描 max > 1e-5）。
/// **修复（生产 `tile_device_rect`，统一网格 + 相位有界宽度）**，对**整个分数档扫描**
/// （sf∈{1,1.25,2,3} × zoom∈{400,450,500,600,700}%，覆盖用户 >400% 报告带）断言：
/// - ① 相邻内部瓦片有效设备缩放比**恒相等**（判别 a，差 ≤1e-5）；
/// - ② 内容相位 `|T·scale_eff − step| ≤ 0.5` 设备 px（`scale_eff = devw/(T+2·bleed)`，
///   `step = round(T·sx·sf)`；评审实测 sf=3.0@450%、sf=1.0@500% 旧形式 ≈0.94–1.0 设备 px =
///   一物理 px 可成细线 → 新形式必须真亚像素 ≤0.5）；
/// - ③ 目标端重叠 `= devw − step ≥ 1` 设备 px（无洞）。
/// **判别式**：临时把 `tile_device_rect` 内部整格宽度还原成 `round((x0+w)·gx)−round(x0·gx)`
/// （旧逐片）→ ②在最坏对齐（sf=3.0@450%）红；改回 → 绿。本测试经生产
/// `crossing_seam_tile_dest_grid`（直调 `tile_device_rect`）**单源**锁生产网格数学（K153）。
/// 内部整格判定：源宽 = `TILE_SIZE + 2·TILE_BLEED`（边缘夹页残片不参与相位判别）。
#[test]
fn crossing_seam_high_zoom_snap_creates_phase_discontinuity() {
    let dim = (595.27f32, 841.89f32);
    let s_old = 4.0f32; // 马赛克 = 上一档密度（> cap 才触发收割采样）
    let bmp_old = page_bitmap_size(dim, s_old);
    let x = TILE_SIZE + 2 * config::pdf::TILE_BLEED; // 内部整格源宽（T+2·bleed）
    let t = TILE_SIZE as f32; // T（源像素/格）
    let mut max_old_variance = 0.0f32; // 旧逐片 snap：全扫描内部整格有效缩放差上界
    let mut max_grid_variance = 0.0f32; // 新统一网格：内部整格有效缩放差上界（判别 a）
    let mut max_phase = 0.0f32; // 新网格内容相位 |T·scale_eff − step| 上界（判别 ②）
    let mut min_overlap = f32::MAX; // 新网格目标端重叠 devw − step 下界（判别 ③ 无洞）
    let mut max_phase_old = 0.0f32; // 旧逐片形式内容相位上界（判别：旧形式必须 >0.5，撤新式=红）
    // 分数显示倍率扫描：sf 整数 DPI + >400% 各档（含评审最坏 3.0@450%、1.0@500%）。
    for sf in [1.0f32, 1.25, 2.0, 3.0] {
        for zoom in [400u32, 450, 500, 600, 700] {
            let card_w = 840.0 * (zoom as f32 / 100.0);
            let card_h = display_height(dim, card_w);
            let sx_old = card_w / bmp_old.0.max(1) as f32;
            let sy_old = card_h / bmp_old.1.max(1) as f32;
            assert!(
                sx_old > 1.0 && sy_old > 1.0,
                "马赛克应为放大显示（旧密度上采样）：sf={sf} zoom={zoom}% sx_old={sx_old:.4}"
            );
            // 生产网格的统一步长（与 `tile_device_rect` 内部同数学）。
            let step = crossing_seam_round_half_toward_zero(t * sx_old * sf);
            let (_, cols) = crate::pdf::layout::tile_grid(bmp_old, config::pdf::TILE_SIZE);
            let mut old_scales: Vec<f32> = Vec::new();
            let mut grid_scales: Vec<f32> = Vec::new();
            let mut grid_phases: Vec<f32> = Vec::new();
            let mut grid_overlaps: Vec<f32> = Vec::new();
            let mut old_phases: Vec<f32> = Vec::new();
            for c in 0..cols {
                let ra = crate::pdf::layout::tile_rect(
                    c,
                    0,
                    config::pdf::TILE_SIZE,
                    config::pdf::TILE_BLEED,
                    bmp_old,
                )
                .expect("列在页内");
                if ra.2 != x {
                    continue; // 只收内部整格（边缘夹页残片不参与相位判别）
                }
                let ga = crossing_seam_tile_dest_grid(c, 0, bmp_old, card_w, card_h, sf)
                    .expect("ga");
                let devw = (ga.2 - ga.0) * sf; // 设备 px
                grid_scales.push(devw / x as f32);
                grid_phases.push(((t * devw / x as f32) - step).abs());
                grid_overlaps.push(devw - step);
                let da = crossing_seam_tile_dest_snapped(c, 0, bmp_old, sx_old, sy_old, sf)
                    .expect("da");
                let devw_old = (da.2 - da.0) * sf; // 旧逐片形式设备 px
                old_scales.push(devw_old / x as f32);
                old_phases.push(((t * devw_old / x as f32) - step).abs());
            }
            if grid_scales.len() >= 2 {
                for w in grid_scales.windows(2) {
                    max_grid_variance = max_grid_variance.max((w[0] - w[1]).abs());
                }
            }
            if old_scales.len() >= 2 {
                for w in old_scales.windows(2) {
                    max_old_variance = max_old_variance.max((w[0] - w[1]).abs());
                }
            }
            for &p in &grid_phases {
                max_phase = max_phase.max(p);
            }
            for &g in &grid_overlaps {
                min_overlap = min_overlap.min(g);
            }
            for &p in &old_phases {
                max_phase_old = max_phase_old.max(p);
            }
        }
    }
    eprintln!(
        "[crossing_seam] sf×zoom(>400%) 分数档扫描：bmp_old={bmp_old:?} \
         旧逐片 snap 有效缩放差上界={max_old_variance:.6}  新网格有效缩放差上界={max_grid_variance:.8}\n\
         [crossing_seam]   内容相位最大={max_phase:.5} 设备px（界 ≤{:.4}）  目标端重叠最小={min_overlap:.3} 设备px \
         旧逐片形式相位最大={max_phase_old:.5}（判别：须 >0.5）",
        (0.5 * t / (t + 2.0 * config::pdf::TILE_BLEED as f32))
    );
    assert!(
        max_old_variance > 1e-5,
        "旧码逐片独立 snap 在分数档扫描中必须存在有效缩放差（判别场景须非平凡，非舍入巧合）：\
         {max_old_variance:.6}"
    );
    assert!(
        max_grid_variance <= 1e-5,
        "判别 a：全部分数档下统一瓦片设备网格的「内部整格」有效设备缩放比必须恒相等\
         （撤网格/改回逐片独立 snap = 红）：{max_grid_variance:.8}"
    );
    assert!(
        max_phase <= 0.5 + 1e-3,
        "判别 ②：接缝内容相位 |T·scale_eff − step| 必须 ≤0.5 设备 px（亚像素、不成细线；\
         宽度还原成逐片 round((x0+w)·gx)−round(x0·gx) = 红）：{max_phase:.5}"
    );
    assert!(
        min_overlap >= 1.0 - 1e-3,
        "判别 ③：目标端重叠 = devw − step 必须 ≥1 设备 px（无洞）：{min_overlap:.3}"
    );
    assert!(
        max_phase_old > 0.5,
        "旧逐片形式在最坏对齐（sf=3.0@450% / sf=1.0@500%）必须相位 >0.5（锁判别非平凡、\
         新宽度式子确在起作用）：{max_phase_old:.5}"
    );
}
