//! PDF 打印地基（slice 1/2）：打印目标 DC 句柄、打印机能力/几何纯函数、页码范围解析，
//! 以及 Windows GDI 设备能力查询 FFI。worker 侧逐页打印在 [`crate::parser::print`]，
//! 视图/对话框/右键菜单在 slice 2。
//!
//! 本模块**零视图依赖**：`PrintTarget` 仅持有一个 DC 句柄（`isize`，跨平台可传递），
//! 解析/几何全部为纯函数（可 headless 单测），GDI FFI 收进 `cfg(windows)` 单一 unsafe 叶子。

use std::os::raw::c_void;

/// 打印目标设备上下文（DC）句柄。
///
/// 由 slice 2（打印对话框 / `C:` 选打印机后 `CreateDCW`）创建并以 `isize` 传入 worker；
/// 本结构体持有该句柄并在 drop 时 `DeleteDC` 释放（RAII，防句柄泄漏）。
/// `unsafe impl Send`：DC 句柄在 Windows 上跨线程可用（worker 线程持 DC 打印是设计姿势），
/// 调用方保证不并发访问同一 DC。
pub struct PrintTarget {
    pub dc: isize,
}

unsafe impl Send for PrintTarget {}

impl Drop for PrintTarget {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: `dc` 由调用方保证为有效的 DC 句柄（`CreateDCW` 产出），本结构体独占所有权。
        unsafe {
            DeleteDC(self.dc as *mut c_void);
        }
        #[cfg(not(windows))]
        {
            let _ = self.dc;
        }
    }
}

/// 打印机设备能力（每页可打印区域 + 逻辑分辨率）。
///
/// 由 [`GetDeviceCaps`] 查询（`HORZRES/VERTRES/LOGPIXELSX/LOGPIXELSY`），喂给
/// [`compute_print_geometry`] 算 contain-fit 居中几何。
#[derive(Clone, Copy, Debug)]
pub struct PrintCaps {
    pub horzres: i32,
    pub vertres: i32,
    pub logpixelsx: i32,
    pub logpixelsy: i32,
}

/// 单页在设备像素空间的绘制矩形（contain-fit + 居中后的结果）。
#[derive(Clone, Copy, Debug)]
pub struct PrintGeom {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 解析页码范围表达式（1 基），返回**升序去重**的 1 基页数组。
///
/// 语法：逗号分隔的 `n` 或 `a-b`（含端点，`a<=b`）。全部 1 基；`n==0` / `n>page_count` /
/// `a==0` / `a>b` / 空或纯空白 / 非法 token → `Err`。结果 `sort_unstable` + `dedup`。
/// 调用方（slice 2）负责把返回的 1 基页数组减 1 转 0 基再发 worker（worker 侧 0 基）。
pub fn parse_page_range_spec(spec: &str, page_count: usize) -> Result<Vec<usize>, String> {
    let mut out: Vec<usize> = Vec::new();
    for raw in spec.split(',') {
        let tok = raw.trim();
        if tok.is_empty() {
            return Err(format!("页码范围含空段：{spec:?}"));
        }
        if let Some((a_s, b_s)) = tok.split_once('-') {
            let a: usize = a_s
                .trim()
                .parse()
                .map_err(|_| format!("非法页码段：{tok:?}"))?;
            let b: usize = b_s
                .trim()
                .parse()
                .map_err(|_| format!("非法页码段：{tok:?}"))?;
            if a == 0 {
                return Err("页码从 1 开始（段起点为 0）".to_string());
            }
            if a > b {
                return Err(format!("区间降序非法：{a}-{b}"));
            }
            if b > page_count {
                return Err(format!("页码越界：{b}（共 {page_count} 页）"));
            }
            for n in a..=b {
                out.push(n);
            }
        } else {
            let n: usize = tok.parse().map_err(|_| format!("非法页码：{tok:?}"))?;
            if n == 0 {
                return Err("页码从 1 开始（页为 0）".to_string());
            }
            if n > page_count {
                return Err(format!("页码越界：{n}（共 {page_count} 页）"));
            }
            out.push(n);
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// 计算单页在打印机可打印区域内的 contain-fit 居中几何（纯函数，照设计算式）。
///
/// 算式（写进测试注释，逐行对应）：
/// `dpi_x=logpixelsx; dpi_y=logpixelsy;`
/// `pw_px=page_w_pt*dpi_x/72; ph_px=page_h_pt*dpi_y/72;`（PDF 点 72dpi → 设备像素）
/// `fit=min(horzres/pw_px, vertres/ph_px, 1.0);`（contain-fit，且**不放大**）
/// `w=round(pw_px*fit); h=round(ph_px*fit); x=(horzres-w)/2; y=(vertres-h)/2;`（居中）
pub fn compute_print_geometry(page_w_pt: f32, page_h_pt: f32, caps: PrintCaps) -> PrintGeom {
    let dpi_x = caps.logpixelsx as f32;
    let dpi_y = caps.logpixelsy as f32;
    let pw_px = page_w_pt * dpi_x / 72.0;
    let ph_px = page_h_pt * dpi_y / 72.0;
    let fit = (caps.horzres as f32 / pw_px)
        .min(caps.vertres as f32 / ph_px)
        .min(1.0);
    let w = (pw_px * fit).round() as i32;
    let h = (ph_px * fit).round() as i32;
    let x = (caps.horzres - w) / 2;
    let y = (caps.vertres - h) / 2;
    PrintGeom { x, y, w, h }
}

// ---------------------------------------------------------------------------
// Windows GDI FFI（单一 unsafe 叶子）：设备能力查询 + DC 释放。
// 非 windows 不声明（无 gdi32）。
// ---------------------------------------------------------------------------
#[cfg(windows)]
#[link(name = "gdi32")]
unsafe extern "system" {
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn GetDeviceCaps(hdc: *mut c_void, index: i32) -> i32;
}

/// `GetDeviceCaps` 索引：水平可打印区域（像素）。
#[cfg(windows)]
const HORZRES: i32 = 8;
/// `GetDeviceCaps` 索引：垂直可打印区域（像素）。
#[cfg(windows)]
const VERTRES: i32 = 10;
/// `GetDeviceCaps` 索引：水平逻辑分辨率（DPI）。
#[cfg(windows)]
const LOGPIXELSX: i32 = 88;
/// `GetDeviceCaps` 索引：垂直逻辑分辨率（DPI）。
#[cfg(windows)]
const LOGPIXELSY: i32 = 90;

/// 查询给定 DC 的打印机能力（`cfg(windows)`）。非 windows 无实现（打印不支持）。
#[cfg(windows)]
pub(crate) fn device_caps(dc: isize) -> PrintCaps {
    // SAFETY: `dc` 为有效 DC 句柄；`GetDeviceCaps` 只读查询、失败返回 0（调用方按 0 处理）。
    unsafe {
        PrintCaps {
            horzres: GetDeviceCaps(dc as *mut c_void, HORZRES),
            vertres: GetDeviceCaps(dc as *mut c_void, VERTRES),
            logpixelsx: GetDeviceCaps(dc as *mut c_void, LOGPIXELSX),
            logpixelsy: GetDeviceCaps(dc as *mut c_void, LOGPIXELSY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 纯函数测试（跨平台，无 FFI）：解析 + 几何。

    #[test]
    fn parse_single_and_multi() {
        // "3" 共 10 页 → [3]
        assert_eq!(parse_page_range_spec("3", 10).unwrap(), vec![3]);
        // "1,3,5" → [1,3,5]（已升序）
        assert_eq!(parse_page_range_spec("1,3,5", 10).unwrap(), vec![1, 3, 5]);
        // "5,1,3" → 排序后 [1,3,5]
        assert_eq!(parse_page_range_spec("5,1,3", 10).unwrap(), vec![1, 3, 5]);
    }

    #[test]
    fn parse_range_with_endpoints() {
        // "2-4" 共 10 页 → [2,3,4]（含端点）
        assert_eq!(parse_page_range_spec("2-4", 10).unwrap(), vec![2, 3, 4]);
        // "1-3,5-6" → [1,2,3,5,6]
        assert_eq!(
            parse_page_range_spec("1-3,5-6", 10).unwrap(),
            vec![1, 2, 3, 5, 6]
        );
        // 单元素区间 "7-7" → [7]
        assert_eq!(parse_page_range_spec("7-7", 10).unwrap(), vec![7]);
    }

    #[test]
    fn parse_dedup() {
        // "1,1,2-3,3" → 去重 [1,2,3]
        assert_eq!(
            parse_page_range_spec("1,1,2-3,3", 10).unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn parse_empty_err() {
        // 空串 → Err
        assert!(parse_page_range_spec("", 10).is_err());
        // 纯空白 → Err
        assert!(parse_page_range_spec("   ", 10).is_err());
        // 含空段 "1,,2" → Err
        assert!(parse_page_range_spec("1,,2", 10).is_err());
    }

    #[test]
    fn parse_descending_range_err() {
        // "5-2" a>b → Err
        assert!(parse_page_range_spec("5-2", 10).is_err());
    }

    #[test]
    fn parse_zero_err() {
        // 单页 0 → Err
        assert!(parse_page_range_spec("0", 10).is_err());
        // 段起点 0 "0-3" → Err
        assert!(parse_page_range_spec("0-3", 10).is_err());
    }

    #[test]
    fn parse_out_of_range_err() {
        // n>page_count（11>10）→ Err
        assert!(parse_page_range_spec("11", 10).is_err());
        // 段终点越界 "8-11"（11>10）→ Err
        assert!(parse_page_range_spec("8-11", 10).is_err());
    }

    #[test]
    fn parse_non_numeric_err() {
        // 非数字 → Err
        assert!(parse_page_range_spec("abc", 10).is_err());
        // 区间端点非数字 "1-x" → Err
        assert!(parse_page_range_spec("1-x", 10).is_err());
    }

    #[test]
    fn geometry_contain_fit_and_center() {
        // 合成 caps：可打印区 10000×10000、300DPI；A4 纵向 595.276×841.89pt。
        // 演算：pw_px=595.276*300/72=2480.3；ph_px=841.89*300/72=3507.9；
        //   fit=min(10000/2480.3,10000/3507.9,1.0)=min(4.03,2.85,1.0)=1.0（不放大）；
        //   w=round(2480.3)=2480；h=round(3507.9)=3508；x=(10000-2480)/2=3760；y=(10000-3508)/2=3246。
        let caps = PrintCaps {
            horzres: 10000,
            vertres: 10000,
            logpixelsx: 300,
            logpixelsy: 300,
        };
        let g = compute_print_geometry(595.276, 841.89, caps);
        assert_eq!(g.w, 2480);
        assert_eq!(g.h, 3508);
        assert_eq!(g.x, 3760);
        assert_eq!(g.y, 3246);
    }

    #[test]
    fn geometry_shrink_when_small_caps() {
        // 合成 caps：可打印区 1000×1000、96DPI；A4 纵向。
        // 演算：pw_px=595.276*96/72=793.7；ph_px=841.89*96/72=1122.5；
        //   fit=min(1000/793.7,1000/1122.5,1.0)=min(1.26,0.891,1.0)=0.891（缩小）；
        //   w=round(793.7*0.891)=round(707.2)=707；h=round(1122.5*0.891)=round(1000.0)=1000；
        //   x=(1000-707)/2=146；y=(1000-1000)/2=0。
        let caps = PrintCaps {
            horzres: 1000,
            vertres: 1000,
            logpixelsx: 96,
            logpixelsy: 96,
        };
        let g = compute_print_geometry(595.276, 841.89, caps);
        assert_eq!(g.w, 707);
        assert_eq!(g.h, 1000);
        assert_eq!(g.x, 146);
        assert_eq!(g.y, 0);
    }

    #[test]
    fn geometry_param_sweep_invariants() {
        // 参数化扫描（K190）：A4/Letter × 横竖 × DPI 96/300 × 大/小 caps。
        // 每例断言 contain-fit 不变式：w>0,h>0、w<=horzres、h<=vertres、居中（2*x+w∈{horzres,horzres-1}）。
        let papers = [
            ("A4竖", 595.276f32, 841.89f32),
            ("A4横", 841.89, 595.276),
            ("Letter竖", 612.0, 792.0),
            ("Letter横", 792.0, 612.0),
        ];
        let caps_set = [
            PrintCaps {
                horzres: 10000,
                vertres: 10000,
                logpixelsx: 96,
                logpixelsy: 96,
            },
            PrintCaps {
                horzres: 10000,
                vertres: 10000,
                logpixelsx: 300,
                logpixelsy: 300,
            },
            PrintCaps {
                horzres: 1000,
                vertres: 1200,
                logpixelsx: 96,
                logpixelsy: 96,
            },
            PrintCaps {
                horzres: 800,
                vertres: 600,
                logpixelsx: 300,
                logpixelsy: 300,
            },
        ];
        for (name, pw, ph) in papers {
            for caps in caps_set {
                let g = compute_print_geometry(pw, ph, caps);
                assert!(g.w > 0 && g.h > 0, "{name} 尺寸非正：{g:?}");
                assert!(g.w <= caps.horzres, "{name} 宽溢出：{g:?} caps={caps:?}");
                assert!(g.h <= caps.vertres, "{name} 高溢出：{g:?} caps={caps:?}");
                // 居中：x=(horzres-w)/2 整除 → 2*x+w 为 horzres 或 horzres-1（奇偶）。
                let cx2 = 2 * g.x + g.w;
                assert!(
                    cx2 == caps.horzres || cx2 == caps.horzres - 1,
                    "{name} 水平未居中：2*x+w={cx2} horzres={}",
                    caps.horzres
                );
                let cy2 = 2 * g.y + g.h;
                assert!(
                    cy2 == caps.vertres || cy2 == caps.vertres - 1,
                    "{name} 垂直未居中：2*y+h={cy2} vertres={}",
                    caps.vertres
                );
            }
        }
    }
}
