//! 阶段消融 A/B：单变量跳过 entropy/idct，以墙钟差值得各阶段真实占比（KIMG_JPEG_STAGE_PROFILE=1 必需，
//! 消融开关也要求 profile 模式才生效）。持久化探针（K27：证据入仓可复跑）。
//!
//! 用法（每次独立进程 = 独立 env，避免 OnceLock 缓存跨组合污染）：
//! ```text
//! $env:KIMG_JPEG_STAGE_PROFILE='1'
//! $env:KIMG_JPEG_NO_BUSY='1'   # 测量卫生：忙钟不插桩，消融 A/B 得净值（可选；缺省兼容旧行为）
//! cargo test -p kimg_jpeg --release --test probe_ablate -- --ignored --nocapture                    # baseline
//! $env:KIMG_JPEG_SKIP_ENTROPY='1';  <同上>                                                            # 消融 entropy
//! $env:KIMG_JPEG_SKIP_IDCT='1';     <同上>                                                            # 消融 idct
//! $env:KIMG_JPEG_SKIP_ENTROPY='1'; $env:KIMG_JPEG_SKIP_IDCT='1'; <同上>                              # 双消融
//! ```
//! 占比推导：entropy = base - skip_e；idct = base - skip_i；inner+post = skip_both。
//! 消融耦合会导致被测大阶段被净差法略微高估（另侧缓存压力移除），用于定靶足够。

mod fixtures;

use std::io::Cursor;
use std::path::PathBuf;
use std::time::Instant;

use kimg_core::ImageDecoder as _;
use kimg_jpeg::codecs::jpeg::JpegDecoder as NewJpeg;

use fixtures::*;

const ROUNDS: usize = 5;

fn median_ms<F: FnMut()>(mut f: F, rounds: usize) -> f64 {
    f(); // 暖机
    let mut acc: Vec<f64> = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        f();
        acc.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    acc.sort_by(|a, b| a.partial_cmp(b).unwrap());
    acc[acc.len() / 2]
}

/// 候选文件：语料 `KIMG_JPEG_CORPUS` 覆盖，缺省 `<workspace>/Benchmarks/corpus/JPEG`
///（fixtures::corpus_dir，与其余测试同口径，不硬编码不存在的目录）。选样按尺寸
///（2048 宽 / 1024 方 / 1152 竖）优先、不足按语料序补可解文件，不依赖固定文件名——446 下依旧成立。
type Candidate = (String, PathBuf, (u32, u32)); // (文件名, 路径, 尺寸)

/// 选取代表文件：优先 2048 宽 / 1024 方 / 1152 竖 各一（按语料排序首次命中），
/// 代表不足 3 个时按语料顺序补可解文件；语料缺失/为空/无可解 → 打印 SKIP 返回空
///（不 panic，与 §5 口径一致）。
fn file_list() -> Vec<Candidate> {
    let dir = corpus_dir();
    if !dir.is_dir() {
        println!("SKIP: 语料目录不存在/不可读: {}", dir.display());
        return Vec::new();
    }
    let files = collect_jpegs(&dir);
    if files.is_empty() {
        println!("SKIP: 语料目录为空: {}", dir.display());
        return Vec::new();
    }
    let mut decodable: Vec<(PathBuf, (u32, u32))> = Vec::new();
    for p in files {
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let Ok(dec) = NewJpeg::new(Cursor::new(bytes)) else {
            continue;
        };
        let (w, h) = dec.dimensions();
        if w == 0 || h == 0 {
            continue;
        }
        decodable.push((p, (w, h)));
    }
    if decodable.is_empty() {
        println!("SKIP: 语料无可解文件: {}", dir.display());
        return Vec::new();
    }
    let mut idx_wide = None; // 2048 宽
    let mut idx_square = None; // 1024 方
    let mut idx_portrait = None; // 1152 竖
    for (i, (_, (w, h))) in decodable.iter().enumerate() {
        if idx_wide.is_none() && *w >= 2048 {
            idx_wide = Some(i);
        }
        if idx_square.is_none() && *w == 1024 && *h == 1024 {
            idx_square = Some(i);
        }
        if idx_portrait.is_none() && *w == 1152 && *h > *w {
            idx_portrait = Some(i);
        }
    }
    let mut order: Vec<usize> = Vec::new();
    for i in [idx_wide, idx_square, idx_portrait].into_iter().flatten() {
        order.push(i);
    }
    let mut i = 0;
    while order.len() < 3 && i < decodable.len() {
        if !order.contains(&i) {
            order.push(i);
        }
        i += 1;
    }
    order.sort_unstable();
    order
        .into_iter()
        .map(|i| {
            let (p, dims) = &decodable[i];
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (name, p.clone(), *dims)
        })
        .collect()
}

#[test]
#[ignore]
fn ablate() {
    let skip_e = std::env::var("KIMG_JPEG_SKIP_ENTROPY").as_deref() == Ok("1");
    let skip_i = std::env::var("KIMG_JPEG_SKIP_IDCT").as_deref() == Ok("1");
    println!(
        "ABLATE skip_entropy={skip_e} skip_idct={skip_i} rounds={ROUNDS} (KIMG_JPEG_STAGE_PROFILE=1 必需)"
    );
    let files = file_list();
    if files.is_empty() {
        println!("ABLATE SKIP: 无代表文件，返回");
        return;
    }
    for (name, path, (w, h)) in files {
        let bytes = std::fs::read(path).unwrap();
        let n = {
            let d =
                kimg_jpeg::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes.as_slice())).unwrap();
            d.total_bytes() as usize
        };
        let t = median_ms(
            || {
                let dec = kimg_jpeg::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes.as_slice()))
                    .unwrap();
                let mut buf = vec![0u8; n];
                dec.read_image(&mut buf).unwrap();
            },
            ROUNDS,
        );
        println!("ABLATE FILE {name:<12} {w}x{h} wall={t:.3}ms");
    }
}

/// C2 熵内消融（2026-11-26）：refill / AC / DC 逐点墙钟份额。与 `ablate` 同款「独立进程
/// = 独立 env」姿势（Avoid OnceLock 缓存跨组合污染），但对**全部**语料文件逐个取中位
/// （不设 3 代表上限——语料含多张 2048² 细纹理即熵符号率最高档，kimg 相对最差档）。env：
/// - 基线：不设任何 `KIMG_JPEG_SKIP_*`（`KIMG_JPEG_STAGE_PROFILE=1` 必需）；
/// - `KIMG_JPEG_SKIP_REFILL=1` / `KIMG_JPEG_SKIP_AC=1` / `KIMG_JPEG_SKIP_DC=1` 各一独立进程；
/// - `KIMG_JPEG_POST_SUB=1` 附加在任一进程可使 STAGE-DECODE 尾带 `post=[up+color]` 细分（C6）。
///
/// 占比推导：refill ≈ base − skip_refill；ac ≈ base − skip_ac；dc ≈ base − skip_dc。
/// 口径（K173 判别式，回实路径即红判定改否）：
/// - refill 门用「最简零填充 refill」替代——窗口退化全零 → 块 EOB 早收 + IDCT 转 dc_only
///   捷径，差值 = refill 成本**上界**（含耦合高估）；
/// - ac 门返回 len=64 保持 IDCT 稀疏路径工作量族（避免 dc_only 捷径污染）；
/// - dc 门只少 DC 段（含其 refill/查表/预测）。均为墙钟净差法近似（同文件头 C2 简介耦合口径）。
#[test]
#[ignore]
fn ablate_entropy_inner() {
    let skip_refill = std::env::var("KIMG_JPEG_SKIP_REFILL").as_deref() == Ok("1");
    let skip_ac = std::env::var("KIMG_JPEG_SKIP_AC").as_deref() == Ok("1");
    let skip_dc = std::env::var("KIMG_JPEG_SKIP_DC").as_deref() == Ok("1");
    // 子集筛选：`KIMG_JPEG_STAGE_FILTER=<子串>`（空=全部文件），与 jpeg_bench STAGE 同款。
    let filter = std::env::var("KIMG_JPEG_STAGE_FILTER").unwrap_or_default();
    println!(
        "ABLATE2 skip_refill={skip_refill} skip_ac={skip_ac} skip_dc={skip_dc} rounds={ROUNDS} (KIMG_JPEG_STAGE_PROFILE=1 必需)"
    );
    let dir = corpus_dir();
    if !dir.is_dir() {
        println!("SKIP: 语料目录不存在/不可读: {}", dir.display());
        return;
    }
    let files = collect_jpegs(&dir);
    if files.is_empty() {
        println!("SKIP: 语料目录为空: {}", dir.display());
        return;
    }
    let mut done = 0;
    for p in files {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !filter.is_empty() && !name.contains(&filter) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            println!("ABLATE2 SKIP {name}: 读文件失败");
            continue;
        };
        let Ok(dec) = NewJpeg::new(Cursor::new(bytes.as_slice())) else {
            println!("ABLATE2 SKIP {name}: 解码头失败");
            continue;
        };
        let (w, h) = dec.dimensions();
        let n = dec.total_bytes() as usize;
        // 真实解码一次求输出指纹（门全关时与 HEAD 引擎逐字节一致，K173 判别式）
        let fnv = {
            let dec = NewJpeg::new(Cursor::new(bytes.as_slice())).expect("解码头已过");
            let mut buf = vec![0u8; n];
            dec.read_image(&mut buf).expect("解码已过");
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in buf.iter() {
                h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            h
        };
        let t = median_ms(
            || {
                let dec = NewJpeg::new(Cursor::new(bytes.as_slice())).expect("解码头已过");
                let mut buf = vec![0u8; n];
                dec.read_image(&mut buf).expect("解码已过");
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for &b in buf.iter() {
                    h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
                }
                std::hint::black_box(h);
            },
            ROUNDS,
        );
        println!("ABLATE2 FILE {name:<30} {w}x{h} wall={t:.3}ms");
        println!("ABLATE2 HASH {name} fnv64={fnv:016x}");
        done += 1;
    }
    println!("ABLATE2 done files={done}");
}

/// 递归收集语料 JPEG（含 moe/ yande.re 等子目录）。
fn collect_jpegs_recursive(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(collect_jpegs_recursive(&p));
            } else if p
                .extension()
                .map(|x| x.eq_ignore_ascii_case("jpg"))
                .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// 浏览缩放宽口径 stage 分账探针（2026-11-27，JPEG 浏览快道战役任务 1）。
///
/// 采样 viewer `try_decode_jpeg_scaled` 同构链路：`with_rgba8()`（RGBA8 直出 4B/px）+
/// `read_image_scaled(den=2)`（半带 4×4 标量 IDCT + 全速率熵 + 4B 颜色换算 + 写缓冲），
/// 对语料内 ≥8MP 大图（moe/ yande.re 子目录递归）逐张取中位墙钟。配消融得出各段占比：
/// - 基线（无 `KIMG_JPEG_SKIP_*`）：缩放全 wall；
/// - `KIMG_JPEG_SKIP_ENTROPY=1`：熵(idct+熵环) ≈ base − skip_e（含消融耦合高估，口径同头注）；
/// - `KIMG_JPEG_SKIP_IDCT=1`：idct4x4(den2) 标量 ≈ base − skip_i（熵两侧同跑，干净净差）；
/// - 双消融：post(上采样+color+写缓冲)+header/setup 残差。
/// 附 (a1) 头房：对解码输出 RGBA 缓冲直接计时 `swap_rb_in_place` 等价循环（r↔b 每 4B 交换，
/// 与 viewer.rs swap_rb_in_place 同构），即「省整缓冲第二 pass」的净省 ms。
///
/// env（KIMG_JPEG_STAGE_PROFILE=1 必需，消融开关才生效；NO_BUSY=1 测量卫生）：
///   KIMG_JPEG_SKIP_ENTROPY=1 / KIMG_JPEG_SKIP_IDCT=1 各一独立进程（OnceLock 防跨组合缓存污染）
///   KIMG_JPEG_SCALED_PROBE_MIN_MP=8（可选，像素阈值，缺省 8MP）
///   KIMG_JPEG_SCALED_PROBE_DEN=2（可选，展示档，缺省 den=2）
#[test]
#[ignore]
fn ablate_scaled() {
    let skip_e = std::env::var("KIMG_JPEG_SKIP_ENTROPY").as_deref() == Ok("1");
    let skip_i = std::env::var("KIMG_JPEG_SKIP_IDCT").as_deref() == Ok("1");
    let den: u8 = std::env::var("KIMG_JPEG_SCALED_PROBE_DEN")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(2);
    let min_mp: u64 = std::env::var("KIMG_JPEG_SCALED_PROBE_MIN_MP")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(8);
    // 缓冲新鲜度消歧（2026-11-27）：=1 时各轮复用同一输出缓冲（对齐 C# JpegRef 的
    // DecodeTo(dest 复用) 同形状）；缺省保持每轮新鲜缓冲（既有口径）——两口径同 binary 同窗对比。
    let reuse_buf = std::env::var("KIMG_JPEG_SCALED_REUSE_BUF").as_deref() == Ok("1");
    println!(
        "ABLATE_SCALED den={den} skip_entropy={skip_e} skip_idct={skip_i} min_mp={min_mp} rounds={ROUNDS} reuse_buf={reuse_buf} (KIMG_JPEG_STAGE_PROFILE=1 必需)"
    );
    let dir = corpus_dir();
    if !dir.is_dir() {
        println!("ABLATE_SCALED SKIP: 语料目录不可读 {}", dir.display());
        return;
    }
    let files = collect_jpegs_recursive(&dir);
    if files.is_empty() {
        println!("ABLATE_SCALED SKIP: 语料为空");
        return;
    }
    let mut done = 0usize;
    for p in files {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Ok(bytes) = std::fs::read(&p) else {
            println!("ABLATE_SCALED SKIP {name}: 读文件失败");
            continue;
        };
        let Ok(dec) = NewJpeg::new(Cursor::new(bytes.as_slice())) else {
            println!("ABLATE_SCALED SKIP {name}: 解码头失败");
            continue;
        };
        let iw = dec.dimensions().0;
        let ih = dec.dimensions().1;
        if (u64::from(iw) * u64::from(ih)) < min_mp * 1_000_000 {
            continue; // 只测大图（浏览快道真场景）
        }
        let Some((sw, sh)) = dec.scaled_dimensions(den) else {
            println!("ABLATE_SCALED SKIP {name}: den={den} 缩放不支持");
            continue;
        };
        let dec = dec.with_rgba8();
        let n = (sw as usize) * (sh as usize) * 4;
        // 真实解码一次（基线输出指纹），此后各轮复用同一缓冲
        let fnv = {
            let mut buf = vec![0u8; n];
            dec.read_image_scaled(den, &mut buf).expect("缩放解码已过");
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in buf.iter() {
                h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            h
        };
        let t = if reuse_buf {
            let mut buf = vec![0u8; n];
            median_ms(
                || {
                    let d = kimg_jpeg::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes.as_slice()))
                        .unwrap()
                        .with_rgba8();
                    d.read_image_scaled(den, &mut buf).expect("缩放解码已过");
                    std::hint::black_box(&buf[0]);
                },
                ROUNDS,
            )
        } else {
            median_ms(
                || {
                    let d = kimg_jpeg::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes.as_slice()))
                        .unwrap()
                        .with_rgba8();
                    let mut buf = vec![0u8; n];
                    d.read_image_scaled(den, &mut buf).expect("缩放解码已过");
                    std::hint::black_box(&buf[0]);
                },
                ROUNDS,
            )
        };
        // (a1) swap_rb_in_place 等价 pass（r↔b 每像素交换；前进+返回 = 恒等，只计前进）
        let mut buf = vec![0u8; n];
        {
            let d = kimg_jpeg::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes.as_slice()))
                .unwrap()
                .with_rgba8();
            d.read_image_scaled(den, &mut buf).expect("缩放解码已过");
        }
        let t_swap = median_ms(
            || {
                for px in buf.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
                // 复原不计时
                for px in buf.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
            },
            ROUNDS,
        );
        println!(
            "ABLATE_SCALED FILE {name:<44} {iw}x{ih} ({:.0}MP) -> {sw}x{sh} den={den} wall={t:.3}ms swap={t_swap:.3}ms",
            (u64::from(iw) * u64::from(ih)) as f64 / 1e6
        );
        if !skip_e && !skip_i {
            println!("ABLATE_SCALED HASH {name} fnv64={fnv:016x}");
        }
        done += 1;
    }
    println!("ABLATE_SCALED done files={done}");
}
