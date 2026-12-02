//! PDF 页面的**纯布局/调度数学**：页列尺寸、可见页区间、渲染倍率、瓦片网格、每帧工作规划。
//!
//! 全部为无副作用纯函数（便于单测），与 `view.rs` 的页列 DOM 绝对定位**使用同一套数学**，
//! 保证滚动位置推算与 DOM 位置严格一致（否则可见页会被误判）。瓦片几何（[`tile_rect`]）
//! 由 **worker 线程**（`parser.rs`）与 **view 线程**（`view.rs`）共用——两侧各自独立算出
//! 的瓦片矩形必须逐像素一致，拼片才不会错位。
mod grid;
mod paged;
mod rotate;
mod single;
mod text;

pub use grid::*;
pub use paged::*;
pub use rotate::*;
pub use single::*;
pub use text::*;

// ---- 共享行几何原语（Paged/Grid 两结构复用；方案包 D 纯搬移，token=逐值一致）----

/// 行内最大页高/卡高：`max_{i∈s..e} cell_h[i]`（`s..e` = 行内页区间；空区间 → 0.0）。
/// Paged 与 Grid 的 `row_height` 方法共用同一 fold（原为两处逐字符复制）。
/// `pub`：view 层下一步接入共享行几何时经 `layout::row_height_max` 直取。
pub fn row_height_max(cell_h: &[f32], s: usize, e: usize) -> f32 {
    cell_h[s..e].iter().copied().fold(0.0f32, f32::max)
}

/// 行二分原语：最后一个「行顶 ≤ y」的行下标（`row_top` 严格递增可二分）；空 → `None`。
/// 由 [`PagedLayout::row_index_at_y`]（空 → `None`）与 [`GridLayout::row_index_at_y`]
/// （空 → 0）各自包装，保持两结构对外契约不变。
pub(crate) fn bisect_row_at_y(row_top: &[f32], y: f32) -> Option<usize> {
    if row_top.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = row_top.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if row_top[mid] <= y {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Some(lo.saturating_sub(1))
}

/// 可见行区间二分体（含端点，闭区间）：视口 `[top, bottom)` 命中的全行——首行 = 第一个
/// 「行底 > top」、末行 = 最后一个「行顶 < bottom」。**入参 `top`/`bottom` 已是调用方按
/// 各自符号约定换算好的视口顶/底内容 y**（Paged 负 scroll ↔ Grid 正 offset 的换算各自
/// 留在公开函数注释里，本原语不掺入符号约定）。0 行或视口完全落内容之外（上/下/悬在
/// 行间 gap）→ `None`。
pub(crate) fn first_visible_row_range(
    row_top: &[f32],
    cell_h: &[f32],
    row_page_start: &[usize],
    top: f32,
    bottom: f32,
) -> Option<(usize, usize)> {
    let rows = row_top.len();
    if rows == 0 {
        return None;
    }
    // 首行 = 第一个「行底 > 视口顶」的行（`row_top` 严格递增 → 行底单调，可二分）。
    let mut lo = 0usize;
    let mut hi = rows;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let s = row_page_start[mid];
        let e = row_page_start[mid + 1];
        if row_top[mid] + row_height_max(cell_h, s, e) <= top {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == rows {
        return None; // 已滚过末行：视口完全在内容之下
    }
    let first = lo;

    // 末行 = 最后一个「行顶 < 视口底」的行。
    let mut lo = 0usize;
    let mut hi = rows;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if row_top[mid] < bottom {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 || lo - 1 < first {
        return None; // 视口完全在内容之上，或仅悬在行间 gap 里（无任何行相交）
    }
    Some((first, lo - 1))
}

#[cfg(test)]
mod tests;
