//! 写回 / 页操作（Phase A）簇：worker 单线程内的低层 FPDF 调用。
//!
//! 关键原则（单工作线程不变式，勿破坏）：所有 FPDF_* 调用（含 FPDF_SaveAsCopy /
//! FPDFPage_CreateAnnot / FPDFPage_New/Delete / FPDF_ImportPages）全部发生在 worker
//! 线程内、经进程级 bindings（`fpdf`）进行；viewer 线程只发消息收结果，绝不触碰 FPDF。
//!
//! 原生句柄生命周期：
//!   FPDF_LoadMemDocument64 → FPDF_DOCUMENT（结束须 FPDF_CloseDocument）
//!   FPDF_LoadPage → FPDF_PAGE（结束须 FPDF_ClosePage）
//!   FPDFPage_CreateAnnot → FPDF_ANNOTATION（结束须 FPDFPage_CloseAnnot）
//!   FPDF_CreateNewDocument → FPDF_DOCUMENT（结束须 FPDF_CloseDocument，含失败分支）
//! 任一环节失败都在归还前 Close 已打开的更内层句柄（防柄泄漏；参照 pdfium-render drop 语义）。
//!
//! 本簇含：自制 FPDF_FILEWRITE 回调（落盘 [`RawFileWrite`] / 内存 [`RawFileWriteVec`]）、
//! 原子替换写盘（`save_raw_doc_to_file`）、内存工作副本操作（[`writeback_edit_mem`] /
//! [`reorder_edit_mem`]）、多页导出/拆分/合并（[`PendingExport`]）、注释写回与读回
//! （[`apply_annotations_raw`] / [`read_annotations`]）、书签抽取（[`extract_outline`]）。
//!
//! 跨簇可见性（模块重组）：除对外 API 外，被根 `run` 调用的骨架/入口升 `pub(crate)`；
//! `fpdf_last_error`（错误码文案）仍驻根模块，本簇经 `super::fpdf_last_error` 访问。

use std::io::Write;
use std::os::raw::{c_int, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
// pub(crate) 重导出：`TMP_SEQ` 与原子类型（Ordering）供 `parser/tests.rs` 经根模块
// `use super::*` 取用（根不再直接 import 原子类型，放在本簇顺带可及）。
pub(crate) use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use pdfium_render::prelude::*;

use super::{
    AnnotKind, AnnotateItem, AnnotationInfo, DocState, PdfOutlineEntry, QuadPt, fpdf_last_error,
};

/// 把内存 bytes 载入**自有 raw 句柄**文档（写回/提取的独立副本，不动渲染中 PdfDocument）。
pub(crate) unsafe fn load_raw_doc(
    bindings: &dyn PdfiumLibraryBindings,
    bytes: &[u8],
) -> Result<FPDF_DOCUMENT> {
    let h = unsafe { bindings.FPDF_LoadMemDocument64(bytes, None) };
    if h.is_null() {
        return Err(anyhow!(
            "载入 PDF 失败（FPDF_GetLastError={}）",
            fpdf_last_error(bindings)
        ));
    }
    Ok(h)
}

/// 自制 `FPDF_FILEWRITE` 回调结构（与 pdfium-render 的 `FpdfFileWriteExt` / bindgen
/// `FPDF_FILEWRITE_` 同内存布局：`version` + `write_block` 前置两字段，pdfium 只读这两
/// 字段；后缀自定义 `file` 字段由回调经指针还原访问）。禁止改动首两字段的类型/顺序。
#[repr(C)]
struct RawFileWrite<'a> {
    version: c_int,
    write_block: Option<unsafe extern "C" fn(*mut FPDF_FILEWRITE, *const c_void, c_ulong) -> c_int>,
    file: &'a mut std::fs::File,
}

/// FPDF_SaveAsCopy 的写块回调：把 pdfium 产出的字节流直接写进目标临时文件（同步立即）。
unsafe extern "C" fn raw_file_write_block(
    this_: *mut FPDF_FILEWRITE,
    data: *const c_void,
    size: c_ulong,
) -> c_int {
    let this = unsafe { &mut *(this_ as *mut RawFileWrite) };
    match this
        .file
        .write_all(unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) })
    {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

/// 写回目标「被占用/只读」时的可操作指引文案（R1 专用）：唯一判据 = 用户可读句子，
/// 供 [`is_writeback_busy_error`] 匹配 `last_modify_error`（改措辞须同步测试与 shell 层）。
const WRITEBACK_BUSY_INSTRUCTION: &str = "PDF 正被其他程序打开或文件只读；请关闭占用它的程序后重试";

/// 判断 `last_modify_error` 文案是否属「目标文件被其他程序占用/只读」（shell 层 toast
/// 据此补第二条路：另存为新副本）。
pub fn is_writeback_busy_error(msg: &str) -> bool {
    msg.contains(WRITEBACK_BUSY_INSTRUCTION)
}

/// Windows `rename` 覆盖被占用（无 FILE_SHARE_DELETE）/只读目标返回 ERROR_ACCESS_DENIED
/// （std 映射 `io::ErrorKind::PermissionDenied`）：杀软/预览器可能瞬时锁住 → 短重试；
/// 常驻占用与非「被占用/只读」类错误（磁盘满/网络/目录无权限）不重试、直接上抛。
pub(crate) fn is_access_denied(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(5)
}

/// 原子替换前的短重试（R2）：首跑 + ≤2 次重试、间隔 50ms（应对杀软/预览器瞬时锁）。
/// 重试只对「被占用/只读」类错误生效；重试耗尽即最终失败，交 [`map_write_io_error`] 呈现。
pub(crate) fn rename_with_retry(tmp: &Path, target: &Path) -> std::io::Result<()> {
    const EXTRA_RETRIES: usize = 2;
    const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(50);
    for attempt in 0..=EXTRA_RETRIES {
        match std::fs::rename(tmp, target) {
            Ok(()) => return Ok(()),
            Err(e) if is_access_denied(&e) && attempt < EXTRA_RETRIES => {
                std::thread::sleep(RETRY_DELAY);
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("重试循环必然 return")
}

/// 把 rename/写盘 io 错误映射成用户可操作中文（R1）：ERROR_ACCESS_DENIED（被占用/只读）
/// → 专属指引（注明不破坏原文件）；其余 io 错误保原文案、前缀「写回 PDF 失败：」。
pub(crate) fn map_write_io_error(e: std::io::Error) -> String {
    if is_access_denied(&e) {
        format!("{WRITEBACK_BUSY_INSTRUCTION}（原文件未受影响、不会被破坏；修改仍在本应用内）")
    } else {
        format!("写回 PDF 失败：{e}")
    }
}

/// 原子替换提交（R0a）：rename 成功则临时文件已随操作移走；失败则清理临时文件
/// （防 `.pid.seq.tmp.pdf` 点文件残留）并映射错误文案后上抛。
pub(crate) fn commit_rename(tmp: &Path, target: &Path) -> Result<()> {
    match rename_with_retry(tmp, target) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(tmp);
            Err(anyhow!("{}", map_write_io_error(e)))
        }
    }
}

/// 自制 `FPDF_FILEWRITE` 回调结构（写进 `Vec<u8>` 内存缓冲）：与 [`RawFileWrite`] 同
/// 内存布局（`version` + `write_block` 前置两字段），只把产出字节追加进缓冲而非文件。
/// 供「待保存」内存工作副本的页面操作（插页/删页/撤销恢复）使用——不动磁盘。
#[repr(C)]
struct RawFileWriteVec<'a> {
    version: c_int,
    write_block: Option<unsafe extern "C" fn(*mut FPDF_FILEWRITE, *const c_void, c_ulong) -> c_int>,
    buf: &'a mut Vec<u8>,
}

/// `FPDF_SaveAsCopy` 的写块回调：把 pdfium 产出的字节流直接追加进内存 `Vec<u8>`。
unsafe extern "C" fn raw_file_write_vec_block(
    this_: *mut FPDF_FILEWRITE,
    data: *const c_void,
    size: c_ulong,
) -> c_int {
    let this = unsafe { &mut *(this_ as *mut RawFileWriteVec) };
    this.buf
        .extend_from_slice(unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) });
    1
}

/// T3：**惰性物化 stores 基线**——打开不再镜像源字节（[`WorkerMsg::Open`] stores 留空），
/// 首个写/存/导出/读回经本 helper 从 live 渲染 doc `SaveAsCopy` 物化一次并落 stores；此后
/// 命中缓存零重复。语义与现状「Open 即 clone 源字节」的差异：物化产物 = `FPDF_SaveAsCopy`
/// （重编码），非原始源字节——写回/撤销/另存的 `before` 基线由「源字节」变为「重编码」，页/
/// 内容级保真不变（既有写路径测试覆盖），字节级不恒等（设计评审已定可接受）。
///
/// 仅当 stores 缺失（= 文档刚 Open / 刚经 viewer 重载）时才谈得上物化；此时 `docs` 必为
/// 最新 live 态（Open 载入 / open_from_bytes 重载后的解析结果），与「stores 本应持有的
/// 字节」同源，不会物化出陈旧内容。
pub(crate) fn materialize_stores(st: &mut DocState<'_>) -> Result<Arc<Vec<u8>>> {
    if let Some(b) = &st.stores {
        return Ok(b.clone());
    }
    // D2 单值化：文档必在（调用方经 `doc_states.get_mut` 判存后才调），doc/stores 同处一个
    // `DocState`，无需再按 doc_id 双查 map；「文档不存在」错误由调用方先报（同文案）。
    let bytes = st
        .doc
        .save_to_bytes()
        .map_err(|e| anyhow!("物化 stores 失败（SaveAsCopy：{e}）"))?;
    let bytes = Arc::new(bytes);
    st.stores = Some(bytes.clone());
    Ok(bytes)
}

/// 把 raw 句柄文档重新编码成内存 bytes（等效 [`save_raw_doc_to_file`] 但零磁盘）。
/// 供 worker 内存工作副本（stores）的页面操作产出新镜像，由 viewer 内存级重载。
unsafe fn save_raw_doc_to_bytes(
    bindings: &dyn PdfiumLibraryBindings,
    doc_handle: FPDF_DOCUMENT,
) -> Result<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::new();
    // w 持有 `&mut buf`：块作用域收尾即结束借用（回调同步返回后无需显式 drop）。
    let ok = unsafe {
        let mut w = RawFileWriteVec {
            version: 1,
            write_block: Some(raw_file_write_vec_block),
            buf: &mut buf,
        };
        bindings.FPDF_SaveAsCopy(doc_handle, (&mut w as *mut RawFileWriteVec).cast(), 0)
    };
    if !bindings.is_true(ok) {
        return Err(anyhow!(
            "FPDF_SaveAsCopy 失败（err={}）",
            fpdf_last_error(bindings)
        ));
    }
    Ok(buf)
}

/// 计算写回临时文件路径（与 [`save_raw_doc_to_file`] / [`write_bytes_atomic_io`] 共用）：
/// 临时文件目录须与目标**同卷**（Windows `MoveFileExW` 不跨卷，跨卷 rename 必失败）：
/// 有父目录 → 用父目录（天然同卷）；无父目录（裸文件名，相对当前目录解析）→ 用当前目录
/// （= 目标所在卷），不再用可能跨卷的 `temp_dir`。文件名 = 同目录 `.` 前缀隐藏文件，随进程
/// id + 序号唯一；同名写回/重载无碰撞风险。
fn writeback_tmp_path(target: &Path) -> std::path::PathBuf {
    let dir = match target.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir()),
    };
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{}.{seq}.tmp.pdf", std::process::id()))
}

/// 把 raw 句柄文档保存到 `target`：先写**同目录临时文件**，成功后再原子替换目标
/// （Windows 上 `std::fs::rename` = `MoveFileExW + MOVEFILE_REPLACE_EXISTING`，可覆盖已存
/// 文件）。任一步失败都保留原目标文件完好（先落盘再替换，防中途损坏原文件）。
pub(crate) unsafe fn save_raw_doc_to_file(
    bindings: &dyn PdfiumLibraryBindings,
    doc_handle: FPDF_DOCUMENT,
    target: &Path,
) -> Result<()> {
    let tmp = writeback_tmp_path(target);
    let mut file = std::fs::File::create(&tmp)?;
    // w 持有 `&mut file`：块作用域收尾即结束借用（回调同步返回后无需显式 drop）。
    let ok = unsafe {
        let mut w = RawFileWrite {
            version: 1,
            write_block: Some(raw_file_write_block),
            file: &mut file,
        };
        bindings.FPDF_SaveAsCopy(doc_handle, (&mut w as *mut RawFileWrite).cast(), 0)
    };
    file.sync_all().ok();
    drop(file); // 释放句柄后才能 rename（Windows 语义）
    if !bindings.is_true(ok) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow!(
            "FPDF_SaveAsCopy 失败（err={}）",
            fpdf_last_error(bindings)
        ));
    }
    // rename 成功 → 临时文件随操作移走；失败（被占用/只读/磁盘满等） → commit_rename
    // 内清理临时文件并映射成用户可操作的中文文案（防 `.pid.seq.tmp.pdf` 点文件残留）。
    commit_rename(&tmp, target)
}

/// 把内存 `bytes` 原子落盘到 `target`（**纯文件 IO，在独立 IO 线程执行**）：写**同目录
/// 临时文件**（同卷，路径由 [`writeback_tmp_path`] 算）→ `write_all` → `sync_all` → 释放
/// 句柄 → [`commit_rename`] 原子替换。原子写语义与 [`save_raw_doc_to_file`] **逐字一致**
/// （同卷 temp、commit_rename 错误映射、失败清 temp），唯一差别是字节来源为内存而非
/// `FPDF_SaveAsCopy` 回调。任一步失败都保留原目标文件完好（先落盘再替换）。
///
/// **禁止在 worker 线程调用**（会阻塞 pdfium 单工作线程的病根）：由 [`WriteIoDriver`]
/// 在独立 IO 线程执行；worker 侧把「已产出的内存 bytes」经 [`WriteIoDriver::submit`]
/// 交给 IO 线程，落盘完成（含 fsync+rename）后经完成通道回传（见 parser.rs 主循环
/// `drain_write_io`）。成功 = fsync+rename 真正完成之后；失败 = 错误原样上抛。
pub(crate) fn write_bytes_atomic_io(target: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = writeback_tmp_path(target);
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file); // 释放句柄后才能 rename（Windows 语义）
        Ok(())
    })();
    if let Err(e) = write_res {
        // 写盘/同步失败：清理临时文件（防 `.pid.seq.tmp.pdf` 点文件残留）后上抛。
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    // rename 成功 → 临时文件随操作移走；失败 → commit_rename 内清理临时文件并映射文案。
    commit_rename(&tmp, target)
}

/// 一次磁盘写回任务（worker → IO 线程）：字节已在 worker 内存产出，IO 线程只做纯文件 IO。
pub(crate) struct WriteIoJob {
    /// 目标写回文件路径。
    pub(crate) target: PathBuf,
    /// 待落盘的完整内存字节（`FPDF_SaveAsCopy` 重编码产物）。
    pub(crate) bytes: Vec<u8>,
}

/// 磁盘写回 IO 线程驱动：把「写临时文件 + fsync + rename + 失败清理」从 worker 单线程
/// 挪到**单一持久 IO 线程**（`spawn` 时起一条、常驻到 worker 退出）。
///
/// 线程模型 / 保序：worker 经 `job_tx` 提交任务，IO 线程 **FIFO 顺序** 逐个执行
/// [`write_bytes_atomic_io`]，完成经 `done_tx` 回传 `anyhow::Result<()>`——单生产（worker）
/// 单消费（IO 线程）→ 完成顺序 **== 提交顺序**，worker 据此与 [`PendingWriteIo`]
/// 单槽（或 FIFO 队）一一配平，**不得引入乱序**。
///
/// 错误保真：IO 线程把 [`write_bytes_atomic_io`] 的 `anyhow::Error` **原样**（移动）经完成
/// 通道回传——占用/只读指引、写盘/同步失败、rename 语义文案与现状逐字一致，绝不弄丢。
///
/// 自身绝不触碰 pdfium（worker 是唯一 pdfium 执行者）；线程仅做 `std::fs` 纯文件操作。
pub(crate) struct WriteIoDriver {
    /// 任务发送端（`None` = 关闭中/已关闭，IO 线程即将退出）。独占所有权，drop 即断通道。
    job_tx: Option<mpsc::Sender<WriteIoJob>>,
    /// 完成回传接收端（worker 主循环每轮 `try_recv` poll）。
    done_rx: mpsc::Receiver<anyhow::Result<()>>,
    /// IO 线程句柄（Drop 时 join 回收）。
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WriteIoDriver {
    /// 启动单条持久 IO 线程。失败（线程创建）即 panic——本机正常可建，早暴露优于静默丢写。
    pub(crate) fn spawn() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<WriteIoJob>();
        let (done_tx, done_rx) = mpsc::channel::<anyhow::Result<()>>();
        let thread = std::thread::Builder::new()
            .name("pdf-write-io".into())
            .spawn(move || {
                // IO 线程主循环：FIFO 收任务 → 原子落盘 → 回传完成；通道断（worker 退出）
                // 即结束（未完成任务随 worker 关闭丢弃——worker 生命周期即写回生命周期）。
                while let Ok(job) = job_rx.recv() {
                    let res = write_bytes_atomic_io(&job.target, &job.bytes);
                    if done_tx.send(res).is_err() {
                        break; // worker 侧完成接收端已关（回收线程出循环）。
                    }
                }
            })
            .expect("pdf io 线程起动失败");
        Self {
            job_tx: Some(job_tx),
            done_rx,
            thread: Some(thread),
        }
    }

    /// 提交一宗磁盘写回（worker 侧；非阻塞，立即返回让 worker 回渲染主循环）。
    /// 返回 `true` = 任务已入队（IO 线程会完成落盘并回传）；`false` = IO 线程已退出
    /// （worker 生命周期内理论不可达），调用方应立即回传错误而非让 view 等待永久挂起。
    pub(crate) fn submit(&self, target: PathBuf, bytes: Vec<u8>) -> bool {
        match &self.job_tx {
            Some(tx) => tx.send(WriteIoJob { target, bytes }).is_ok(),
            None => false,
        }
    }

    /// 非阻塞收一宗已落盘的完成（`None` = 尚无；IO 线程未完成时 worker 继续渲染，不回传）。
    pub(crate) fn try_completion(&self) -> Option<anyhow::Result<()>> {
        self.done_rx.try_recv().ok()
    }
}

impl Drop for WriteIoDriver {
    fn drop(&mut self) {
        // 关任务发送端 → IO 线程 `recv` Err 退出；join 回收线程（未收的完成通道随本结构丢弃，
        // worker = 唯一消费者，其退出即写回生命周期结束）。
        self.job_tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// worker 内“载入 raw 句柄 → edit 修改 → **内存**产出新 bytes → 更新 stores 镜像”。
///
/// 待保存模型（P1）的页面操作：只改 worker 内内存工作副本（stores，`FPDF_SaveAsCopy`
/// 到 `Vec`），**绝不碰磁盘**。`before` = 操作前 stores 快照（撤销恢复用），`after` =
/// 操作后新镜像，两者都由 viewer 持有/消费。T3：`before` 先经 [`materialize_stores`]
/// 惰性取（缺镜像即从 live doc SaveAsCopy 物化一次）。
pub(crate) fn writeback_edit_mem(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    edit: impl FnOnce(&dyn PdfiumLibraryBindings, FPDF_DOCUMENT) -> Result<usize>,
) -> Result<MemOpResult> {
    let before = materialize_stores(st)?.to_vec();
    unsafe {
        let raw = load_raw_doc(bindings, &before)?;
        let count = match edit(bindings, raw) {
            Ok(n) => n,
            Err(e) => {
                bindings.FPDF_CloseDocument(raw);
                return Err(e);
            }
        };
        let after = match save_raw_doc_to_bytes(bindings, raw) {
            Ok(b) => b,
            Err(e) => {
                bindings.FPDF_CloseDocument(raw);
                return Err(e);
            }
        };
        bindings.FPDF_CloseDocument(raw);
        st.stores = Some(Arc::new(after.clone()));
        Ok(MemOpResult {
            before,
            after,
            count,
        })
    }
}

/// worker 内「重排页序」专用骨架（[`WorkerMsg::MemOpReorder`]）：新建 raw 文档 → 按新序
/// 逐段 `FPDF_ImportPages` → 产出新镜像 → 更新 stores。与 [`writeback_edit_mem`] 的区别：
/// 重排要把「新文档」写回（非原地编辑 `raw`），故走独立函数而非 edit 闭包。
///
/// 严格校验（K122/K124）：`new_order` 必须为 0 基**全排列**（长度 == 当前页数、每值 < n、
/// 0..n 各恰一次）；任何不合法 → 立即 Err，文档不变、无副作用，不提供任何自造超集便利/
/// 静默容错。生效机制：`FPDF_CreateNewDocument` + 按新序「值连续的升序段」分组、逐段
/// `FPDF_ImportPages`（pagerange 只能表达升序连续段；任意排列按段序多次 import 追加成
/// 目标序，例如 0 基 [2,4,1,3] → 1 基段 "3","5","2","4" 逐段 import 成 [2,4,1,3]）——
/// 与 [`WorkerMsg::ExtractPage`] 同 fps 精度/保真口径（pdfium 重新编码，不做字节级保真）。
pub(crate) fn reorder_edit_mem(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    new_order: Vec<usize>,
) -> Result<MemOpResult> {
    let before = materialize_stores(st)?.to_vec();
    unsafe {
        let raw = load_raw_doc(bindings, &before)?;
        let count = bindings.FPDF_GetPageCount(raw) as usize;
        let fail = |bindings: &dyn PdfiumLibraryBindings, raw: FPDF_DOCUMENT, e: anyhow::Error| {
            bindings.FPDF_CloseDocument(raw);
            Err(e)
        };
        // ① 长度校验
        if new_order.len() != count {
            return fail(
                bindings,
                raw,
                anyhow!(
                    "重排页序长度应为 {count}（当前页数），实际 {}",
                    new_order.len()
                ),
            );
        }
        // ② 每值 < n 且 0..n 各恰一次（全排列校验：重复或缺失都拒绝）
        let mut seen = vec![false; count];
        for &p in new_order.iter() {
            if p >= count {
                return fail(
                    bindings,
                    raw,
                    anyhow!("重排页序含越界页 {p}（共 {count} 页）"),
                );
            }
            if seen[p] {
                return fail(
                    bindings,
                    raw,
                    anyhow!("重排页序含重复页 {p}（须为全排列，0..{count} 各恰一次）"),
                );
            }
            seen[p] = true;
        }
        // ③ 建新文档，把校验后的 `new_order` 当目标序交给 `new_doc_importing_seq`（与拆分/
        // 提取共用同一段「值连续升序段 → 1 基 pagerange → 逐段 append」导入循环，消除重复）。
        //    `FPDF_ImportPages` 的 `index` 是**插入位置**：导入循环内部传「目标文档当前页数」
        //    逐段追加（传 0 = 每次插到开头，会把最后一段 prepend 到最前，等于没重排）。
        let dst = match new_doc_importing_seq(bindings, raw, &new_order) {
            Ok(d) => d,
            // `new_doc_importing_seq` 失败时已自行 `FPDF_CloseDocument(dst)` → 只需关闭 raw。
            Err(e) => return fail(bindings, raw, e),
        };
        let after = match save_raw_doc_to_bytes(bindings, dst) {
            Ok(b) => b,
            Err(e) => {
                bindings.FPDF_CloseDocument(dst);
                return fail(bindings, raw, e);
            }
        };
        bindings.FPDF_CloseDocument(dst);
        bindings.FPDF_CloseDocument(raw);
        // 重排只改变页序，总页数不变。
        let new_count = count;
        st.stores = Some(Arc::new(after.clone()));
        Ok(MemOpResult {
            before,
            after,
            count: new_count,
        })
    }
}

/// worker 内「旋转页面」专用骨架（[`WorkerMsg::MemOpRotate`]）：逐目标页改写 /Rotate
/// 字典项（`FPDFPage_SetRotation`）→ 交由 [`writeback_edit_mem`] 重编码镜像。
///
/// 严格校验（K122/K124）：`pages` 逐页 < 当前页数、去重（重复页只转一次，不视作错误）；
/// 非法 → 立即 Err 零副作用。`quarter` = 顺时针 90° 步数（+1=CW、−1=CCW，与 pdfium
/// `FPDFPage_SetRotation` 的「90° 顺时针增量」语义及 `PdfPageRenderRotation::Degrees90`
/// 一致）；每页新 /Rotate = `(GetRotation + quarter).rem_euclid(4)`，恒在 0..=3。旋转不改
/// 页数。`quarter ≡ 0 (mod 4)` = 无操作快道：/Rotate 恒不变 → 不重编码、原镜像直返。
pub(crate) fn rotate_edit_mem(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    pages: &[usize],
    quarter: i32,
) -> Result<MemOpResult> {
    let rot_step = quarter.rem_euclid(4) as c_int;
    // quarter ≡ 0（mod 4）= 无操作：任何页新 /Rotate = 原值，直接原镜像直返（after == before，
    // 不触发 SaveAsCopy 重编码）。文档不存在等错误仍经 materialize_stores 上抛。
    if rot_step == 0 {
        let before = materialize_stores(st)?;
        let count = unsafe {
            let raw = load_raw_doc(bindings, &before)?;
            let n = bindings.FPDF_GetPageCount(raw) as usize;
            bindings.FPDF_CloseDocument(raw);
            n
        };
        return Ok(MemOpResult {
            before: before.to_vec(),
            after: before.to_vec(),
            count,
        });
    }
    writeback_edit_mem(st, bindings, |b, raw| {
        let count = unsafe { b.FPDF_GetPageCount(raw) } as usize;
        // 逐页校验 + 去重（先完整校验再动手：任一非法 → 整个操作 Err、零副作用）。
        let mut target: Vec<usize> = Vec::with_capacity(pages.len());
        for &p in pages.iter() {
            if p >= count {
                return Err(anyhow!("页码越界：旋转第 {p} 页（共 {count} 页）"));
            }
            if !target.contains(&p) {
                target.push(p);
            }
        }
        // 逐页 FPDF_LoadPage → GetRotation → SetRotation((cur+rot_step)%4) → ClosePage。
        // rot_step 已归一 1..=3（0 已快道返回）、cur ∈ 0..=3，和 ≤6，%4 恒 0..=3（无负数）。
        for &p in target.iter() {
            let page = unsafe { b.FPDF_LoadPage(raw, p as c_int) };
            if page.is_null() {
                return Err(anyhow!("旋转：无法加载第 {p} 页"));
            }
            let cur = unsafe { b.FPDFPage_GetRotation(page) };
            unsafe { b.FPDFPage_SetRotation(page, (cur + rot_step) % 4) };
            unsafe { b.FPDF_ClosePage(page) };
        }
        Ok(count)
    })
}

/// 合并源文件的**大小硬上界**（wave7b 输入护栏，K42/K124）：`pub` 供 view 侧
/// `merge_pdf_file` 读端做「元数据预检 + `Read::take` 真边界」的有界读盘（超限在**读端**
/// 拦截，绝不把超限字节送进 pdfium worker）；本文件不再在 worker 侧按路径读盘防 `fs::read`
/// 一次性 OOM。量级对齐同仓图片浏览器的 `DECODE_DISPLAY_MAX_BYTES`（512MB）。
pub const PDF_MERGE_MAX_SRC_BYTES: u64 = 512 * 1024 * 1024;

/// 把 `seq` 中自 `*next` 起的「下一段值连续升序页」经 `FPDF_ImportPages` append 进目标文档
/// `dst`（`*dest_count` = 目标文档当前页数 = 插入位，逐段追加语义），随后 `*next` 推进到
/// 段后、`*dest_count` 累加段长。段 = `seq` 自 `*next` 起最长「相邻值差 1」的连续段；
/// pagerange 为 1 基页码串（单页段 "a"、多页连续段 "a-b"，升序连续段，符合
/// `FPDF_ImportPages` 的 pagerange 语法）。
///
/// **分段基准 = 原整段导入（[`new_doc_importing_seq`] 与 [`PendingExport::step_import`] 共用）**
/// ——导出步化后逐段 `FPDF_ImportPages` 的调用序列/参数与同步路径逐字节一致，保证导出
/// 字节结果与错误语义（[`fpdf_last_error`] 文案）逐字不变。失败 Err（文案与同步路径一致）。
fn import_one_segment(
    bindings: &dyn PdfiumLibraryBindings,
    dst: FPDF_DOCUMENT,
    raw_src: FPDF_DOCUMENT,
    seq: &[usize],
    next: &mut usize,
    dest_count: &mut c_int,
) -> Result<()> {
    let start = seq[*next];
    let mut j = *next;
    while j + 1 < seq.len() && seq[j + 1] == seq[j] + 1 {
        j += 1;
    }
    let start1 = start + 1;
    let end1 = seq[j] + 1;
    let range = if start1 == end1 {
        format!("{start1}")
    } else {
        format!("{start1}-{end1}")
    };
    let r = unsafe { bindings.FPDF_ImportPages(dst, raw_src, &range, *dest_count) };
    if !bindings.is_true(r) {
        return Err(anyhow!(
            "提取导入失败（FPDF_GetLastError={}）",
            fpdf_last_error(bindings)
        ));
    }
    // 段长 = j - *next + 1（值连续升序段），已 append 进目标文档。
    *dest_count += (j - *next + 1) as c_int;
    *next = j + 1;
    Ok(())
}

/// 按「0 基页数组 `seq`（目标输出序）」把 `raw_src` 的页逐「值连续的升序段」import 追加进
/// **新建** raw 文档，成功回传新文档句柄（调用方负责 `FPDF_CloseDocument`；失败分支内部已
/// 关闭）。`seq` 须已校验（逐值 < src 页数、去重、非空）。`FPDF_ImportPages` 的 `index` 是
/// **插入位置**：必须传「目标文档当前页数」才能逐段追加（传 0 = 每次插到开头，会把最后
/// 一段 prepend 到最前）——对齐 [`reorder_edit_mem`] 的重排分段姿势。
pub(crate) fn new_doc_importing_seq(
    bindings: &dyn PdfiumLibraryBindings,
    raw_src: FPDF_DOCUMENT,
    seq: &[usize],
) -> Result<FPDF_DOCUMENT> {
    unsafe {
        let dst = bindings.FPDF_CreateNewDocument();
        if dst.is_null() {
            return Err(anyhow!("FPDF_CreateNewDocument 失败"));
        }
        let mut next = 0usize;
        let mut dest_count: c_int = 0;
        // 同步路径：全部分段一次导入；失败 → 关 dst、Err 文案与步化导出逐字一致。
        while next < seq.len() {
            if let Err(e) =
                import_one_segment(bindings, dst, raw_src, seq, &mut next, &mut dest_count)
            {
                bindings.FPDF_CloseDocument(dst);
                return Err(e);
            }
        }
        Ok(dst)
    }
}

/// 导出分片阶段（[`PendingExport`]）：`Setup` = 首片待建（用登记时快照载入/校验/建目标
/// 文档）；`Importing` = 已建、逐段 `FPDF_ImportPages` 导入中。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportPhase {
    Setup,
    Importing,
}

/// 在途「导出到新文件」分片状态（[`WorkerMsg::ExportPages`] 的步骤化承载）：把原本整本
/// 同步的「载入 raw → 逐段导入 → `FPDF_SaveAsCopy` 落盘 → 回传」拆成主循环里**按片推进**
/// 的状态机——每片只做一件事（建状态 / 一段导入 / 收尾落盘）后回主循环 `continue`，让
/// render/mid/thumb 瓦片在导出期间插队（长档导出不再一次饿死全部栅格化，滚动/翻页不冻结）。
///
/// **快照语义**：stores 快照（[`materialize_stores`]）在**登记时刻**于 drain_rest 取好，
/// 以 [`Self::snapshot`] 持有——导出快照 = 登记时刻；登记后到达的任何写回/Close 都影响
/// 不到本导出（用快照把导入+落盘续完），对齐旧同步路径「导出不可被打断」语义。
///
/// 语义锁死：**不重写导出算法**，只把既有子操作按片让出 CPU——分段基准与
/// [`new_doc_importing_seq`] 完全相同（共用 [`import_one_segment`]，逐段 `FPDF_ImportPages`
/// 的调用序列与参数与同步路径逐字节一致），错误文案（越界/空清单/导入失败/建新文档失败）
/// 逐字不变，落盘仍走原子 [`save_raw_doc_to_file`]。
///
/// 生命周期：`raw_src`（源）/`dst`（目标新文档）两柄跨片持有，[`Drop`] 兜底关闭——任何
/// 中止/错误路径（导入失败、落盘失败）都不泄漏句柄、目标文件不受影响。结果经 `tx` 原样
/// 回传：成功 = 去重后页数；失败/中止 = `Err`。
pub(crate) struct PendingExport<'a> {
    /// 登记时刻取的 stores 快照（`Arc<Vec<u8>>` 零拷贝共享源镜像，与 `DocState::stores`
    /// 同份 Arc）：**导出快照 = 登记时刻**，此后到达的任何写回/Close 都影响不到本导出
    ///（本状态用快照把导入+落盘续完，对齐旧同步路径「导出不可被打断」语义）。
    snapshot: Arc<Vec<u8>>,
    /// pdfium 绑定（`FPDF_*` 句柄操作与 [`Drop`] 关柄共用；与 [`DocState`] 同源 borrow）。
    bindings: &'a dyn PdfiumLibraryBindings,
    /// 原始导出请求页数组（首片 [`Self::begin`] 严格校验/去重用）。
    pages: Vec<usize>,
    /// 已校验/去重后的导出页序（0 基、首次出现序）；逐段导入消费、收尾回传其长度。
    seq: Vec<usize>,
    /// 目标输出文件路径（收尾 [`Self::finish`] → [`save_raw_doc_to_file`] 用）。
    out: PathBuf,
    /// 结果回传通道（worker → view）：完成回传 `Ok(seq.len())`、中止/失败回传 `Err`。
    pub(crate) tx: mpsc::Sender<Result<usize>>,
    /// 已 [`load_raw_doc`] 载入的源 raw 句柄（`Drop` 时 `FPDF_CloseDocument`）。
    raw_src: FPDF_DOCUMENT,
    /// 新建的目标文档句柄（`FPDF_CreateNewDocument`，`Drop` 时 `FPDF_CloseDocument`）。
    dst: FPDF_DOCUMENT,
    /// 待导入段的游标（指向 [`seq`] 中下一「值连续升序段」的首下标）。
    next: usize,
    /// 已导入进 [`dst`] 的页数（= 下一段 `FPDF_ImportPages` 的插入位，追加语义）。
    dest_count: c_int,
    /// 当前阶段。
    pub(crate) phase: ExportPhase,
}

impl<'a> PendingExport<'a> {
    /// 登记一宗导出请求（零句柄、`phase = Setup`）：**快照由调用方在登记处先行取好**
    ///（[`materialize_stores`]，见 drain_rest 的 ExportPages 分支），本函数只存快照 + 记账，
    /// 为 O(1) 纯记账不占 pdfium 时隙；此后由主循环步骤 4.7 首片 [`Self::begin`] 用快照
    /// 载入/校验/建目标文档后逐段导入。
    pub(crate) fn new_request(
        bindings: &'a dyn PdfiumLibraryBindings,
        pages: Vec<usize>,
        out: PathBuf,
        tx: mpsc::Sender<Result<usize>>,
        snapshot: Arc<Vec<u8>>,
    ) -> Self {
        Self {
            snapshot,
            bindings,
            pages,
            seq: Vec::new(),
            out,
            tx,
            raw_src: std::ptr::null_mut(),
            dst: std::ptr::null_mut(),
            next: 0,
            dest_count: 0,
            phase: ExportPhase::Setup,
        }
    }

    /// 执行首片（`phase = Setup`）：**用登记时刻的 [`Self::snapshot`]**（非再次物化 stores，
    /// 见 drain_rest 登记处）→ [`load_raw_doc`] 载入自有 raw 句柄 → 严格校验（逐页 < 当前
    /// 页数、去重保留首次出现序、非空）→ 建目标文档并转 `Importing`。失败 → 返回原样 `Err`
    ///（文案与同步导出逐字一致；句柄已关/未开、目标文件未产生），**不向 `tx` 回传**——由
    /// 调用方收到 `Err` 后经 `tx` 回传（本函数不消费 `tx`）。
    pub(crate) fn begin(&mut self) -> Result<()> {
        debug_assert_eq!(self.phase, ExportPhase::Setup);
        let bindings = self.bindings;
        unsafe {
            let raw = load_raw_doc(bindings, &self.snapshot)?;
            let count = bindings.FPDF_GetPageCount(raw) as usize;
            // 严格校验（K122/K124）：逐页 < 当前页数、去重（保留首次出现序）、非空。
            let mut seq: Vec<usize> = Vec::with_capacity(self.pages.len());
            for &p in self.pages.iter() {
                if p >= count {
                    let e = anyhow!("提取页码越界：第 {p} 页（共 {count} 页）");
                    bindings.FPDF_CloseDocument(raw);
                    return Err(e);
                }
                if !seq.contains(&p) {
                    seq.push(p);
                }
            }
            if seq.is_empty() {
                let e = anyhow!("提取页清单为空（须至少 1 页）");
                bindings.FPDF_CloseDocument(raw);
                return Err(e);
            }
            let dst = bindings.FPDF_CreateNewDocument();
            if dst.is_null() {
                let e = anyhow!("FPDF_CreateNewDocument 失败");
                bindings.FPDF_CloseDocument(raw);
                return Err(e);
            }
            self.seq = seq;
            self.raw_src = raw;
            self.dst = dst;
            self.next = 0;
            self.dest_count = 0;
            self.phase = ExportPhase::Importing;
            Ok(())
        }
    }

    /// 逐段导入：仅 `Importing` 相调用，把 [`seq`] 中「下一段值连续升序页」append 进目标
    /// 文档。返回 `false` = 全部段已导完（可 [`Self::finish`]）；`true` = 还有段，回主循环
    /// 等下一片让瓦片插队。导入失败返回 `Err`（文案与同步路径逐字一致；调用方把它经 `tx`
    /// 回传后本状态 Drop 关柄）。
    pub(crate) fn step_import(&mut self) -> Result<bool> {
        debug_assert_eq!(self.phase, ExportPhase::Importing);
        if self.next >= self.seq.len() {
            return Ok(false);
        }
        import_one_segment(
            self.bindings,
            self.dst,
            self.raw_src,
            &self.seq,
            &mut self.next,
            &mut self.dest_count,
        )?;
        Ok(true)
    }

    /// 收尾落盘（全部段导完后调用）：目标文档 `FPDF_SaveAsCopy` 原子落盘 `out` → 关两柄 →
    /// 回传 `Ok(seq.len())`（去重后页数）。落盘失败回传原样 `Err`（文案与同步路径逐字一致）。
    pub(crate) fn finish(&mut self) -> Result<usize> {
        debug_assert_eq!(self.phase, ExportPhase::Importing);
        // 收尾即关柄：先取空两柄（置 null，[`Drop`] 不再重复关），再保存+关闭。
        let raw = std::mem::replace(&mut self.raw_src, std::ptr::null_mut());
        let dst = std::mem::replace(&mut self.dst, std::ptr::null_mut());
        let res = unsafe { save_raw_doc_to_file(self.bindings, dst, &self.out) };
        unsafe {
            self.bindings.FPDF_CloseDocument(dst);
            self.bindings.FPDF_CloseDocument(raw);
        }
        res.map(|()| self.seq.len())
    }
}

impl Drop for PendingExport<'_> {
    fn drop(&mut self) {
        // 兜底关柄：`finish` 已把两柄置 null（这里跳过）；其余中止/错误路径（导入失败、
        // 落盘失败）在此释放，防句柄泄漏且目标文件不受影响。
        unsafe {
            if !self.dst.is_null() {
                self.bindings.FPDF_CloseDocument(self.dst);
            }
            if !self.raw_src.is_null() {
                self.bindings.FPDF_CloseDocument(self.raw_src);
            }
        }
    }
}

/// 页面操作的结果载荷（[`WorkerMsg::MemOpInsert`] / [`WorkerMsg::MemOpDelete`]）：含操作前
/// 内存镜像（撤销 / 测试 MD5 用）、操作后新镜像（viewer 内存级重载）与新页数。
#[derive(Debug, Clone)]
pub struct MemOpResult {
    /// 操作前的内存工作副本（撤销恢复用）。
    pub before: Vec<u8>,
    /// 操作后的新内存工作副本（viewer 重载显示用）。
    pub after: Vec<u8>,
    /// 操作后的页数。
    pub count: usize,
}

/// worker 内“载入 raw 句柄 → edit 修改 → 重编码内存 bytes（**零磁盘**）”的统一骨架。
///
/// 仅产出内存产物 `(new_bytes, count)`，**不落盘、不动 stores**——磁盘写 + stores 更新 +
/// view 回传由 parser 侧在独立 IO 线程落盘完成后统一收口（见 [`WriteIoDriver`] 与
/// parser.rs `drain_write_io`）。语义与旧同步 `writeback_edit` **逐字节一致**：
/// `new_bytes` = 同一份 `save_raw_doc_to_bytes` 重编码产物，写出的文件字节不变；只是
/// 「落盘成功才更新 stores / 才回传 Ok」的现状语义被推迟到 IO 完成那一刻执行。
///
/// - `edit` 闭包在 raw 句柄上做修改并返回「结果数」（注释条数 / 新页数）；
/// - 成功：raw 仍活时经 [`save_raw_doc_to_bytes`] 重编码成内存 bytes（SaveAsCopy 须在
///   CloseDocument 前调用），返回 `(bytes, count)`；
/// - 失败路径：关闭 raw 句柄后原样上抛，stores / 目标文件不受影响。
///
/// T3：源镜像先经 [`materialize_stores`] 惰性取（缺镜像即从 live doc SaveAsCopy 物化一次）。
pub(crate) fn writeback_edit_prepare(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    edit: impl FnOnce(&dyn PdfiumLibraryBindings, FPDF_DOCUMENT) -> Result<usize>,
) -> Result<(Vec<u8>, usize)> {
    let bytes = materialize_stores(st)?;
    unsafe {
        let raw = load_raw_doc(bindings, &bytes)?;
        let result_out = match edit(bindings, raw) {
            Ok(n) => {
                // raw 仍活时先重编码出新内容 bytes（SaveAsCopy 须在 CloseDocument 前调用）。
                let new_bytes = match save_raw_doc_to_bytes(bindings, raw) {
                    Ok(b) => b,
                    Err(e) => {
                        bindings.FPDF_CloseDocument(raw);
                        return Err(e);
                    }
                };
                bindings.FPDF_CloseDocument(raw);
                (new_bytes, n)
            }
            Err(e) => {
                bindings.FPDF_CloseDocument(raw);
                return Err(e);
            }
        };
        Ok(result_out)
    }
}

/// worker 内“保存”（[`WorkerMsg::Save`]）的**内存准备**：惰性物化 stores → 载入自有 raw
/// 句柄 → `FPDF_SaveAsCopy` 重编码成内存 bytes（等价旧同步路径写出的字节，零磁盘）。
/// 不动 stores、不落盘；落盘由 parser 侧经 IO 线程完成。
pub(crate) fn writeback_save_prepare(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
) -> Result<Vec<u8>> {
    let bytes = materialize_stores(st)?;
    unsafe {
        let raw = load_raw_doc(bindings, &bytes)?;
        let out = save_raw_doc_to_bytes(bindings, raw);
        bindings.FPDF_CloseDocument(raw);
        out
    }
}

/// worker 内“提取单页”（[`WorkerMsg::ExtractPage`]）的**内存准备**：物化 stores → 载入
/// 自有 raw 文档 → 新建目标文档并 `FPDF_ImportPages` 单页 → 重编码成内存 bytes（等价旧
/// 同步路径写出的字节，零磁盘）。不动 stores、不落盘。
pub(crate) fn writeback_extract_prepare(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    index: usize,
) -> Result<Vec<u8>> {
    let bytes = materialize_stores(st)?;
    unsafe {
        let raw_src = load_raw_doc(bindings, &bytes)?;
        let raw_dst = bindings.FPDF_CreateNewDocument();
        if raw_dst.is_null() {
            bindings.FPDF_CloseDocument(raw_src);
            return Err(anyhow!("FPDF_CreateNewDocument 失败"));
        }
        // pagerange 为 1 基页码串；index=0 表示插入到新文档开头
        let range = (index + 1).to_string();
        let ok = bindings.FPDF_ImportPages(raw_dst, raw_src, &range, 0);
        if !bindings.is_true(ok) {
            bindings.FPDF_CloseDocument(raw_dst);
            bindings.FPDF_CloseDocument(raw_src);
            return Err(anyhow!("提取第 {index} 页失败"));
        }
        let out = save_raw_doc_to_bytes(bindings, raw_dst);
        bindings.FPDF_CloseDocument(raw_dst);
        bindings.FPDF_CloseDocument(raw_src);
        out
    }
}

/// worker 内“拆分”（[`WorkerMsg::SplitToFile`]）的**内存准备**：物化 stores → 载入自有 raw
/// 句柄 → 校验 → 建目标文档并逐段导入拆分区间 → 重编码成 `extracted`（等价旧
/// `save_raw_doc_to_file(dst, out)` 写出的字节）→ 从 raw 移除区间 → 重编码出 `after` 镜像。
///
/// 全部 FPDF 工作在 worker 完成、**零磁盘**；返回 `(extracted, written, mem)`：
/// - `extracted` = 拆分出的区段内容（待经 IO 线程落盘 `out`）；
/// - `written` = 区段页数（IO 成功后回传 view 用）；
/// - `mem` = 当前文档移除区间后的 `MemOpResult`（`before`/`after`/`count`，IO 成功后才
///   提交 stores 并把 `after` 回传 view——保证「拆出文件真正落盘后当前文档才更新」语义，
///   与旧同步路径「文件写失败 → 整个操作 Err、当前文档不变」逐字一致）。
pub(crate) fn writeback_split_prepare(
    st: &mut DocState<'_>,
    bindings: &dyn PdfiumLibraryBindings,
    start: usize,
    end: usize,
) -> Result<(Vec<u8>, usize, MemOpResult)> {
    let before = materialize_stores(st)?.to_vec();
    unsafe {
        let raw = load_raw_doc(bindings, &before)?;
        // 严格校验第一步（先校验后动手，防越界/空区间做无用功）：
        let fail = |raw: FPDF_DOCUMENT, e: anyhow::Error| -> Result<(Vec<u8>, usize, MemOpResult)> {
            bindings.FPDF_CloseDocument(raw);
            Err(e)
        };
        let count = bindings.FPDF_GetPageCount(raw) as usize;
        if start > end {
            return fail(raw, anyhow!("拆分区间起点 {start} 不能大于终点 {end}"));
        }
        if end >= count {
            return fail(
                raw,
                anyhow!("拆分区间越界：{start}..={end}（共 {count} 页）"),
            );
        }
        let len = end - start + 1;
        if len >= count {
            return fail(
                raw,
                anyhow!("拆分将移除全部 {count} 页（须保留至少 1 页）"),
            );
        }
        // ① 区间页按原序（升序连续段）建目标文档并重编码成内存 bytes（等价旧同步路径
        //    `save_raw_doc_to_file(dst, out)` 写出的字节，零磁盘）。
        let seq: Vec<usize> = (start..=end).collect();
        let dst = match new_doc_importing_seq(bindings, raw, &seq) {
            Ok(d) => d,
            Err(e) => return fail(raw, e),
        };
        let extracted = match save_raw_doc_to_bytes(bindings, dst) {
            Ok(b) => b,
            Err(e) => {
                bindings.FPDF_CloseDocument(dst);
                return fail(raw, e);
            }
        };
        bindings.FPDF_CloseDocument(dst);
        // ② 从当前移除该区间：降序删（先删高位，低位下标不受已删高位位移影响——升序删会因
        //    下标位移错删）。
        let mut idx = end as c_int;
        loop {
            bindings.FPDFPage_Delete(raw, idx);
            if idx == start as c_int {
                break;
            }
            idx -= 1;
        }
        // ③ 剩余内容重编码成 after 镜像（= 旧 writeback_edit_mem 的 `after`，逐字节一致）。
        let after = match save_raw_doc_to_bytes(bindings, raw) {
            Ok(b) => b,
            Err(e) => return fail(raw, e),
        };
        let new_count = bindings.FPDF_GetPageCount(raw) as usize;
        bindings.FPDF_CloseDocument(raw);
        Ok((
            extracted,
            seq.len(),
            MemOpResult {
                before,
                after,
                count: new_count,
            },
        ))
    }
}

/// 在 raw 句柄文档上逐条创建标准注释（Highlight / StrikeOut / Underline）并回填几何。
///
/// 坐标约定：`QuadsPt` 为 PDF 用户空间坐标（y 向上、原点页左下）。PDF 的 QuadPoints
/// 顶点序按 pdfium-render 官方姿势（自底左起逆时针：BL→BR→TR→TL，见其
/// create_squiggly_annotation_under_object）；注释外接矩形 = 全部 quad 的包围盒。
pub(crate) fn apply_annotations_raw(
    bindings: &dyn PdfiumLibraryBindings,
    doc_handle: FPDF_DOCUMENT,
    items: &[AnnotateItem],
) -> Result<usize> {
    for item in items {
        let page = unsafe { bindings.FPDF_LoadPage(doc_handle, item.page_index as c_int) };
        if page.is_null() {
            return Err(anyhow!("写回注释：无法加载第 {} 页", item.page_index));
        }
        let annot = unsafe { bindings.FPDFPage_CreateAnnot(page, item.kind.fpdf_subtype()) };
        if annot.is_null() {
            unsafe { bindings.FPDF_ClosePage(page) };
            return Err(anyhow!(
                "写回注释：FPDFPage_CreateAnnot 失败（第 {} 页）",
                item.page_index
            ));
        }
        // 默认色（Phase B 由 UI 定制）；注释级透明度 /CA：高亮半透明、删除线/下划线不透明
        let (r, g, b) = item.kind.default_color();
        let ca_alpha = if item.kind == AnnotKind::Highlight {
            APOBJ_HIGHLIGHT_A
        } else {
            255
        };
        unsafe {
            bindings.FPDFAnnot_SetColor(annot, FPDFANNOT_COLORTYPE_COLOR, r, g, b, ca_alpha);
        }
        // 外接矩形（FS_RECTF 字段为 left/top/right/bottom，PDF 用户空间 y 向上）
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::INFINITY;
        let mut top = f32::NEG_INFINITY;
        for q in &item.quads {
            left = left.min(q.x0.min(q.x1));
            right = right.max(q.x0.max(q.x1));
            bottom = bottom.min(q.y0.min(q.y1));
            top = top.max(q.y0.max(q.y1));
        }
        if !(left.is_finite() && right.is_finite() && bottom.is_finite() && top.is_finite()) {
            unsafe { bindings.FPDFPage_CloseAnnot(annot) };
            unsafe { bindings.FPDF_ClosePage(page) };
            return Err(anyhow!(
                "写回注释：quad 坐标非法（第 {} 页）",
                item.page_index
            ));
        }
        let rect = FS_RECTF {
            left,
            top,
            right,
            bottom,
        };
        unsafe {
            bindings.FPDFAnnot_SetRect(annot, &rect);
            for q in &item.quads {
                let qp = FS_QUADPOINTSF {
                    x1: q.x0,
                    y1: q.y0, // 左下
                    x2: q.x1,
                    y2: q.y0, // 右下
                    x3: q.x1,
                    y3: q.y1, // 右上
                    x4: q.x0,
                    y4: q.y1, // 左上
                };
                bindings.FPDFAnnot_AppendAttachmentPoints(annot, &qp);
            }
            // 默认可见 + 随打印输出（PDF 标准 AnnotationFlag 的 Print 位）
            bindings.FPDFAnnot_SetFlags(annot, FPDF_ANNOT_FLAG_PRINT);
        }
        // 生成外观流（关键，诊断实证）：只设 Rect/QuadPoints/Color 的话，存盘后注释字典里
        // **没有 /AP**（文件里有 /Annots+/Subtype+/QuadPoints 但无 /AP），重新打开渲染时
        // pdfium 对无外观流的注释整页像素零差异；FPDFAnnot_AppendObject 仅支持 ink/stamp
        // 子类型（Highlight/Underline/StrikeOut 都会失败）→ 只能用 `FPDFAnnot_SetAP` 手写
        // 外观内容。实测本机 pdfium(.8035)：SetAP 生成的 /AP/N Form XObject 的 **BBox =
        // 注释矩形（页用户空间坐标）**、无 /Matrix，即内容按**页坐标**绘制（不是 BBox 的
        // 0..W×0..H 局部坐标）——若按局部坐标写会被裁剪在注释矩形外、整页像素零差异。
        let (fr, fg, fb) = item.kind.default_color();
        // 高亮半透明：pdfium 的 SetAP 已自动在 AP 的 /Resources 里生成
        // `ExtGState/GS (CA=.431)`（因为 SetColor 传了 alpha<255），内容里须显式 `/GS gs`
        // 激活它才会半透明（否则 ExtGState 定义但未被引用 = 纯色填充覆盖正文）；不透明类型无 gs。
        let mut content = String::from("q\n");
        if item.kind == AnnotKind::Highlight {
            content.push_str("/GS gs\n");
        }
        content.push_str(&format!(
            "{} {} {} rg\n",
            fr as f32 / 255.0,
            fg as f32 / 255.0,
            fb as f32 / 255.0
        ));
        for q in &item.quads {
            let (qx0, qy0) = (q.x0.min(q.x1), q.y0.min(q.y1));
            let (qx1, qy1) = (q.x0.max(q.x1), q.y0.max(q.y1));
            let (qw, qh) = ((qx1 - qx0).max(1.0), (qy1 - qy0).max(1.0));
            let (ly, lh) = match item.kind {
                // 高亮整块填充；删除线居中细条；下划线贴底——全部用页坐标
                AnnotKind::Highlight => (qy0, qh),
                AnnotKind::Strikeout => {
                    let c = (qy0 + qy1) * 0.5;
                    (c - APOBJ_LINE_H * 0.5, APOBJ_LINE_H)
                }
                AnnotKind::Underline => (qy0 - APOBJ_LINE_H * 0.25, APOBJ_LINE_H),
            };
            content.push_str(&format!("{} {} {} {} re f\n", qx0, ly, qw, lh));
        }
        content.push('Q');
        // FPDF_WIDESTRING（FPDFAnnot_SetAP 只收指针无长度）按 pdfium C 约定必须 C 风格
        // **u16 零结尾**（对照 pdfium-render utils::utf16le 注释「expects C-style null
        // termination」）——补尾零防 pdfium 端 wcslen 越过缓冲区读到随机零（隐性越界）。
        let mut wide: Vec<u16> = content.encode_utf16().collect();
        wide.push(0);
        let ok = unsafe {
            bindings.FPDFAnnot_SetAP(
                annot,
                0, // FPDF_ANNOT_APPEARANCEMODE_NORMAL
                wide.as_ptr(),
            )
        };
        if !bindings.is_true(ok) {
            unsafe {
                bindings.FPDFPage_CloseAnnot(annot);
                bindings.FPDF_ClosePage(page);
            }
            return Err(anyhow!(
                "写回注释：FPDFAnnot_SetAP 失败（第 {} 页）",
                item.page_index
            ));
        }
        unsafe {
            bindings.FPDFPage_CloseAnnot(annot);
            bindings.FPDF_ClosePage(page);
        }
    }
    Ok(items.len())
}

/// FPDF_ANNOT_FLAG_PRINT：注释随打印输出（去掉了默认的 INVISIBLE/HIDDEN 显隐影响，
/// 默认 0 = 可见 + 可打印位置 1）。
const FPDF_ANNOT_FLAG_PRINT: c_int = 4;
/// FPDFANNOT_COLORTYPE_Color：注释描边/填充色（0）。
const FPDFANNOT_COLORTYPE_COLOR: u32 = 0;

/// 写回落盘临时文件序号（同目录并发写回防撞名；worker 单线程串行本不应并发，兜底）。
///
/// 跨可见性（模块重组）：`parser/tests.rs` 引用（测验原子写盘序号）→ 升 `pub(crate)`。
pub(crate) static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 删除线/下划线细条的视觉厚度（PDF 点，~1px@72dpi；与待存叠加层 `render` 的 ~1.5pt 对齐）。
const APOBJ_LINE_H: f32 = 1.5;
/// 高亮注释注释级透明度（/CA，0-255）：≈0.43 半透明，正文不被遮挡。
const APOBJ_HIGHLIGHT_A: u32 = 110;

/// 读回某页注释（only-read，走 pdfium-render 高层 `page.annotations()`；供测试断言/Phase B）。
/// 只摘 Highlight/Underline/Strikeout 的几何：每个附件点多边形折算成 quad 包围盒（PDF 点）。
pub(crate) fn read_annotations(
    doc: &PdfDocument<'_>,
    page_index: usize,
) -> Option<Vec<AnnotationInfo>> {
    use PdfPageAnnotationType as T;
    let page = doc.pages().get(page_index as i32).ok()?;
    let mut out = Vec::new();
    for a in page.annotations().iter() {
        let kind = match a.annotation_type() {
            T::Highlight => AnnotKind::Highlight,
            T::Underline => AnnotKind::Underline,
            T::Strikeout => AnnotKind::Strikeout,
            _ => continue,
        };
        let mut quads = Vec::new();
        for qp in a.attachment_points().iter() {
            let (l, r) = (
                qp.left().value.min(qp.right().value),
                qp.left().value.max(qp.right().value),
            );
            let (b, t) = (
                qp.bottom().value.min(qp.top().value),
                qp.bottom().value.max(qp.top().value),
            );
            quads.push(QuadPt {
                x0: l,
                y0: b,
                x1: r,
                y1: t,
            });
        }
        if quads.is_empty() {
            continue;
        }
        out.push(AnnotationInfo { kind, quads });
    }
    Some(out)
}

/// 从文档书签树提取自包含的目录条目（标题 + 层级 + 目标页码）。
///
/// 深度优先先序展开（pdfium `bookmarks().iter()` 即 DF 先序）。每个书签的层级 =
/// 其父链长度（`parent()` 链递推）；目标页码取书签指向的 destination，
/// 解析失败（如指向外部/无页码）记为 `usize::MAX`。
///
/// 跨簇可见性（模块重组）：根 `run` 的 Open 分支调用 → 升 `pub(crate)`。
pub(crate) fn extract_outline(doc: &PdfDocument<'_>) -> Vec<PdfOutlineEntry> {
    let mut out = Vec::new();
    for bookmark in doc.bookmarks().iter() {
        let title = bookmark.title().unwrap_or_default();
        if title.trim().is_empty() {
            continue;
        }
        let page_index = bookmark
            .destination()
            .and_then(|d| d.page_index().ok().map(|i| i as usize))
            .unwrap_or(usize::MAX);
        // 层级 = 父链长度
        let mut level = 0usize;
        let mut parent = bookmark.parent();
        while let Some(p) = parent {
            level += 1;
            parent = p.parent();
        }
        out.push(PdfOutlineEntry {
            title,
            level,
            page_index,
        });
    }
    out
}
