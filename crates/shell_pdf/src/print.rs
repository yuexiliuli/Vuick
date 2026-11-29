//! PDF 打印对话框（Win32 `PrintDlgExW`）。
//!
//! 结构体 / 函数一律走 `windows` crate（0.57，与 pdf_core 同版，非新外部 crate），
//! 避免手写 `PRINTDLGEXW` 布局与 win32 真实定义错位（`lStructSize`/字段序/对齐）导致
//! `PrintDlgExW` 返回 `E_INVALIDARG`。模态对话框在**后台线程**弹出（K167：事件帧持有
//! gpui `App` RefCell，模态消息泵同线程重入窗程 → 异步续体二次 `borrow_mut` panic），
//! 结果经通道回传主线程后再落地（见 [`crate::menu::print_action`]）。

/// 打印页范围选择（1 基，与 `pdf_core::print::parse_page_range_spec` 对齐）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeSel {
    /// 全部页。
    All,
    /// 当前页。
    Current,
    /// 指定页范围（1 基闭区间 `(起, 止)`）。
    Ranges(Vec<(u32, u32)>),
}

impl RangeSel {
    /// 转为 [`PdfViewer::print_pages`] 的 `spec` 串（1 基）。
    ///
    /// - `All` → `"1-{page_count}"`（`page_count = 0` 时为 `"1-0"`，交由 parse 判 `Err`）。
    /// - `Current` → `"{current_page}"`（单页）。
    /// - `Ranges(v)` → `"a-b,c-d"`；空 `v` → 空串（交由 parse 判 `Err`/空）。
    ///
    /// [`PdfViewer::print_pages`]: pdf::PdfViewer::print_pages
    pub fn to_spec(&self, current_page: u32, page_count: u32) -> String {
        match self {
            RangeSel::All => format!("1-{page_count}"),
            RangeSel::Current => format!("{current_page}"),
            RangeSel::Ranges(v) => v
                .iter()
                .map(|(a, b)| format!("{a}-{b}"))
                .collect::<Vec<_>>()
                .join(","),
        }
    }
}

/// 弹出 Win32 打印对话框（**必须在后台线程调用**，见模块文档 K167）。
///
/// 成功（用户点「打印」）→ `Some((hDC, sel))`，DC 所有权移交调用方（`PrintTarget` drop 时
/// `DeleteDC` 释放）；取消 / 出错 / 非 Windows → `None`（取消时若已返回 DC 则就地 `DeleteDC`
/// 防句柄泄漏）。对话框默认选中「全部页」，用户可改「当前页 / 页码范围」，返回后按 `Flags`
/// 读回最终选择。
#[cfg(windows)]
pub fn print_dialog(owner: isize, page_count: u32) -> Option<(isize, RangeSel)> {
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
    use windows::Win32::Graphics::Gdi::DeleteDC;
    use windows::Win32::UI::Controls::Dialogs::{
        PrintDlgExW, PRINTDLGEXW, PRINTPAGERANGE, PD_ALLPAGES, PD_CURRENTPAGE, PD_NOSELECTION,
        PD_PAGENUMS, PD_RETURNDC, PD_RESULT_PRINT, PD_USEDEVMODECOPIESANDCOLLATE,
        START_PAGE_GENERAL,
    };

    let diag = std::env::var("VUICK_DIAG").is_ok();
    if diag {
        eprintln!("VUICK_DIAG print_dialog enter owner={owner}");
    }
    // H1 修复：`PrintDlgExW` 属 OLE 通用对话框，要求调用线程先 `CoInitializeEx`——后台
    // `std::thread` 默认未初始化 COM，否则对话框立即失败（无框）。RAII guard 保证所有
    // return 路径（含错误/取消）都 `CoUninitialize`，与初始化成对。
    let _com = ComInit::new();
    if diag {
        eprintln!("VUICK_DIAG com_init ok");
    }

    // 逐字照抄 Folio 可用实现（E:\Rust\Folio-Flow src/engine/print.rs:88-101）。
    // 关键 = ranges 缓冲非空 + nMaxPageRanges=32（debug 期删了它 → E_HANDLE/E_INVALIDARG 真因）。
    let mut ranges = [PRINTPAGERANGE::default(); 32];
    let mut pdex = PRINTDLGEXW {
        lStructSize: std::mem::size_of::<PRINTDLGEXW>() as u32,
        hwndOwner: HWND(owner),
        Flags: PD_RETURNDC | PD_ALLPAGES | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
        nMaxPageRanges: 32,
        lpPageRanges: ranges.as_mut_ptr(),
        nMinPage: 1,
        nMaxPage: page_count.max(1),
        nCopies: 1,
        nStartPage: START_PAGE_GENERAL,
        ..Default::default()
    };

    if diag {
        eprintln!(
            "VUICK_DIAG pdex lStructSize={} size_of={} flags={:#x} owner={} nMaxPageRanges={} lpPageRanges_null={} nStartPage={:#x} nMin={} nMax={}",
            pdex.lStructSize,
            std::mem::size_of::<PRINTDLGEXW>(),
            pdex.Flags.0,
            pdex.hwndOwner.0,
            pdex.nMaxPageRanges,
            pdex.lpPageRanges.is_null(),
            pdex.nStartPage,
            pdex.nMinPage,
            pdex.nMaxPage,
        );
    }

    // SAFETY: `pdex` 为本地 `repr(C)` 结构（windows crate 定义，布局权威），`lpPageRanges`
    // 指向存活的 `ranges` 缓冲，调用期间不被移动/释放。
    let hr = unsafe { PrintDlgExW(&mut pdex) };
    let ret = match &hr {
        Ok(()) => 0_i32,
        Err(e) => e.code().0,
    };
    if diag {
        eprintln!(
            "VUICK_DIAG print_dlg_ex ret={:#x} action={} dc={}",
            ret, pdex.dwResultAction, pdex.hDC.0
        );
    }

    // 释放 hDevMode/hDevNames（PrintDlgExW 会分配，防泄漏；照抄 Folio）。
    let release = |handle: HGLOBAL| {
        if !handle.0.is_null() {
            unsafe {
                let _ = GlobalFree(handle);
            }
        }
    };
    release(pdex.hDevMode);
    release(pdex.hDevNames);

    if let Err(e) = hr {
        // 调用失败：若已返回 DC 则释放，避免泄漏。
        if pdex.hDC.0 != 0 {
            unsafe {
                let _ = DeleteDC(pdex.hDC);
            }
        }
        if diag {
            eprintln!("VUICK_DIAG print_dialog err {e}");
        }
        return None;
    }
    if pdex.dwResultAction != PD_RESULT_PRINT || pdex.hDC.0 == 0 {
        // 取消 / 应用 / 无 DC：保险起见释放可能的 DC。
        if pdex.hDC.0 != 0 {
            unsafe {
                let _ = DeleteDC(pdex.hDC);
            }
        }
        if diag {
            eprintln!("VUICK_DIAG print_dialog cancel");
        }
        return None;
    }

    // 读回用户真实选择（照 Folio src/engine/print.rs:126-143）：当前页 / 页码范围 / 全部页。
    let sel = if pdex.Flags.0 & PD_CURRENTPAGE.0 != 0 {
        RangeSel::Current
    } else if pdex.Flags.0 & PD_PAGENUMS.0 != 0 {
        let count = (pdex.nPageRanges as usize).min(ranges.len());
        let v = ranges[..count]
            .iter()
            .map(|r| (r.nFromPage.max(1), r.nToPage.max(r.nFromPage.max(1))))
            .collect();
        RangeSel::Ranges(v)
    } else {
        RangeSel::All
    };
    if diag {
        eprintln!("VUICK_DIAG print_dialog selection={sel:?}");
    }

    Some((pdex.hDC.0, sel))
}

/// COM/OLE 初始化 RAII guard（`PrintDlgExW` 要求调用线程先 `CoInitializeEx`）。
///
/// 元组 `bool` = 本次 `CoInitializeEx` 是否真正（新增）持有了本线程的 COM 引用：
/// 仅 `S_OK` / `S_FALSE` 才置 `true`，此时 Drop 才配对 `CoUninitialize`；
/// `RPC_E_CHANGED_MODE`（已被他处按别的并发模型初始化）等返回不持有引用，
/// 若仍 `CoUninitialize` 会下溢他处引用计数 → 置 `false` 跳过。
#[cfg(windows)]
struct ComInit(bool);

#[cfg(windows)]
impl ComInit {
    fn new() -> Self {
        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoInitializeEx(pv_reserved: *mut std::ffi::c_void, dw_co_init: u32) -> i32;
            fn CoUninitialize();
        }
        // COINIT_APARTMENTTHREADED（0x2）。
        // 检查返回值：S_OK(0) / S_FALSE(1) 表示本线程（新增）持有 COM 引用，Drop 须配对释放；
        // RPC_E_CHANGED_MODE(0x8001_0106) 等表示未持有引用，Drop 不得 CoUninitialize（防下溢）。
        const S_OK: i32 = 0;
        const S_FALSE: i32 = 1;
        let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), 0x2) };
        ComInit(hr == S_OK || hr == S_FALSE)
    }
}

#[cfg(windows)]
impl Drop for ComInit {
    fn drop(&mut self) {
        // 仅当 new() 真正持有了引用才释放；否则跳过，避免 COM 引用计数下溢。
        if !self.0 {
            return;
        }
        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoUninitialize();
        }
        unsafe {
            CoUninitialize();
        }
    }
}

/// 非 Windows 平台：无原生打印对话框，直接返回 `None`（上层静默）。
#[cfg(not(windows))]
pub fn print_dialog(_owner: isize, _page_count: u32) -> Option<(isize, RangeSel)> {
    None
}

#[cfg(test)]
mod tests {
    use super::RangeSel;

    #[test]
    fn all_maps_to_full_range_spec() {
        assert_eq!(RangeSel::All.to_spec(3, 10), "1-10");
    }

    #[test]
    fn current_maps_to_single_page_spec() {
        assert_eq!(RangeSel::Current.to_spec(3, 10), "3");
    }

    #[test]
    fn ranges_joins_with_comma() {
        let sel = RangeSel::Ranges(vec![(1, 3), (5, 8)]);
        assert_eq!(sel.to_spec(3, 10), "1-3,5-8");
    }

    #[test]
    fn all_with_zero_pages_yields_parse_error_spec() {
        // page_count=0 → "1-0"，交由 parse 判 Err（此处只锁字符串形态）。
        assert_eq!(RangeSel::All.to_spec(0, 0), "1-0");
    }

    #[test]
    fn empty_ranges_yields_empty_spec() {
        let sel = RangeSel::Ranges(vec![]);
        assert_eq!(sel.to_spec(3, 10), "");
    }
}