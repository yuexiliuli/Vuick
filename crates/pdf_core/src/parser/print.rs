//! worker 侧逐页打印（slice 1/2 地基）：把文档页渲染到打印机 DC。
//!
//! 全部 GDI / FPDF raw FFI 收进本模块单一 `cfg(windows)` unsafe 叶子；非 windows 返回
//! `Err("printing unsupported")` 桩，保证跨平台编译。
//!
//! 渲染路径：`pdfium_use_win32` feature 已启用，用 `FPDF_RenderPage(dc, page, x, y, w, h,
//! rotate, FPDF_ANNOT|FPDF_PRINTING)` **矢量直绘**到打印机 DC（dc 由 `PrintTarget.dc` 转
//! `windows::Win32::Graphics::Gdi::HDC`）。GDI 作业函数 StartPage/EndPage/EndDoc/
//! AbortDoc（gdi32.dll 导出名**无 W 后缀**）本机 SDK 导入库无项（仅运行时导出），经
//! GetProcAddress 动态解析；
//! StartDocW / DeleteDC / GetDeviceCaps 静态链接。

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use pdfium_render::prelude::*;

use super::{DocId, PdfDocument};

#[cfg(windows)]
use std::os::raw::{c_int, c_void};

#[cfg(windows)]
use super::{load_raw_doc, materialize_stores};

#[cfg(windows)]
use windows::Win32::Graphics::Gdi::HDC;

#[cfg(not(windows))]
use crate::print::PrintTarget;
#[cfg(windows)]
use crate::print::{PrintGeom, PrintTarget, compute_print_geometry, device_caps};

/// 打印 `doc_id` 的 `pages`（0 基页数组）到 `target` 的 DC，成功回传实际打印页数。
///
/// 取镜像：优先 `stores`（内存工作副本），缺失则从 live doc 物化（同源最新内容）→ 载入
/// 自有临时 raw doc（不动渲染中的 `PdfDocument`）。逐页查 `PrintCaps` → contain-fit 居中
/// 几何 → 渲染 → `StartPage`/`EndPage`。`idx >= page_count` 守卫。
pub(super) fn print_doc(
    docs: &HashMap<DocId, PdfDocument<'_>>,
    stores: &mut HashMap<DocId, Arc<Vec<u8>>>,
    fpdf: &dyn PdfiumLibraryBindings,
    doc_id: DocId,
    target: &PrintTarget,
    pages: &[usize],
) -> Result<usize> {
    #[cfg(windows)]
    {
        print_doc_win(docs, stores, fpdf, doc_id, target, pages)
    }
    #[cfg(not(windows))]
    {
        let _ = (docs, stores, fpdf, doc_id, target, pages);
        Err(anyhow!("printing unsupported"))
    }
}

#[cfg(windows)]
fn print_doc_win(
    docs: &HashMap<DocId, PdfDocument<'_>>,
    stores: &mut HashMap<DocId, Arc<Vec<u8>>>,
    fpdf: &dyn PdfiumLibraryBindings,
    doc_id: DocId,
    target: &PrintTarget,
    pages: &[usize],
) -> Result<usize> {
    // 取镜像（stores 优先，缺失从 live doc 物化）。
    let bytes = materialize_stores(stores, docs, doc_id)?;
    // 载入自有临时 raw doc；RawGuard 保证所有返回路径都关闭它（防句柄泄漏）。
    let raw = unsafe { load_raw_doc(fpdf, &bytes)? };
    struct RawGuard<'a>(&'a dyn PdfiumLibraryBindings, FPDF_DOCUMENT);
    impl Drop for RawGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: 句柄由 load_raw_doc 成功产出、本守卫独占。
            unsafe { self.0.FPDF_CloseDocument(self.1) };
        }
    }
    let _raw_guard = RawGuard(fpdf, raw);

    let page_count = unsafe { fpdf.FPDF_GetPageCount(raw) } as usize;
    let caps = device_caps(target.dc);
    let dc = target.dc as *mut c_void;

    // 文档名（宽字符，NUL 结尾），仅在 StartDocW 调用期间需存活。
    let doc_name: Vec<u16> = format!("Vuick PDF {doc_id}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let info = DOCINFOW {
        cb_size: std::mem::size_of::<DOCINFOW>() as c_int,
        lpsz_doc_name: doc_name.as_ptr(),
        lpsz_output: std::ptr::null(),
        lpsz_datatype: std::ptr::null(),
        fw_type: 0,
    };
    // StartPage/EndPage/EndDoc/AbortDoc（gdi32.dll 无 W 后缀）在本机 SDK 的 gdi32.lib 中无导入项（仅存于
    // gdi32.dll 运行时导出），故运行时 GetProcAddress 动态解析（见 gdi_print_fns）。
    let fns = gdi_print_fns().ok_or_else(|| anyhow!("无法加载 GDI 打印函数（gdi32 缺少导出）"))?;
    // SAFETY: `dc` 有效；`info` 各指针在调用期间存活（doc_name 未移出作用域）。
    if unsafe { StartDocW(dc, &info) } <= 0 {
        return Err(anyhow!("StartDocW 失败"));
    }

    let mut printed: usize = 0;
    for &idx in pages {
        // idx 守卫（0 基）。
        if idx >= page_count {
            // SAFETY: 作业已 StartDocW，AbortDoc 取消。
            unsafe { (fns.abort_doc)(dc) };
            return Err(anyhow!("页码越界：{idx}（共 {page_count} 页）"));
        }
        // SAFETY: 作业已开始。
        if unsafe { (fns.start_page)(dc) } <= 0 {
            unsafe { (fns.abort_doc)(dc) };
            return Err(anyhow!("StartPage 失败（第 {idx} 页）"));
        }
        let page = unsafe { fpdf.FPDF_LoadPage(raw, idx as c_int) };
        if page.is_null() {
            // SAFETY: 页已开始，先结束页再取消作业。
            unsafe {
                (fns.end_page)(dc);
                (fns.abort_doc)(dc);
            }
            return Err(anyhow!("FPDF_LoadPage 失败（第 {idx} 页）"));
        }
        let pw = unsafe { fpdf.FPDF_GetPageWidthF(page) };
        let ph = unsafe { fpdf.FPDF_GetPageHeightF(page) };
        let geom = compute_print_geometry(pw, ph, caps);
        let rot = unsafe { fpdf.FPDFPage_GetRotation(page) };
        let render = render_page_to_dc(fpdf, page, dc, geom, rot);
        // SAFETY: 页句柄本函数独占，渲染结束即释放。
        unsafe { fpdf.FPDF_ClosePage(page) };
        if let Err(e) = render {
            // SAFETY: 页已开始、作业已开始。
            unsafe {
                (fns.end_page)(dc);
                (fns.abort_doc)(dc);
            }
            return Err(e);
        }
        // SAFETY: 页渲染完成。
        if unsafe { (fns.end_page)(dc) } <= 0 {
            unsafe { (fns.abort_doc)(dc) };
            return Err(anyhow!("EndPage 失败（第 {idx} 页）"));
        }
        printed += 1;
    }
    // SAFETY: 全部页结束。
    unsafe { (fns.end_doc)(dc) };
    Ok(printed)
}

/// 把单页**矢量直绘**到 DC 的 `geom` 矩形（`FPDF_RenderPage`，见模块头说明）。
#[cfg(windows)]
fn render_page_to_dc(
    fpdf: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    dc: *mut c_void,
    geom: PrintGeom,
    rot: c_int,
) -> Result<()> {
    let (w, h) = (geom.w, geom.h);
    if w <= 0 || h <= 0 {
        return Err(anyhow!("非法几何尺寸：{w}x{h}"));
    }
    // 渲染标志：FPDF_ANNOT=1（渲染注释）、FPDF_PRINTING=2048（打印模式）；rot∈0..3 → ×90°。
    // （两常量在 pdfium 头文件定义，本仓 bindgen 未经 prelude 重导出，按标准值内联。）
    let flags = (1 | 2048) as c_int;
    // dc（`*mut c_void`）转 win32 feature 下 bindings 期望的 `HDC`（windows 0.57 的 HDC 包 isize）。
    let hdc = HDC(dc as isize);
    // SAFETY: hdc 有效、page 有效、几何已校验为正；FPDF_RenderPage 直绘到打印机 DC。
    unsafe {
        fpdf.FPDF_RenderPage(hdc, page, geom.x, geom.y, w, h, rot * 90, flags);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows GDI FFI（单一 unsafe 叶子）+ DOCINFOW 结构。
// 非 windows 不声明。
//
// 说明：StartDocW / DeleteDC / GetDeviceCaps 在本机 SDK 的 gdi32.lib 有导入项，直接静态
// 链接；StartPage / EndPage / EndDoc / AbortDoc（无 W 后缀）在本机 SDK 的任何 um 导入库中都无
// 导入项（仅 gdi32.dll 运行时导出），故经 kernel32 的 GetModuleHandleW + GetProcAddress
// 运行时动态解析（见 [`gdi_print_fns`]）。
// ---------------------------------------------------------------------------
#[cfg(windows)]
#[link(name = "gdi32")]
unsafe extern "system" {
    fn StartDocW(hdc: *mut c_void, lpdi: *const DOCINFOW) -> c_int;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// 单参数 GDI 打印函数签名（`StartPage`/`EndPage`/`EndDoc`/`AbortDoc` 同形，无 W 后缀）。
#[cfg(windows)]
type GdiPrintFn = unsafe extern "system" fn(*mut c_void) -> c_int;

/// 运行时动态解析的 4 个 GDI 打印函数（本机 SDK 导入库缺失，见上）。
#[cfg(windows)]
#[derive(Clone, Copy)]
struct GdiPrintFns {
    start_page: GdiPrintFn,
    end_page: GdiPrintFn,
    end_doc: GdiPrintFn,
    abort_doc: GdiPrintFn,
}

/// 从已加载的 gdi32.dll 解析 4 个打印函数（首次调用缓存）。任一缺失 → `None`。
#[cfg(windows)]
fn gdi_print_fns() -> Option<GdiPrintFns> {
    use std::sync::OnceLock;
    static FNS: OnceLock<Option<GdiPrintFns>> = OnceLock::new();
    *FNS.get_or_init(|| {
        let dll: Vec<u16> = "gdi32.dll"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: GetModuleHandleW 只读查询已加载模块；失败返回空。
        let module = unsafe { GetModuleHandleW(dll.as_ptr()) };
        if module.is_null() {
            return None;
        }
        // SAFETY: GetProcAddress 按名查 gdi32 标准导出；失败返回空。
        unsafe fn resolve(module: *mut c_void, name: &[u8]) -> Option<GdiPrintFn> {
            // SAFETY: module 为已加载模块句柄、name 为 NUL 结尾字节串；调用方保证。
            let p = unsafe { GetProcAddress(module, name.as_ptr()) };
            if p.is_null() {
                None
            } else {
                // SAFETY: 非空函数指针，transmute 到同宽 fn 指针有效。
                Some(unsafe { std::mem::transmute::<*mut c_void, GdiPrintFn>(p) })
            }
        }
        // SAFETY: module 非空；name 为 NUL 结尾字节串。
        // gdi32.dll 的 StartPage/EndPage/EndDoc/AbortDoc **无 W 变体**（导出名无后缀）。
        unsafe {
            Some(GdiPrintFns {
                start_page: resolve(module, b"StartPage\0")?,
                end_page: resolve(module, b"EndPage\0")?,
                end_doc: resolve(module, b"EndDoc\0")?,
                abort_doc: resolve(module, b"AbortDoc\0")?,
            })
        }
    })
}

/// GDI `DOCINFOW`（宽字符打印作业信息）。字段顺序/类型须与 Win32 一致，禁改。
#[cfg(windows)]
#[repr(C)]
struct DOCINFOW {
    cb_size: c_int,
    lpsz_doc_name: *const u16,
    lpsz_output: *const u16,
    lpsz_datatype: *const u16,
    fw_type: u32,
}
