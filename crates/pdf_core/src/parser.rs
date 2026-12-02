//! PDF 底层原语（pdfium-render）：定位 DLL、进程级单工作线程、多文档逐页栅格化。
//!
//! pdfium 是 native 内核（Edge 同源），单页栅格化快，首次浏览即流畅。
//!
//! 本模块已按「根 + 同名目录」拆为 8 个子模块（纯模块重组/可见性升格，无逻辑改动）：
//! `pdfium`（DLL 引导）/ `types`（全部数据型）/ `writeback`（写回/导出/注解）/ `cache`
//! （raw 缓存预算）/ `render`（渲染簇）/ `grid`（网格缓存）/ `extract`（文本/图片抽取）/
//! `search`（检索簇）。根模块保留「消息与主循环核心」：`WorkerMsg` + [`PdfWorker`] +
//! [`PdfWorker::run`] 大循环 + `shared_worker` / `enqueue_msg` / `fpdf_last_error` /
//! `next_doc_id`。各子模块的对外项经下方 `pub use X::*`（glob）统一重导出，旧路径
//! `pdf_core::parser::X` 保持不变。
//!
//! ## 单例工作线程架构
//!
//! **进程级单例后台线程** [`shared_worker()`]：第一次用到时启动；工作线程在自己的
//! 作用域内持有一个 `Pdfium`（唯一一次 `new`）与一个 `HashMap<DocId, PdfDocument>`，
//! 通过 mpsc 接收 `Open / Dims / Render / Close` 命令。所有 [`PdfViewer`] 拿到的
//! [`PdfWorker`] 只是这个单例句柄的克隆（`Arc`），真正干活始终是同一线程——既绕开了
//! "只能绑定一次"，也让多文档共存（各阅读器各占一个 `DocId`）。
//!
//! [`PdfViewer`]: super::view::PdfViewer

mod cache;
mod extract;
mod grid;
mod pdfium;
mod print;
mod render;
mod search;
mod text_cache;
mod types;
mod writeback;

pub use cache::*;
pub use extract::*;
pub use grid::*;
pub(crate) use pdfium::*;
pub(crate) use render::*;
pub use search::*;
pub(crate) use text_cache::*;
pub use types::*;
pub use writeback::*;

use std::collections::{HashMap, HashSet, VecDeque};
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use anyhow::{Context as _, Result, anyhow};
use pdfium_render::prelude::*;

use crate::recolor::RecolorParams;

/// 批S1：worker **实际启动**的整页封面渲染计数（`WorkerMsg::Render` 出队即要调 pdfium 时
/// `+1`，世代/缩放 drop **不计**）。给风暴回归测试与探针一个「真启动数」通道（对齐网格侧
/// `grid_render_count` 的既有姿势；VUICK_PDF_TIMING 只打 stderr、无法在测试内断言）。
/// 只计整页 `Render`（封面/首屏），不含 `RenderPreview`（半密度瞬态底）与 `RenderTile`。
static COVER_RENDER_STARTS: AtomicU64 = AtomicU64::new(0);

/// 见 [`COVER_RENDER_STARTS`]：当前 worker 累计启动的整页封面渲染数（回归断言用差值）。
pub fn cover_render_started() -> u64 {
    COVER_RENDER_STARTS.load(Ordering::Relaxed)
}

/// 批S2：worker **实际启动**的网格缩略图渲染计数（同 [`grid_render_count`] 的同一原子——
/// `render_grid` 未命中缓存真调 pdfium 时 +1，**缓存命中/世代 drop 不计**）。给网格风暴回归
/// 判别式与探针一个「真启动数」通道（`grid_render_count` 在 `parser::grid` 内是 `pub(crate)`，
/// 无法从 `pdf` crate 测试引用——本层包装成 `pub` 重导出，对齐 [`cover_render_started`] 姿势）。
pub fn grid_render_started() -> u64 {
    crate::parser::grid::grid_render_count()
}

/// 批G2-P1a：worker **路径直开成功**计数（`WorkerMsg::OpenPath` 里 `load_pdf_from_file`
/// 成功并登记文档后 +1）。给「路径直开分支真实执行、非静默回退字节」判别式一个可断言的
/// 通道（判定与 [`COVER_RENDER_STARTS`] 同姿势：只用差值，不依赖绝对数）。
static PATH_OPEN_OK: AtomicU64 = AtomicU64::new(0);
pub fn path_open_started() -> u64 {
    PATH_OPEN_OK.load(Ordering::Relaxed)
}

/// 批G2-B：worker **实际启动 outline 提取**计数（`WorkerMsg::Outline` 出队真调
/// `extract_outline` 时 +1）。判别式「Open 返回不阻塞 outline（撤异步=红）/ 后台提取
/// 必达（撤后台=红）」用差值——`VUICK_PDF_TIMING` 只打 stderr、无法在测试内断言，
/// 计数器才是可断言的通道（同 [`COVER_RENDER_STARTS`] 姿势）。
static OUTLINE_EXTRACT_STARTS: AtomicU64 = AtomicU64::new(0);
pub fn outline_extract_started() -> u64 {
    OUTLINE_EXTRACT_STARTS.load(Ordering::Relaxed)
}

/// **死 pending 自愈（B 方案）：worker 世代/缩放守卫 drop 后回发 void 的计数**。
/// render_q/mid_q/thumb_q 出队时 `enqueue-n_gen < navigate_gen[doc]` 或
/// `enqueue-zoom < zoom_epoch_mirror[doc]` → 该请求**永不渲染**（版本已过期）→ 向请求
/// 通道回发 `None`（void），让 view 侧 `collect_*_results` 移除对应 pending 条目、释放
/// 预算并允许重派（见 [`void_render_request`]）。计数器 = 高倍收口时「守卫真命中、void
/// 真回发」的判别通道（K173 防假绿：撤 void = A1 红；本计数证明 void 路径被真实走到）。
/// 只计 render 类（Render/RenderTile/RenderPreview/Mid/Thumb）；`Close` 等非渲染类无世代
/// 比对、不参与。
static RENDER_GUARD_VOIDED: AtomicU64 = AtomicU64::new(0);

/// 见 [`RENDER_GUARD_VOIDED`]：当前 worker 累计回发的 guard-void 数（回归断言用差值）。
pub fn render_guard_voided() -> u64 {
    RENDER_GUARD_VOIDED.load(Ordering::Relaxed)
}

/// **死 pending 自愈（B 方案）：世代/缩放守卫 drop 时向请求通道回发 void（`None`）**。
/// 守卫命中 = 该请求已过期、worker **永不渲染也永不回传**（`continue` 直接丢弃会把
/// `tx` 一并 drop，view 侧 pending 条目永远收不到信号 → 死占预算、可见组永不齐、
/// 高倍正文停在糊底——ZOOM_MAX=8 收口冻结根因）。逐变体把 `tx` 取出并 `send(None)`：
/// view 侧 `collect_*_results` 收到 `None` 即移除 pending（`collect_finished` 归入
/// finished → `let Some(res) = res else { continue }` 只删条目；或中清/缩略逻辑同时复位
/// `loading` 标志），随后 `plan_tiles_in_window` 不再视其为在途 → 按当前世代重派。
/// **不改守卫语义**（该 drop 时照样 drop，只在 drop 前多回发一条 void）；合法在途
/// （世代 == 镜像，worker 正在渲）永不触发守卫 → 永不收到 void → 不受影响。
fn void_render_request(msg: &WorkerMsg) {
    match msg {
        WorkerMsg::Render(_, _, tx)
        | WorkerMsg::RenderPreview(_, _, tx)
        | WorkerMsg::Mid(_, _, _, tx)
        | WorkerMsg::Thumb(_, _, tx) => {
            let _ = tx.send(None);
        }
        WorkerMsg::RenderTile(_, _, tx) => {
            let _ = tx.send(None);
        }
        _ => {}
    }
}

enum WorkerMsg {
    Open(DocId, Vec<u8>, mpsc::Sender<Result<OpenPayload>>),
    /// **路径直开（批G2-P1a）**：用 `load_pdf_from_file`（Rust `File::open` + 经
    /// `FPDF_LoadCustomDocument` 的惰性按需读块）打开磁盘 PDF，**不整档读入内存**——超大
    /// 扫描书不再 `fs::read` 整份 + pdfium 各持一份 ≈ 2× 源字节驻留。中文路径安全：
    /// Path 不经过 `FPDF_LoadDocument` 的 UTF-8 C 串，由 std `File::open` 走平台宽字符；
    /// 失败回 Err（view 层 [`PdfWorker::open_from_path_fallback`] 回退字节打开，永不回归
    /// 旧路径）。回传页尺寸（结构解析，同 [`WorkerMsg::Open`]，见 `OpenPath` 分支）。
    OpenPath(DocId, PathBuf, mpsc::Sender<Result<PageDims>>),
    /// **后台 outline 提取（批G2-B）**：[`WorkerMsg::Open`] 只回 dims（打开首帧不被 TOC
    /// 重文档拖后），目录由本消息在 worker 后台提取并经 `tx` 送回；view 异步填入 +
    /// notify（侧边栏目录刷新）。文档不存在/已关 → 回空目录（view 侧保持现状）。
    Outline(DocId, mpsc::Sender<Vec<PdfOutlineEntry>>),
    #[allow(dead_code)] // 回归测试渲染整页（文本对齐、贴片比对）使用
    Render(DocId, RenderRequest, mpsc::Sender<Option<RenderResult>>),
    /// F4 预取走廊的**半密度整页预览**渲染（0.5× 封面密度，`request_render_preview` 发送）：
    /// 与整页 `Render` 同优先（render_q）、同几何（`render_page` 按 `req.scale` 出全页位图），
    /// 但按 `RawKind::Mid` 语义**不入 raw 缓存、不参与重着色刷新**——廊封面是瞬态低清底图
    /// （就像中清/缩略一样），raw 入缓存只会挤出可见封面/瓦片原图（预算空转、切档无消费方）。
    RenderPreview(DocId, RenderRequest, mpsc::Sender<Option<RenderResult>>),
    /// 瓦片渲染（主内容路径）：只栅格化一页的一格（~512px）。与全尺寸 Render 同一
    /// 优先级（视口内容优先），worker 内实现见 [`render_tile`]。
    RenderTile(DocId, TileRequest, mpsc::Sender<Option<TileResult>>),
    /// L0.5 中清页渲染（~520px × DPI，~5ms/张）。优先级低于全尺寸 Render、高于缩略图
    /// Thumb：快速拖动时用中清页保证可辨识度，同时比全清便宜 ~6×。
    /// `scale_factor` 使目标宽度按显示 DPI 推导（DPI>1 时预览仍锐利，不经 GPU 上采样发糊）。
    Mid(DocId, usize, f32, mpsc::Sender<Option<RenderResult>>),
    /// L0 缩略图渲染（低清晰度、~1ms/张）。优先级从高到低：Render/RenderTile > Mid >
    /// Thumb > Text——拖动期间先铺中清/缩略占位，瓦片随后补齐。
    Thumb(DocId, usize, mpsc::Sender<Option<RenderResult>>),
    /// 网格视图（Grid 档）缩略图渲染：按目标卡宽（逻辑 px）× DPI 的目标像素宽渲染，
    /// 结果与 [`WorkerMsg::Thumb`] 同构（`RenderResult`，view 直接可画）。
    /// **独立网格缓存**（预算 LRU，绝不与 THUMB/MID/raw/cover 互扰）＋**背景信道**
    /// 调度（**最低优先级**：render > mid > thumb > rest > grid，只在 render/mid/thumb/
    /// rest 均空时才出队，见 run 循环 3.5）——网格模式下绝不阻塞/饿死阅读器任何既有
    /// 请求（含 Open/Close/Text/Search 等 rest 类）。worker 内实现见 [`render_grid`]。
    Grid(DocId, usize, f32, f32, mpsc::Sender<Option<RenderResult>>),
    /// **网格带宽预熟（本线）**：view 进入网格 / 网格卡宽变化 / 滚动重定中心时推送，携带
    /// **全清档**与**低清快速档**两档目标卡宽（逻辑 px）× DPI 的目标像素宽口径（`card_width ×
    /// scale_factor`，与 `Grid` 消息同构）+ **带宽几何**（[`GridPrewarmGeom`]：中心页 + 近/中带
    /// 页区间）。worker 侧开启「以视口中心页为核心的水平带宽」空闲预熟：四桶全空 + 无在途
    /// 检索/刷新时，把当前文档近带页经 [`render_grid`] **两档**（全清 + 低清）、中带页**仅
    /// 低清**直接算好写进 `grid_cache`（不经 view round-trip、不重开 pdfium），每渲 1 页回主
    /// 循环查队列——任何真实消息（含阅读模式请求）到达即被抢占（预熟只在全部队列空时推进，
    /// 优先级天然最低，绝不耽误阅读）。
    /// 文档关闭/切换/重着色（recolor）时预熟游标重置（见 run 循环各分支）。
    /// 预熟从**中心页起双向交替外扩**（近带全清+低清、中带仅低清、更远不预熟），窗口刷齐即
    /// 自然 idle 停（**不再整本推进**）——长文档预熟有界常驻几十 MB，整本 242p 超
    /// GRID_CACHE_FULL_DOC_MAX 256MB 触发的 LRU 滑动窗 / 永不完成负资产根治。滚动把中心重定
    /// → view 推送新几何 → worker 从新中心重扫（旧窗口已缓存页快速跳过）。两档都预熟因为
    /// **滚动风暴走低清桶、idle 升级走全清桶**——任一方向/时刻的滚动命中缓存才能真零闪
    /// （低清已在途的页全清升级由 idle 重派；预熟只是把两档都补齐进 cache，滚动只命中不重栅）。
    SetGridPrewarm(DocId, f32, f32, f32, GridPrewarmGeom),
    Close(DocId),
    /// 请求某页文本层数据（懒加载：仅选中/复制/搜索时调用）。**低优先级**：
    /// worker 调度保证绝不排在栅格化（Render）之后执行。
    Text(DocId, usize, mpsc::Sender<Option<PageText>>),
    /// 请求某页的**光栅图片盒列表**（懒加载：仅点击/右键命中图片时按需调用）。
    /// 低优先级（同 Text），回传该页全部 raster Image 对象的 PDF 点包围盒 + 自然分辨率
    /// （空 vec = 该页无图片；None = 文档/页不存在）。
    PageImages(DocId, usize, mpsc::Sender<Option<Vec<PdfImageBox>>>),
    /// 请求某页某图片对象按**自然分辨率**取回紧凑 BGRA 像素（「复制图片」专用；
    /// 应用滤镜/掩码后的 processed 位图）。`obj_index` 对不上 / 取位图失败 → None。
    ImagePixels(
        DocId,
        usize,
        usize,
        u32,
        u32,
        mpsc::Sender<Option<PdfImagePixels>>,
    ),
    /// 请求文档级检索（懒加载，低优先级；全页文本层扫描）。
    Search(DocId, String, mpsc::Sender<Option<PdfSearchResults>>),
    /// **写回注释并落盘**：worker 内把内存 bytes 载入「自有 raw 句柄」
    /// （`FPDF_LoadMemDocument64`）→ 在 raw doc 上建注释 → `FPDF_SaveAsCopy`
    /// （自制 `FPDF_FILEWRITE`，先写同目录临时文件再原子替换 `output_path`）。
    /// 成功回传实际写入的注释条数，并更新内存 bytes（后续操作基于新内容）。
    /// viewer 收到成功后走 Close→Open 同 path 流程重载（见 view 的 modify 相关方法）。
    Annotate(
        DocId,
        Vec<AnnotateItem>,
        PathBuf,
        mpsc::Sender<Result<usize>>,
    ),
    /// 插入空白页并落盘：`at_index` = 新页插入位置（0 基；= page_count 即末尾追加）。
    /// 成功回传**新页数**。
    InsertBlankPage(DocId, usize, f32, f32, PathBuf, mpsc::Sender<Result<usize>>),
    /// 删除页面并落盘（index 越界或仅剩 1 页 → Err）。成功回传**新页数**。
    DeletePage(DocId, usize, PathBuf, mpsc::Sender<Result<usize>>),
    /// 把单页提取成独立 PDF 文件（raw 句柄：`FPDF_CreateNewDocument` + `FPDF_ImportPages`）。
    ExtractPage(DocId, usize, PathBuf, mpsc::Sender<Result<()>>),
    /// 显式把当前内存 bytes 重新编码落盘到 `path`（无内容修改的另存/刷新）。
    Save(DocId, PathBuf, mpsc::Sender<Result<()>>),
    /// **内存级**插入空白页（待保存模型）：只改 worker 内 stores 内存工作副本（新镜像
    /// 用 [`save_raw_doc_to_bytes`] 产出），**不碰磁盘**。成功回传 [`MemOpResult`]
    /// （before=操作前镜像 / after=新镜像 / count=新页数）。与 [`WorkerMsg::InsertBlankPage`]
    /// 区别：后者落盘到 `output_path`，本消息仅内存。
    MemOpInsert(DocId, usize, f32, f32, mpsc::Sender<Result<MemOpResult>>),
    /// **内存级**删除页面（待保存模型）：守卫同磁盘版（越界 / 仅剩 1 页 → Err），
    /// 只改 stores、不碰磁盘。成功回传 [`MemOpResult`]。
    MemOpDelete(DocId, usize, mpsc::Sender<Result<MemOpResult>>),
    /// **内存级**重排页序（待保存模型）：`new_order` 为 0 基**全排列**（长度 = 当前页数、
    /// 0..n 每值恰一次；任何不合法 → 立即 Err 且文档不变、无副作用）。生效机制 =
    /// `FPDF_CreateNewDocument` + 按新序「值连续的升序段」逐段 `FPDF_ImportPages`（pagerange
    /// 只能表达升序连续段；任意排列按段序多次 import 追加成目标序，对齐既有页操作
    /// [`WorkerMsg::ExtractPage`] 的 fps 精度/保真口径，不做字节级保真）。重排后总页数不变。
    /// 只改 stores、不碰磁盘。成功回传 [`MemOpResult`]。
    MemOpReorder(DocId, Vec<usize>, mpsc::Sender<Result<MemOpResult>>),
    /// **内存级**批量删除页面（待保存模型）：`pages` 为 0 基待删页数组；逐页校验
    /// （每页 < 当前页数、去重后全有效；非法 → Err）+ 保留至少 1 页（对齐单页删除
    /// 「不能删除仅剩的 1 页」不变式），随后按索引**降序**循环走既有单页内存删除
    /// （升序删会因下标位移错删）。只改 stores、不碰磁盘。成功回传 [`MemOpResult`]。
    MemOpBatchDelete(DocId, Vec<usize>, mpsc::Sender<Result<MemOpResult>>),
    /// **内存级旋转页面**（写回型 /Rotate）：`pages` 为 0 基目标页数组（逐页 < 当前页数、
    /// 去重；非法 → Err 零副作用）；`quarter` = 顺时针 90° 步数（+1=CW 顺旋 90°、−1=CCW
    /// 逆旋 90°；每页新 /Rotate = `(cur + quarter).rem_euclid(4)`，恒在 0..=3）。实现 =
    /// worker 用 pdfium 低层 `FPDFPage_SetRotation` 逐目标页改写 /Rotate 字典项 →
    /// `save_raw_doc_to_bytes` 重编码镜像（`count` = 旋转后页数，不变）。只改 stores、
    /// 不碰磁盘。成功回传 [`MemOpResult`]。
    MemOpRotate(DocId, Vec<usize>, i32, mpsc::Sender<Result<MemOpResult>>),
    /// **打印文档**（slice 1/2 地基）：把 `pages`（0 基页数组，调用方已校验/去重）逐页渲染到
    /// `target` 的打印机 DC。worker 用 stores 镜像（无则回退 live doc）载入临时 raw doc，
    /// 逐页 `FPDF_LoadPage` → 查 `PrintCaps` → contain-fit 居中几何 → 渲染 → `EndPageW`；
    /// 成功回传实际打印页数。`PrintTarget` 持有 DC 句柄并在 drop 时 `DeleteDC`。
    /// 非 windows 编译期返回 `Err("printing unsupported")` 桩。
    Print(
        DocId,
        crate::print::PrintTarget,
        Vec<usize>,
        mpsc::Sender<Result<usize>>,
    ),
    /// **提取多页到新文件**（wave7b）：`pages` 为 0 基待提取页数组，**可为任意顺序/非连续**、
    /// 允许少于全页（副本语义：按给定序逐段 `FPDF_ImportPages` 追加成新文档并落盘
    /// `out_path`，**不改变当前文档 / 不更新 stores**）。严格校验（K122/K124）：每页
    /// < 当前页数、去重后均有效、非空；非法 → 立即 Err 零副作用（不产生任何文件）。
    /// 成功回传写入文件的页数。
    ExportPages(DocId, Vec<usize>, PathBuf, mpsc::Sender<Result<usize>>),
    /// **拆分区间到新文件并移除**（wave7b）：`(start, end)` 含端点的 0 基区间。行为 =
    /// ① 区间页按**原序**提取为新文档落盘 `out_path` + ② 从当前 stores 镜像**移除**该区间
    /// （降序删，对齐批量删除姿势）。严格校验：区间合法（start ≤ end、end < 页数）、
    /// 剩余 ≥1 页（防 0 页文档）；非法 → Err 零副作用（不产生文件、当前文档不变）。
    /// 成功回传 `(新文件页数, MemOpResult)`——`MemOpResult.count` = 移除区间后的当前页数，
    /// `before/after` 供撤销与重载。
    SplitToFile(
        DocId,
        (usize, usize),
        PathBuf,
        mpsc::Sender<Result<(usize, MemOpResult)>>,
    ),
    /// **合并另一 PDF 到当前（追加）**（wave7b）：`src_bytes` 为**已由 view 侧读端走过大小
    /// 上界（[`PDF_MERGE_MAX_SRC_BYTES`]）**的合并源字节（view 侧元数据预检 + 有界读盘后才
    /// 发字节消息——本消息**不再读文件**，pdfium worker 绝不因合并源读盘而阻塞）。把
    /// `src_bytes` 全部页 `FPDF_ImportPages` 追加到当前文档**尾部**（index = 当前页数）。
    /// 严格校验：页数 > 0；失败 → Err 且当前文档不变。替换 stores 镜像（撤销 = 恢复操作前
    /// 镜像）。成功回传 [`MemOpResult`]（count = 新总页数）。
    MergeFromBytes(DocId, Vec<u8>, mpsc::Sender<Result<MemOpResult>>),
    /// 用给定 bytes 直接替换 stores 镜像（待保存模型撤销「页面操作」用；本消息不做任何
    /// pdfium 操作、零开销）。回传替换后镜像长度（存在性校验）。
    MemRestoreBytes(DocId, Vec<u8>, mpsc::Sender<Result<usize>>),
    /// 读回 stores 当前内存镜像（撤销快照 / 测试 MD5 / shell 另存共用；None=文档不存在）。
    MemGetBytes(DocId, mpsc::Sender<Option<Vec<u8>>>),
    /// stores 物化状态只读探针（T3 DIAG；**不触发物化**）：None=尚未物化，Some=已物化长度。
    MemState(DocId, mpsc::Sender<Option<usize>>),
    /// 读回某页注释（only-read，pdfium-render 高层 `page.annotations()`，供测试断言）。
    /// 低优先级，与 Text/Search 同位（不抢栅格化）。
    ReadAnnotations(DocId, usize, mpsc::Sender<Result<Vec<AnnotationInfo>>>),
    /// **纸墨重着色参数切换（按文档）**：只更新文档重着色参数（`None` = 直通），**不回传
    /// 已渲位图**。重着色刷新由独立的 [`WorkerMsg::RecolorRefresh`] 承担（view 在切档时
    /// 先发本消息置参数、再发刷新请求——二事经单通道 FIFO 保序，首批栅格化即用新参数）。
    /// 第三字段 `epoch` = view 侧当前**重着色世代号**（[`PdfViewer::recolor_epoch`]）：
    /// worker **采纳**该值（`max(当前, epoch)`、不独立递增）——修 BLOCK：开档时序中
    /// worker 接线前的多次 set_recolor 只经 `apply_loaded` 补推一次，若 worker 侧自行计数
    /// 会永远落后 view（旧色结果全部被世代守卫丢弃 → CPU 路径整页空白）。view 是世代
    /// 唯一真源，worker 只镜像；通道 FIFO 保证 view 发送值单调。
    /// by `run` 在收到消息**当下**按 `doc_id` 落到「文档→参数」映射（早于同批次任何渲染
    /// 出队），不排队。**必须按文档键控**：worker 是进程级单例、多阅读器（多窗口/多标签）
    /// 共享；若用单槽全局值，不同窗口不同偏好会互相覆盖、把错误纸墨渲到对方页面上。
    /// 只改显示像素，绝不写回文件 / 不改 pdfium 解析。
    ///
    /// 【切档不重栅决策留痕】旧语义：切档 → view 清全窗页槽 + 重置门控 → 下一帧按新参数
    /// 全量重派 → worker 重调 pdfium 重栅（数百 ms，本需求根治对象）。新语义：worker 缓存
    /// **未着色原图**（[`RawEntry`]），切档只对缓存原图重跑 [`apply_recolor`] 现算新着色
    /// 副本回传刷新可见区——**不失效缓存槽、不重置门控、不重调 pdfium 栅格**。
    SetRecolor(DocId, Option<RecolorParams>, u64),
    /// **导航世代跳变（按文档，L1/L2）**：view 在检测到大跳时 `nav_gen++` 并推送本消息告知
    /// worker——worker 侧只**采纳**（`max(当前, 消息)`）为文档级 `navigate_gen` 镜像，绝不自行
    /// 递增（view 是唯一真源）。worker 出队 render 类消息（Render/RenderTile/RenderPreview/Mid/
    /// Thumb）时，若该消息发送时携带的 enqueue-n_gen < `navigate_gen[doc]` → **直接 drop 不渲**
    /// （只渲染最新落点，快速连续跳的中间页不再白白烧 pdfium 带宽）；在飞项（已出队、阻塞
    /// pdfium）无法中途取消，渲完 view 侧 `nav_gen++` 已清掉对应 pending（rx drop，`let _ = tx.send`
    /// 静默失败）→ 丢弃。与 SetRecolor 同路径：sweep 应用、经单通道 FIFO 保证先行于同批渲染出队。
    /// 按文档键控（进程级单 worker 多阅读器共享，绝不能退化成单槽全局值）。
    Navigate(DocId, u64),
    /// **网格导航世代跳变（按文档，批S2）**：view 在网格**风暴**期滚动把可视中心推向新行时
    /// `grid_gen++` 并推送本消息——worker 只**采纳**（`max(当前, 消息)`）为文档级
    /// `grid_gen_mirror` 镜像（view 是唯一真源）。worker 出队 **Grid** 消息时，若携带的
    /// enqueue-n_gen < `grid_gen_mirror[doc]` → **直接 drop 不渲**（读侧 `navigate_gen` 仅用于
    /// Render 类家系，网格请求只对 grid 世代比对——网格风暴期把「已滚走旧带」请求的旧世代
    /// drop 掉，不再 FIFO 逐条渲成浪费 + 延迟落底带）。与 Navigate 同路径：sweep 应用、单通道
    /// FIFO 保证先行于同批 Grid 出队。按文档键控（同 Navigate）。
    SetGridGen(DocId, u64),
    /// **网格风暴窗**（按文档，2026-12-01「网格滚动加载空白」修复）：view 在网格**风暴**期
    /// 每帧中心变时推送**区间化 never-start 窗**=`Some((ws,we))`——worker 出队 Grid 时若页
    /// `∉ [ws,we]` 直接 **drop 不渲**（滚走的旧带在出队侧被窗拦下，代替逐帧 `grid_step_gen`
    /// 世代杀；窗 = 派发带超集 → 窗内请求永不误杀）。**停滚/退出网格/跨桶**时推 `None` 移除窗
    /// （全放行，idle 升级不受限）。与 SetGridGen 同路径：sweep 应用、单通道 FIFO 保证先行于
    /// 同批 Grid 出队。按文档键控（同 Navigate）。
    SetGridStormWindow(DocId, Option<(usize, usize)>),
    /// **缩放世代步进（按文档，Z2）**：view 每次缩放（`adjust_zoom` 新档）`zoom_epoch++` 并推送
    /// 本消息告知 worker——worker 侧只**采纳**（`max(当前, 消息)`）为文档级 `zoom_epoch_mirror`
    /// 镜像（view 是唯一真源）。worker 出队 render 类消息时，该消息发送时携带的 enqueue-zoom
    /// stamp < `zoom_epoch_mirror[doc]` → **直接 drop 不渲**（停在 render_q 的中间档 cover/瓦片/
    /// preview 不再排队空耗 pdfium 时隙——Z2 队列堆叠的根治；最终档请求 stamp==当前镜像必过）。
    /// 与 [`WorkerMsg::Navigate`] 同路径（sweep 应用、单通道 FIFO 保序）。**独立于 nav_gen**：
    /// 滚动/大跳时代不变，防浊化导航世代语义；缺省=0 → 常规非缩放零影响。控制消息（Text/Search
    /// 等非 render）stamp 恒 0 → 不受本 drop 影响。
    SetZoomEpoch(DocId, u64),
    /// **重着色刷新（按文档，只刷可见集 + 分批分帧）**：`keys` = view 侧枚举的「显示槽
    /// 真实需要的可见集」（[`RecolorKey`]，按近中心排序），worker 对原始缓存逐条现算新
    /// 着色副本、经 `tx` 分批回传（见 [`RECOLOR_BATCH_BYTES`]），**不触碰 raw 单真值**。
    /// 窗外 / 已淘汰条目不在此集合 → 不参与本次回传（保留 raw，滚回重取时现算）。
    /// 同参短路（worker 端）：与上次已完成的刷新参数一致时直接断开通道（不重复回传）。
    RecolorRefresh(DocId, Vec<RecolorKey>, mpsc::Sender<RecolorEntry>),
    /// 读回某文档 raw 缓存条目数（只读；测试/基准用于「全缓存 vs 可见集」比例证据）。
    RawCacheLen(DocId, mpsc::Sender<usize>),
    /// 读回某文档**网格缩略图缓存**条目数（只读；预熟/常驻测试用——断言「近+中带带宽刷齐
    /// 与「往返后带宽常驻（不逐出）」，见 `grid_cache_len`；注意每页近带可占全清+低清两档
    /// 条目、中带仅低清一档——**整本补齐不再是语义**，长文档只保以中心为核心的带宽）。
    GridCacheLen(DocId, mpsc::Sender<usize>),
    /// 读回某文档**网格缩略图缓存**全部 `(页, 分桶宽)` 条目（只读；带宽驻留测试用——逐页
    /// 断言近带全清+低清双档 / 中带仅低清 / 远带无预熟缓存，见 `grid_cache_buckets`）。
    GridCacheBuckets(DocId, mpsc::Sender<Vec<(usize, u32)>>),
    /// 读回某文档当前 `navigate_gen` 镜像（只读；L1/L2 世代同步测试用，见
    /// [`PdfWorker::navigate_gen`]）。文档未打开 / 已关闭 → 0。
    NavigateGen(DocId, mpsc::Sender<u64>),
}

/// 进程级单例工作线程句柄。所有 [`PdfViewer`] 通过克隆它共享同一个 pdfium 线程。
#[derive(Clone)]
pub struct PdfWorker {
    /// 工作通道：item = `(enqueue-n_gen: u64, enqueue-zoom: u64, WorkerMsg)`（L2.2 通道包装 +
    /// Z2 缩放 stamp）。
    /// `n_gen` 在发送时由 view 打戳为当时 `nav_gen`；worker 出队 render 类消息时与文档级
    /// `navigate_gen` 镜像比对，`n_gen < navigate_gen[doc]` → 直接 drop 不渲。`zoom` 同理
    /// 打戳为当时 `zoom_epoch`，出队 render 类与 `zoom_epoch_mirror[doc]` 比对，旧档（缩放
    /// 中间档）请求直接 drop。控制消息（SetRecolor/Navigate/SetZoomEpoch/Close）不带世代
    /// 语义（sweep 当下应用），发送时打 0。
    tx: mpsc::Sender<(u64, u64, WorkerMsg)>,
}

/// 全局单例：第一次调用 [`open_and_dims`](PdfWorker::open_and_dims) 时启动并持有。
static SHARED: OnceLock<PdfWorker> = OnceLock::new();

/// 取进程级单例工作线程的句柄；首次调用时启动线程并完成唯一一次 pdfium 绑定。
fn shared_worker() -> Result<&'static PdfWorker> {
    if let Some(w) = SHARED.get() {
        return Ok(w);
    }
    let dll = pdfium_dll_path()?.clone();
    let (tx, rx) = mpsc::channel::<(u64, u64, WorkerMsg)>();
    std::thread::Builder::new()
        .name("pdfium-render".into())
        .spawn(move || PdfWorker::run(rx, dll))
        .context("无法启动 pdfium 渲染线程")?;
    Ok(SHARED.get_or_init(|| PdfWorker { tx }))
}

impl PdfWorker {
    /// 打开文档并取每页尺寸（结构解析，快）。成功则返回 (DocId, dims)，
    /// 便于调用方同时得到文档句柄与页面布局数据。
    ///
    /// **批G2-B**：Open 不再同步返回书签目录（打开通信口径 = dims 即完成）；目录改由
    /// [`Self::request_outlines`] 在 worker 后台提取、异步送达。需要同步目录的测试/调用方
    /// 用 [`Self::open_and_dims_full`]。
    pub fn open_and_dims(bytes: Vec<u8>) -> Result<(Self, DocId, PageDims)> {
        let worker = shared_worker()?;
        let (tx, rx) = mpsc::channel();
        let doc_id = next_doc_id();
        let _ = worker.tx.send((0, 0, WorkerMsg::Open(doc_id, bytes, tx)));
        let dims = match rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(anyhow::anyhow!("{e}")),
            Err(_) => return Err(anyhow::anyhow!("pdfium 工作线程已退出")),
        };
        Ok((worker.clone(), doc_id, dims))
    }

    /// 打开文档并取每页尺寸 + 书签目录（**同步**组合：`open_and_dims` + 一次
    /// [`Self::request_outlines`]。批G2-B 后目录提取在 worker 是独立消息，但本方法把两步
    /// 串行等齐，供测试/少处同步需要目录的调用方使用；生产 view 打开路径走
    /// [`Self::open_from_path_fallback`] / [`Self::open_and_dims`] + 异步目录。
    pub fn open_and_dims_full(
        bytes: Vec<u8>,
    ) -> Result<(Self, DocId, PageDims, Vec<PdfOutlineEntry>)> {
        let (worker, doc_id, dims) = Self::open_and_dims(bytes)?;
        let outlines = worker.request_outlines(doc_id).recv().unwrap_or_default();
        Ok((worker, doc_id, dims, outlines))
    }

    /// **路径直开**（批G2-P1a）：worker 用 `load_pdf_from_file`（Rust `File::open` +
    /// `FPDF_LoadCustomDocument` 惰性读块）打开磁盘 PDF，**不整档读入内存**。中文路径
    /// 安全（path 不经 UTF-8 C 串，`File::open` 走平台宽字符）。路径直开失败 → Err（调用方
    /// 用 [`Self::open_from_path_fallback`] 自动回退字节打开）。
    pub fn open_from_path(path: &Path) -> Result<(Self, DocId, PageDims)> {
        let worker = shared_worker()?;
        let (tx, rx) = mpsc::channel();
        let doc_id = next_doc_id();
        let _ = worker
            .tx
            .send((0, 0, WorkerMsg::OpenPath(doc_id, path.to_path_buf(), tx)));
        let dims = match rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(anyhow::anyhow!("{e}")),
            Err(_) => return Err(anyhow::anyhow!("pdfium 工作线程已退出")),
        };
        Ok((worker.clone(), doc_id, dims))
    }

    /// **路径直开 + 字节回退**（批G2-P1a 生产入口）：先 [`Self::open_from_path`]（超大文件
    /// 免整档入读）；任何失败 → 回退既有字节整读打开（`fs::read` + [`Self::open_and_dims`]），
    /// **永不回归旧路径语义**（回退仅在路径直开失败时发生，成功时零多余读盘）。
    /// 测试可用 `VUICK_PDF_FORCE_BYTE_OPEN=1` 强制路径直开分支出错，驱动回退判别式。
    pub fn open_from_path_fallback(path: &Path) -> Result<(Self, DocId, PageDims)> {
        match Self::open_from_path(path) {
            Ok(v) => Ok(v),
            Err(path_err) => {
                let bytes =
                    std::fs::read(path).map_err(|e| anyhow!("无法读取 {}：{e}", path.display()))?;
                Self::open_and_dims(bytes).map_err(|byte_err| {
                    anyhow!("路径直开失败（{path_err}）且字节回退也失败：{byte_err}")
                })
            }
        }
    }

    /// 请求某文档的**书签目录**（批G2-B 异步送达）：worker 在后台经 `extract_outline`
    /// 提取后经返回通道送回；文档不存在/已关 → 空目录。低优先级（rest 类，不抢栅格化）。
    pub fn request_outlines(&self, doc_id: DocId) -> mpsc::Receiver<Vec<PdfOutlineEntry>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::Outline(doc_id, tx)));
        rx
    }

    /// 请求渲染某页（异步）。生产用于「首屏整页锐化封面」（廉价密度一渲铺满首屏，
    /// 见 `view.rs` 的封面调度），测试亦用于回归/基准比对。返回接收结果的通道。
    /// `nav_gen` = view 当时导航世代（L2.2 enqueue-n_gen 打戳；worker 出队时 n_gen < `navigate_gen[doc]`
    /// 直接 drop 不渲）。非大跳常态滚动 view 传 0（worker 侧 navigate_gen 基线 0，无 drop）。
    pub fn request_render(
        &self,
        doc_id: DocId,
        req: RenderRequest,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<RenderResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((nav_gen, zoom_epoch, WorkerMsg::Render(doc_id, req, tx)));
        rx
    }

    /// 请求渲染某页的一格瓦片（异步、主内容路径）。返回接收结果的通道。
    /// `nav_gen` 同 [`Self::request_render`]（L2.2 enqueue-n_gen 打戳）。
    pub fn request_tile(
        &self,
        doc_id: DocId,
        req: TileRequest,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<TileResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((nav_gen, zoom_epoch, WorkerMsg::RenderTile(doc_id, req, tx)));
        rx
    }

    /// 请求某页的 L0 缩略图（异步、低清晰度）。worker 按目标宽度推导低缩放，
    /// 结果与全尺寸同构（`RenderResult`），供阅读器做拖动占位 / 回翻即时内容。
    /// `nav_gen` 同 [`Self::request_render`]（L2.2 enqueue-n_gen 打戳）。
    pub fn request_thumb(
        &self,
        doc_id: DocId,
        page: usize,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<RenderResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((nav_gen, zoom_epoch, WorkerMsg::Thumb(doc_id, page, tx)));
        rx
    }

    /// 请求某页的 L0.5 中清页（异步、~520px × DPI）。优先级介于瓦片/全尺寸与缩略图之间：
    /// 快速拖动时用中清页保证可辨识度。`scale_factor` 参与目标宽度推导（高 DPI 屏上
    /// 预览仍锐利）。`nav_gen` 同 [`Self::request_render`]（L2.2 enqueue-n_gen 打戳）。
    pub fn request_mid(
        &self,
        doc_id: DocId,
        page: usize,
        scale_factor: f32,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<RenderResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((
            nav_gen,
            zoom_epoch,
            WorkerMsg::Mid(doc_id, page, scale_factor, tx),
        ));
        rx
    }

    /// 请求某页的**网格视图缩略图**（异步）。`card_width` = 目标卡宽（逻辑 px），
    /// `scale_factor` = 显示 DPI——目标像素宽 = `card_width × DPI`（同 `render_mid` 的
    /// den 换算姿势），worker 先向 [`GRID_BUCKET_PX`](config::pdf::GRID_BUCKET_PX) 量化
    /// 分桶再按桶渲染：相邻自然宽度落同桶 → 命中独立网格缓存复用、不重栅。结果与缩略图
    /// 同构（`RenderResult`，view 直接可画、按页落槽）。**独立网格缓存 + 背景信道**：
    /// 不抢/不逐出阅读器 THUMB/MID/raw/cover 驻留。`nav_gen` 同 [`Self::request_render`]
    /// （L2.2 enqueue-n_gen 打戳）。
    pub fn request_grid(
        &self,
        doc_id: DocId,
        page: usize,
        card_width: f32,
        scale_factor: f32,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<RenderResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((
            nav_gen,
            zoom_epoch,
            WorkerMsg::Grid(doc_id, page, card_width, scale_factor, tx),
        ));
        rx
    }

    /// **网格带宽预熟开启/更新（本线）**：view 进入网格 / 网格卡宽变化 / 滚动重定中心时
    /// 调用，携带全清档卡宽 × DPI + 带宽几何（[`GridPrewarmGeom`]）。worker 据此开启「四桶
    /// 全空时以视口中心页为核心做近/中带水平带宽预熟」（最低优先级，任何真实消息到达即被
    /// 抢占）。低清快档风暴期间 `Grid` 消息携带的是低清卡宽，不能据此设定全清预熟目标——故
    /// 单设本轻量控制消息（`rest_q` 外单独 sweep 当下应用，不入桶）。
    /// `quick_card` = 低清快速档目标卡宽（view 已按 [`PdfViewer::grid_quick_target_px`] 换算，
    /// worker 不再重算 0.5×/64 下限——近带两档（全清 + 低清）、中带仅低清都预熟，滚动风暴
    /// （低清桶）与 idle（全清桶）均命中缓存零重栅；`geom` 划定近/中带页区间，更远不预熟）。
    pub fn set_grid_prewarm(
        &self,
        doc_id: DocId,
        full_card: f32,
        quick_card: f32,
        scale_factor: f32,
        geom: GridPrewarmGeom,
    ) {
        let _ = self.tx.send((
            0,
            0,
            WorkerMsg::SetGridPrewarm(doc_id, full_card, quick_card, scale_factor, geom),
        ));
    }

    /// F4 预取走廊：请求渲染某页的**半密度整页预览**（异步；`scale` = 0.5× `cover_scale`）。
    /// 与普通封面同级优先级（render_q 视口内容优先），但结果**不入 raw 缓存、不参与重着色
    /// 刷新**（瞬态底图，同中清/缩略语义），节省 48MB 预算、不挤占切档刷新的可见原图镜像。
    /// `nav_gen` 同 [`Self::request_render`]（L2.2 enqueue-n_gen 打戳）。
    pub fn request_render_preview(
        &self,
        doc_id: DocId,
        req: RenderRequest,
        nav_gen: u64,
        zoom_epoch: u64,
    ) -> mpsc::Receiver<Option<RenderResult>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((
            nav_gen,
            zoom_epoch,
            WorkerMsg::RenderPreview(doc_id, req, tx),
        ));
        rx
    }

    /// **导航世代跳变（L1/L2）**：view 检测到大跳、`nav_gen++` 后推送本消息。worker 侧按文档
    /// 采纳（`max`）为 `navigate_gen` 镜像，出队时据此 drop 旧世代 render 类请求。
    pub fn navigate(&self, doc_id: DocId, nav_gen: u64) {
        let _ = self.tx.send((0, 0, WorkerMsg::Navigate(doc_id, nav_gen)));
    }

    /// **网格导航世代跳变（批S2）**：view 在网格**风暴**期滚动把可视中心推向新行时
    /// `grid_gen++` 后推送本消息。worker 侧按文档采纳（`max`）为 `grid_gen_mirror` 镜像，
    /// 出队 **Grid** 消息时据此 drop 旧世代网格卡请求（风暴期刷掉「已滚走旧带」积压；
    /// 与读侧 `Navigate` 相互独立，见 [`WorkerMsg::SetGridGen`]）。
    pub fn set_grid_gen(&self, doc_id: DocId, grid_gen: u64) {
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::SetGridGen(doc_id, grid_gen)));
    }

    /// **网格风暴窗**（2026-12-01 修复）：view 在风暴期中心变时推 `Some((ws,we))`（worker 出队
    /// Grid 时页出窗即 drop 不渲），停滚/退出/跨桶推 `None` 移除窗（全放行）。worker 侧按文档
    /// 直接采用（非 max——窗是**当前有效区间**覆盖语义，后到覆盖先到）。
    pub fn set_grid_storm_window(&self, doc_id: DocId, window: Option<(usize, usize)>) {
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::SetGridStormWindow(doc_id, window)));
    }

    /// **缩放世代步进（Z2）**：view 每次缩放（新档）`zoom_epoch++` 后推送本消息。worker 侧按
    /// 文档采纳（`max`）为 `zoom_epoch_mirror` 镜像，出队 render 类请求时据此 drop 旧档
    /// （中间档 cover/瓦片/preview）——队列不再被旧档占住，最终档必达（时锐时糊根治）。
    pub fn set_zoom_epoch(&self, doc_id: DocId, zoom_epoch: u64) {
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::SetZoomEpoch(doc_id, zoom_epoch)));
    }

    /// 关闭文档，释放 pdfium 侧资源（阅读器关闭时调用）。
    pub fn close(&self, doc_id: DocId) {
        let _ = self.tx.send((0, 0, WorkerMsg::Close(doc_id)));
    }

    /// 设置（或清除）`doc_id` 文档的纸墨重着色参数（`None` = 直通无重着色）。只影响该
    /// 文档显示像素，不写回文件。worker 在收到消息当下按文档应用（早于同批次渲染出队），
    /// view 随后重渲的瓦片即用新参数。按文档键控（见 [`WorkerMsg::SetRecolor`]）。
    /// **只更新参数、不回传已渲位图**：切档的「重着色刷新」由
    /// [`request_recolor_refresh`](Self::request_recolor_refresh) 单独承担（圈可见集、
    /// 分批分帧回传，不重调 pdfium 栅格）。打开补推（apply_loaded）只置参数：之后栅格化
    /// 会自带着色出口，无需回传。
    /// `epoch` = view 侧当前重着色世代号：worker 采纳（镜像）它而非自行计数——开档时序
    /// worker 接线前的多次 set_recolor 经补推折叠成一次消息，靠携带的最终世代对齐（BLOCK）。
    pub fn set_recolor(&self, doc_id: DocId, recolor: Option<RecolorParams>, epoch: u64) {
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::SetRecolor(doc_id, recolor, epoch)));
    }

    /// 请求一次**重着色刷新（只刷可见集）**：`keys` = view 侧枚举的「显示槽真实需要的
    /// 可见集」（[`RecolorKey`]，按近中心排序），worker 对原始缓存逐条现算新着色副本、
    /// 经返回通道**分批分帧**回传（view 替换显示位图）。**不失效缓存槽、不重置门控、
    /// 不重调 pdfium 栅格**——切档即「对可见集原图重跑内核」，根治旧「清槽全量重栅」的
    /// 夜间档加载慢。同参短路（worker 端）：与上次已完成刷新参数一致时通道立刻断开。
    /// 按文档键控（见 [`WorkerMsg::RecolorRefresh`]）。
    pub fn request_recolor_refresh(
        &self,
        doc_id: DocId,
        keys: Vec<RecolorKey>,
    ) -> mpsc::Receiver<RecolorEntry> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::RecolorRefresh(doc_id, keys, tx)));
        rx
    }

    /// 读回 `doc_id` 文档当前 raw 缓存条目数（同步；只读，测试/基准用「全缓存 vs 可见集」
    /// 比例证据）。文档未打开 / 已关闭 → 0。
    pub fn raw_cache_len(&self, doc_id: DocId) -> usize {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::RawCacheLen(doc_id, tx)));
        rx.recv().unwrap_or(0)
    }

    /// 读回 `doc_id` 文档当前 `navigate_gen` 镜像（同步；只读，L1/L2 世代同步测试用）。
    /// 文档未打开 / 已关闭 → 0。**view 是导航世代唯一真源**：本方法只读 worker 侧采纳值，
    /// 用于断言「view 推进世代后 worker 镜像经 Navigate 消息对齐」（复用 w1 世代探针姿势）。
    pub fn navigate_gen(&self, doc_id: DocId) -> u64 {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::NavigateGen(doc_id, tx)));
        rx.recv().unwrap_or(0)
    }

    /// 读回 `doc_id` 文档当前**网格缩略图缓存**条目数（同步；只读，本批带宽预熟/常驻测试用——
    /// 断言「近+中带带宽刷齐」与「往返滚动后带宽常驻不逐出」）。注意每页近带可占全清+低清
    /// 两档条目、中带仅低清一档（条目数随分桶数变，不锁死 == 页数）；**整本补齐不再是语义**，
    /// 长文档只保以中心为核心的带宽。文档未打开 / 已关闭 → 0。
    pub fn grid_cache_len(&self, doc_id: DocId) -> usize {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::GridCacheLen(doc_id, tx)));
        rx.recv().unwrap_or(0)
    }

    /// 读回 `doc_id` 文档当前**网格缩略图缓存**全部 `(页, 分桶宽)` 条目（同步；只读，带宽
    /// 驻留测试用——逐页断言近带「全清桶 + 低清桶双档」/ 中带「仅低清桶」/ 远带「无预熟
    /// 缓存」，见 `grid_band_residency_near_full_mid_low_far_none`）。文档未打开 / 已关闭 → 空。
    pub fn grid_cache_buckets(&self, doc_id: DocId) -> Vec<(usize, u32)> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::GridCacheBuckets(doc_id, tx)));
        rx.recv().unwrap_or_default()
    }

    /// 请求某页文本层数据（异步、低优先级）。返回接收结果的通道。
    ///
    /// 只应在用户开始选中/搜索时按需调用（懒加载：不交互则零开销）。
    /// 调用方须在结果到达后自行判断是否仍需要：滚动/缩放已使页面过期时直接丢弃
    /// （P2 会绑定 generation 校验，此处只建立契约）。
    pub fn request_text(&self, doc_id: DocId, page: usize) -> mpsc::Receiver<Option<PageText>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::Text(doc_id, page, tx)));
        rx
    }

    /// 请求某页的**光栅图片盒列表**（异步、低优先级，同 Text 不抢栅格化）。
    /// 返回接收结果的通道；文档/页不存在 → `None`，页无图片 → `Some([])`。
    /// 只在点击/右键命中图片时按需调用（懒加载：无交互则零开销）。
    pub fn page_images(
        &self,
        doc_id: DocId,
        page: usize,
    ) -> mpsc::Receiver<Option<Vec<PdfImageBox>>> {
        let (tx, rx) = mpsc::channel();
        let _ = self
            .tx
            .send((0, 0, WorkerMsg::PageImages(doc_id, page, tx)));
        rx
    }

    /// 请求某页某图片对象按 `w × h` 自然分辨率取回紧凑 BGRA 像素（异步、低优先级）。
    /// 返回接收结果的通道；对象下标失效 / 取位图失败 → `None`。
    pub fn image_pixels(
        &self,
        doc_id: DocId,
        page: usize,
        obj_index: usize,
        w: u32,
        h: u32,
    ) -> mpsc::Receiver<Option<PdfImagePixels>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((
            0,
            0,
            WorkerMsg::ImagePixels(doc_id, page, obj_index, w, h, tx),
        ));
        rx
    }

    /// 请求文档级检索（异步、低优先级；全页文本层扫描，命中上限 [`SEARCH_MAX_HITS`]）。
    /// 返回接收结果的通道；文档不存在 → `None`。
    pub fn search(
        &self,
        doc_id: DocId,
        needle: String,
    ) -> mpsc::Receiver<Option<PdfSearchResults>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::Search(doc_id, needle, tx)));
        rx
    }

    // ---- Phase A：写回 / 页操作 / 注释读回（同步等 worker 结果；FPDF 调用全在 worker 线程）----

    /// 把一批注释写回 PDF 文件并落盘（worker 内全流程；成功后更新内存镜像）。
    /// 成功回传实际写入的注释条数；`output_path` 为用户当前打开的源文件路径。
    pub fn annotate(
        &self,
        doc_id: DocId,
        items: Vec<AnnotateItem>,
        output_path: PathBuf,
    ) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::Annotate(doc_id, items, output_path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 在 `at_index` 处插入一页空白页并落盘（`at_index` 0 基；= 当前页数即末尾追加；
    /// viewer 侧「当前页后插入」传 `page_index + 1`）。成功回传**新页数**。
    pub fn insert_blank_page(
        &self,
        doc_id: DocId,
        at_index: usize,
        width_pt: f32,
        height_pt: f32,
        output_path: PathBuf,
    ) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((
                0,
                0,
                WorkerMsg::InsertBlankPage(doc_id, at_index, width_pt, height_pt, output_path, tx),
            ))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 删除第 `index` 页并落盘（仅剩 1 页 / 越界 → Err）。成功回传**新页数**。
    pub fn delete_page(&self, doc_id: DocId, index: usize, output_path: PathBuf) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::DeletePage(doc_id, index, output_path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 把第 `index` 页提取成独立 PDF 文件（`out_path` 原子替换）。
    pub fn extract_page_to(&self, doc_id: DocId, index: usize, out_path: PathBuf) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::ExtractPage(doc_id, index, out_path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 显式把当前内存 bytes 重新编码落盘到 `path`（无内容修改的另存/刷新）。
    pub fn save(&self, doc_id: DocId, path: PathBuf) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::Save(doc_id, path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    // ---- 待保存模型（P1）：内存工作副本操作——只改 stores、不碰磁盘 ----

    /// **内存级**插入空白页（`at_index` 0 基；= 当前页数即末尾追加）：只改 worker 内
    /// 内存工作副本并回传 [`MemOpResult`]（before/after/count），**不写盘**。
    /// viewer 拿到 `after` 做内存级重载（页面操作待存语义）。
    pub fn mem_insert_blank_page(
        &self,
        doc_id: DocId,
        at_index: usize,
        width_pt: f32,
        height_pt: f32,
    ) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((
                0,
                0,
                WorkerMsg::MemOpInsert(doc_id, at_index, width_pt, height_pt, tx),
            ))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **内存级**删除第 `index` 页（仅剩 1 页 / 越界 → Err）：只改 stores、不写盘。
    pub fn mem_delete_page(&self, doc_id: DocId, index: usize) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MemOpDelete(doc_id, index, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **内存级**重排页序（`new_order` 为 0 基**全排列**；不合法 → Err 且文档不变、无副作用）。
    /// 只改 stores、不写盘。成功回传 [`MemOpResult`]（count = 重排后页数，不变）。
    pub fn mem_reorder_pages(&self, doc_id: DocId, new_order: Vec<usize>) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MemOpReorder(doc_id, new_order, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **内存级**批量删除页面（`pages` 为 0 基待删页数组；逐页校验 + 去重 + 保留至少 1 页，
    /// 非法 → Err）。只改 stores、不写盘。成功回传 [`MemOpResult`]（count = 删除后页数）。
    pub fn mem_batch_delete_pages(&self, doc_id: DocId, pages: Vec<usize>) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MemOpBatchDelete(doc_id, pages, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **内存级**旋转页面（`pages` 为 0 基目标页数组、去重；逐页越界 → Err 零副作用）。
    /// `quarter` = 顺时针 90° 步数（+1=CW 顺旋 90°、−1=CCW 逆旋 90°、0/±4 无操作）。
    /// 只改 stores、不写盘。成功回传 [`MemOpResult`]（count = 旋转后页数，不变）。
    pub fn mem_rotate_pages(
        &self,
        doc_id: DocId,
        pages: Vec<usize>,
        quarter: i32,
    ) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MemOpRotate(doc_id, pages, quarter, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **打印文档**（slice 1/2 地基）：把 `pages`（0 基页数组，调用方已校验/去重）逐页渲染到
    /// `target` 的打印机 DC。成功回传实际打印页数。非 windows 编译期返回
    /// `Err("printing unsupported")`。
    ///
    /// `target` 被**移入** worker 消息：worker 打印完成后 drop 它（`DeleteDC` 释放 DC），
    /// 调用方在本调用返回后**不得再使用该 DC**（所有权已转移）。
    pub fn print_doc(
        &self,
        doc_id: DocId,
        target: crate::print::PrintTarget,
        pages: Vec<usize>,
    ) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::Print(doc_id, target, pages, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **提取多页到新文件**（`pages` 为 0 基待提取页数组，可任意顺序/非连续；非法 →
    /// Err 零副作用）。**不改变当前文档**（副本语义）。成功回传写入文件的页数。
    pub fn export_pages_to(
        &self,
        doc_id: DocId,
        pages: Vec<usize>,
        out_path: PathBuf,
    ) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::ExportPages(doc_id, pages, out_path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **拆分区间到新文件并移除**（`range = (start, end)` 含端点 0 基；非法 → Err 零副作用）。
    /// 成功回传 `(新文件页数, MemOpResult)`（`mem.count` = 移除区间后的当前页数）。
    pub fn split_to_file(
        &self,
        doc_id: DocId,
        range: (usize, usize),
        out_path: PathBuf,
    ) -> Result<(usize, MemOpResult)> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::SplitToFile(doc_id, range, out_path, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// **合并另一 PDF 到当前（追加）**（`src_bytes` 为已走读端大小上界的合并源字节，
    /// 非法/失败 → Err 且当前文档不变）。成功回传 [`MemOpResult`]（`count` = 新总页数）。
    pub fn merge_from_bytes(&self, doc_id: DocId, src_bytes: Vec<u8>) -> Result<MemOpResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MergeFromBytes(doc_id, src_bytes, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 用给定 bytes 直接替换 stores 内存镜像（撤销「页面操作」用；零 pdfium 操作）。
    pub fn mem_restore_bytes(&self, doc_id: DocId, bytes: Vec<u8>) -> Result<usize> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::MemRestoreBytes(doc_id, bytes, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 读回 stores 当前内存镜像（`None` = 文档不存在；测试 MD5 / 撤销快照 / 另存用）。
    pub fn mem_bytes(&self, doc_id: DocId) -> Option<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::MemGetBytes(doc_id, tx)));
        rx.recv().ok().flatten()
    }

    /// stores 物化状态探针（T3 DIAG 只读，测试用；**不触发物化**）：`None` = 尚未物化
    /// （True memory 断言：打开即省一份源字节驻留）；`Some(len)` = 已物化字节长。
    pub fn mem_state(&self, doc_id: DocId) -> Option<usize> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((0, 0, WorkerMsg::MemState(doc_id, tx)));
        rx.recv().ok().flatten()
    }

    /// 读回某页的注释摘要（类型 + quad 点坐标；只读 pdfium-render 高层 API）。
    /// 供测试断言与 Phase B 展示已写回注释。
    pub fn annotations_for_page(
        &self,
        doc_id: DocId,
        page_index: usize,
    ) -> Result<Vec<AnnotationInfo>> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((0, 0, WorkerMsg::ReadAnnotations(doc_id, page_index, tx)))
            .context("pdfium 工作线程已退出")?;
        rx.recv().context("pdfium 工作线程已退出")?
    }

    /// 工作线程主体（进程内唯一）：绑定 pdfium 一次 → 循环处理命令。
    /// D2 方案包 B：`run` 的全部局域状态收进 [`WorkerState`]（5 桶 + per-doc 单值化
    /// [`DocState`] + 跨文档页文本缓存 + 4 个对角态），本函数只留「取队 → 按优先级分派 →
    /// reap」编排；各桶的 drain/采纳逻辑收成 [`WorkerState`] 的方法，控制消息统一走
    /// [`WorkerState::apply_control_msg`]（sweep 与真空闲 `rx.recv` 两入口同一函数）。
    fn run(rx: mpsc::Receiver<(u64, u64, WorkerMsg)>, dll: PathBuf) {
        let bindings = match Pdfium::bind_to_library(&dll) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("pdfium bind failed: {e}");
                return;
            }
        };
        let pdfium = Pdfium::new(bindings);
        // 借出进程级 bindings（同一原生库句柄）：写回/页操作的低层 FPDF_* 调用都走它，
        // 与 PdfDocument 渲染共用同一 pdfium 实例（单工作线程不变式，见模块头注释）。
        let fpdf: &dyn PdfiumLibraryBindings = PdfiumLibraryBindingsAccessor::bindings(&pdfium);
        // 文档存活期 = `pdfium` 存活期；所有 `PdfDocument<'a>` 都借用上面的 `pdfium`。
        let mut state = WorkerState {
            render_q: VecDeque::new(),
            mid_q: VecDeque::new(),
            thumb_q: VecDeque::new(),
            grid_q: VecDeque::new(),
            rest_q: VecDeque::new(),
            doc_states: HashMap::new(),
            page_text_cache: PageTextCache::new(),
            pending_search: None,
            pending_refresh: None,
            pending_export: VecDeque::new(),
            grid_prewarm: None,
            active_page: render::ActivePage::new(),
            grid_seq: 0,
            write_io: WriteIoDriver::spawn(),
            pending_writeio: None,
        };
        loop {
            // 现积压一次性分桶入队（每桶 FIFO；跨类优先序由下方「先取高优先桶」体现）。
            // `SetRecolor`/`RecolorRefresh`/`Navigate`/`SetGridGen`/`SetGridStormWindow`/
            // `SetZoomEpoch`/`SetGridPrewarm` 是控制消息：**当下应用**，不入桶——保证 Navigate
            // 早于同批次的任何渲染出队生效；统一经 [`WorkerState::apply_control_msg`] 收口
            // （sweep 与下方真空闲 `rx.recv` 双入口同一实现，改一处必同步，消除双臂重复）。
            while let Ok(item) = rx.try_recv() {
                state.apply_control_msg(item);
            }
            // 0.5) IO 线程写盘完成回传：view 的保存/注释等待 future 只在磁盘+fsync+rename
            //      真正完成后唤醒；stores 新镜像也在此提交（保「stores 只在真正落盘后更新」）。
            if state.drain_write_io() {
                continue;
            }
            // 1) 渲染永远最优先：全尺寸 Render / RenderTile（瓦片与整页同为视口内容）。
            if state.drain_render() {
                continue;
            }
            // 2) LOD 占位：Mid（中清）> Thumb（缩略），低于渲染、高于其余。
            if state.drain_mid() {
                continue;
            }
            if state.drain_thumb() {
                continue;
            }
            // 3) 其余 FIFO：Open / Close / Text / Search / 写回·页操作·注释读回（见 5 桶分桶
            //    与 `enqueue_msg`；rest 类与导航/缩放世代无关，`n_gen`/`z_gen` 恒忽略）。
            if state.drain_rest(&pdfium, fpdf) {
                continue;
            }
            // 3.5) Grid 网格缩略图（背景信道，**最低优先级**）：排序 render > mid > thumb >
            //      rest > grid——仅当 render/mid/thumb/rest 均空时才出队，绝不阻塞/饿死阅读器。
            if state.drain_grid() {
                continue;
            }
            // 4) 无渲染/占位/其他积压时，跑一片在途检索再回主循环（新渲染消息可插队）。
            if state.drain_search_slice() {
                continue;
            }
            // 4.5) 重着色刷新**分帧分批**回传（每轮至多 [`RECOLOR_BATCH_BYTES`] 一批）。
            if state.drain_refresh_batch() {
                continue;
            }
            // 4.7) 在途导出**分片推进**（每轮至多「建状态 / 一段导入 / 收尾落盘」之一后回主
            //      循环，与新渲染插话交替）——长档导出不再整本同步栅格+落盘饿死瓦片。
            if state.step_pending_export() {
                continue;
            }
            // 5.5) 网格**带宽预熟**：四桶全空 + 无在途检索/刷新 + 预熟启用未完成时推进。
            if state.step_grid_prewarm() {
                continue;
            }
            // 5) 真空闲：有在途磁盘写回未落盘 → 不能真阻塞 `rx.recv`（完成无人接、view 等待
            //    future 会 hang）；短让步让出 CPU、回循环顶轮询 IO 完成（写盘 ms 级，非忙等），
            //    期间新到达的渲染/占位消息照常经 top try_recv 采纳。无在途 → 真阻塞等新消息。
            if state.pending_writeio.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            match rx.recv() {
                Ok(item) => state.apply_control_msg(item),
                Err(_) => break, // 所有发送端已关闭（全部阅读器已释放）
            }
        }
    }
}

/// 在途磁盘写回（单槽）登记项：worker 提交内存 bytes 给 [`WriteIoDriver`]（独立 IO 线程）
/// 后，把「如何收口」登记在这里——IO 真正落盘（写临时文件 + fsync + rename + 清理）完成
/// 后经 [`WorkerState::drain_write_io`] 一次性收口（更新 stores + 向 view 回传），**绝不
/// 提前**。错误 = IO 线程 `anyhow::Error` 原样回传（文案与现状逐字一致），绝不丢。
struct PendingWriteIo {
    /// 本写回所属文档（收口时按它更新 `doc_states[..].stores`）。
    doc_id: DocId,
    /// IO 成功后要写入 stores 的**新镜像**（写盘编辑型：Annotate/InsertBlankPage/DeletePage/
    /// SplitToFile）；仅落盘（Save/ExtractPage）为 `None`——落盘失败时 stores 保持
    /// 操作前基线（现状「文件写失败 → stores 不变」语义）。
    new_stores: Option<Arc<Vec<u8>>>,
    /// 把 IO 终态（`Ok = 磁盘+fsync+rename 已真正完成` / `Err = 错误原样`）投递给 view
    /// 等待方的回传闭包（现状各 `tx` 通道；只在 IO 完成后调用一次）。
    reply: Box<dyn FnOnce(anyhow::Result<()>)>,
}

/// worker 单线程局域的全部可变状态（D2 方案包 B）：原 `run` 大函数里的 5 桶 + per-doc
/// 单值化（[`DocState`] 装 11 组 DocId 键控镜像）+ 跨文档页文本缓存 + 4 个对角态
/// （`pending_search`/`pending_refresh`/`grid_prewarm`/`active_page`）+ 磁盘写回 IO 驱动
/// （[`WriteIoDriver`]，写盘移出 worker 的 C 部分）全收成一个结构。
/// `run` 只留「取队 → 按优先级分派 → reap」编排，各桶的 drain/采纳逻辑收成下方方法；
/// 7 种控制消息**单一实现** [`Self::apply_control_msg`]（sweep 与真空闲 `rx.recv` 两入口
/// 同一函数，改一处必同步）。
struct WorkerState<'a> {
    /// 本地优先级队列：按类分桶（render > mid > thumb > rest > grid），桶内 FIFO——
    /// **Render 永不排在 Text 之后**（滚动画帧的栅格化优先于懒加载的文本提取），同优先级
    /// 保持到达顺序。替代原「单队 + 每轮 `iter().position()+remove(i)`」的 O(n) 扫描抽取；
    /// 调度语义（严格类优先级 + 同类 FIFO）与原实现完全一致。item = `(enqueue-n_gen,
    /// enqueue-zoom, WorkerMsg)`（L2.2/Z2 通道包装：出队时 render 类按世代比对 drop）。
    render_q: VecDeque<(u64, u64, WorkerMsg)>,
    mid_q: VecDeque<(u64, u64, WorkerMsg)>,
    thumb_q: VecDeque<(u64, u64, WorkerMsg)>,
    grid_q: VecDeque<(u64, u64, WorkerMsg)>,
    rest_q: VecDeque<(u64, u64, WorkerMsg)>,
    /// per-doc 并发状态单值化：11 组 DocId 键控镜像全部收进 [`DocState`]——`Close` 一次
    /// remove 即清（docs/stores/recolor/世代镜像/raw 缓存/网格缓存/last_refreshed 全在其中），
    /// 杜绝「新增状态漏列残留」（DocId 单调不复用 → 残留键无界 + 复用误伤）。
    doc_states: HashMap<DocId, DocState<'a>>,
    /// worker 侧页文本缓存（search/Text 共用、多查询复用；按 `(DocId, page)` 键控的有界
    /// LRU，`Close` 随文档整档清空）。
    page_text_cache: PageTextCache,
    /// 在途的全文档检索（分片续跑）：worker 无渲染/占位积压时每轮扫一片（几页/几 ms）。
    pending_search: Option<PendingSearch>,
    /// 在途的重着色刷新分帧状态（切档只刷可见集、逐批回传）。
    pending_refresh: Option<PendingRefresh>,
    /// 在途的「导出到新文件」分片状态**队列**（[`PendingExport`]）：FIFO 先进先出，同一时刻只
    /// 推进队头的导出（步骤 4.7 每片处理完队头后若未完 `push_front` 保持其队头、新请求
    /// `push_back` 排队）——保留旧同步路径「rest_q 顺序逐个处理、无并发覆盖」的语义，杜绝
    /// 多阅读器并发导出时单槽覆盖导致先发调用 `rx.recv()` 永久挂起。每轮只推进队头一片
    /// 后回主循环 `continue`，渲染/占位消息可在片间插队，长档导出不再整本同步饿死瓦片。
    pending_export: VecDeque<PendingExport<'a>>,
    /// 网格**带宽预熟**状态（`Some` = 已开启当前文档「以视口中心页为核心的水平带宽」预熟，
    /// 只在四桶全空 + 无在途检索/刷新时推进，窗口刷齐即自然 idle）。
    grid_prewarm: Option<GridPrewarm>,
    /// 当前活跃页对象缓存（worker 单线程局域，问题 A）：`(doc, page)` → 已 `FPDF_LoadPage`
    /// 的 [`PdfPage`]。`PdfPage` 不要求 `Send`：本缓存不进跨线程通道、只在 worker 线程局部。
    active_page: render::ActivePage<'a>,
    /// 网格缓存全局单调序列号（每 doc 的 LRU 裁决只在本文档缓存内比较，全局递增即可）。
    grid_seq: u64,
    /// 磁盘写回 IO 线程驱动（单一持久 IO 线程）：worker 只把「已产出的内存 bytes」提交过去，
    /// 落盘（写临时文件 + fsync + rename + 清理）由 IO 线程执行——写盘期间 worker 主循环
    /// 照常渲染（存盘/注释/拆页不再冻结其他 tab 的栅格/滚动排队）。
    write_io: WriteIoDriver,
    /// 在途磁盘写回（单槽）：任一时刻至多一宗——`drain_rest`/`step_pending_export` 在
    /// `Some` 时整体让出（rest 家族全局串行，与现状单线程顺序一致），保「前一宗完全落盘 +
    /// stores 更新 + view 回传后才处理下一宗」语义；IO 完成经 [`Self::drain_write_io`] 收口
    /// （同时提交 stores 新镜像 + 把 Ok/Err 投递给 view 等待方——**只在真正落盘之后**）。
    pending_writeio: Option<PendingWriteIo>,
}

/// 一个文档私有的全部并发状态（`doc` 借用 `Pdfium` 生命周期 `'a`）。**单值化**原 `run` 的
/// 11 个 DocId 键控镜像（docs/stores/recolor/recolor_epoch/navigate_gen/grid_gen_mirror/
/// grid_storm_window_mirror/zoom_epoch_mirror/raw_cache/grid_cache/last_refreshed）为 11 个
/// 字段——`HashMap<DocId, DocState>` 后 `Close` 一次 remove 即清，杜绝「新增状态漏列残留」。
pub(crate) struct DocState<'a> {
    /// 渲染文档（借用 `pdfium`；drop 时 `FPDF_CloseDocument`）。原 `docs` map。
    doc: PdfDocument<'a>,
    /// 各文档在内存中的源 bytes（写回/提取/另存时载入**自有 raw 句柄**做修改再落盘，不动
    /// 正在渲染的 `PdfDocument`；落盘后同步镜像）。`None` = 未物化（T3 惰性，首写/首读经
    /// [`writeback::materialize_stores`] 从 live doc 物化）。原 `stores` map。
    stores: Option<Arc<Vec<u8>>>,
    /// 纸墨重着色参数（`Option`：None = 直通）。每次栅格化 return 前经 `apply_recolor` 就地
    /// 重着色；`SetRecolor` 收到当下按文档写入。进程级单 worker 多阅读器共享 → 绝不退化成
    /// 单槽全局值（会跨窗口互相覆盖、把错误纸墨渲到对方文档上）。原 `recolor` map。
    recolor: Option<RecolorParams>,
    /// 重着色世代号（view 是世代**唯一真源**，worker 只采纳 `max(当前, 消息)`，绝不自行
    /// 递增）；出队渲染时回填进结果，view 据此丢弃「切档后仍在途的旧世代结果」。缺省=0。
    /// 原 `recolor_epoch` map。
    recolor_epoch: u64,
    /// 导航世代镜像（view 唯一真源，worker 只采纳 `max`）；出队 render 类时
    /// `enqueue-n_gen < navigate_gen` → drop 不渲。缺省=0。原 `navigate_gen` map。
    navigate_gen: u64,
    /// 网格导航世代镜像（view 唯一真源，worker 只采纳 `max`）；出队 Grid 时
    /// `enqueue-n_gen < grid_gen_mirror` → drop 不渲。原 `grid_gen_mirror` map。
    grid_gen_mirror: u64,
    /// 网格风暴窗镜像（`None` = 无窗 = 全放行）；出队 Grid 时页 `∉ [ws,we]` → drop 不渲。
    /// `SetGridStormWindow` 采用**覆盖语义**（后到覆盖先到，与世代 `max` 不同）。原
    /// `grid_storm_window_mirror` map。
    grid_storm_window_mirror: Option<(usize, usize)>,
    /// 缩放世代镜像（view 唯一真源，worker 只采纳 `max`）；出队 render 类时
    /// `enqueue-zoom < zoom_epoch_mirror` → drop 不渲。缺省=0。原 `zoom_epoch_mirror` map。
    zoom_epoch_mirror: u64,
    /// 未着色原图缓存（LRU，见 [`cache::RawEntry`]）：切档只对缓存原图重跑 apply_recolor 现算
    /// 新着色副本回传刷新可见区——不失效缓存槽、不重调 pdfium 栅格。原 `raw_cache` map。
    raw_cache: Vec<RawEntry>,
    /// 网格视图缩略图缓存（独立预算 LRU，见 [`grid::GridEntry`]）：只存「最终着色」BGRA
    /// （仅 CPU 回退模式；GPU 门控下存 raw/luma）。`SetRecolor`/`Close` 时随文档清空。原
    /// `grid_cache` map。
    grid_cache: Vec<GridEntry>,
    /// 最近一次**已完成**刷新所用的参数：worker 端同参短路基准（同参不再重复回传）。原
    /// `last_refreshed` map。
    last_refreshed: Option<RecolorParams>,
}

impl<'a> DocState<'a> {
    /// 新开文档的初始 per-doc 状态（各键控镜像的缺省值与「map 缺失 = 缺省」语义一致：
    /// stores 未物化、无重着色、世代 0、缓存空）。
    fn new(doc: PdfDocument<'a>) -> Self {
        Self {
            doc,
            stores: None,
            recolor: None,
            recolor_epoch: 0,
            navigate_gen: 0,
            grid_gen_mirror: 0,
            grid_storm_window_mirror: None,
            zoom_epoch_mirror: 0,
            raw_cache: Vec::new(),
            grid_cache: Vec::new(),
            last_refreshed: None,
        }
    }
}

impl<'a> WorkerState<'a> {
    /// **采纳一条控制/普通消息（单一实现）**：sweep（`rx.try_recv` 批量）与真空闲
    /// `rx.recv` 两入口都调用本方法。7 种控制消息 = `SetRecolor` / `SetGridPrewarm` /
    /// `RecolorRefresh` / `Navigate` / `SetGridGen` / `SetGridStormWindow` / `SetZoomEpoch`：
    /// **收到当下即采纳、不入桶**（保证 Navigate 等早于同批次的任何渲染出队生效——view 先发
    /// Navigate 推进世代、再发携带新世代的渲染请求，经单通道 FIFO 保序 → 旧世代请求出队时被
    /// drop）；其余普通消息按优先级 [`enqueue_msg`] 分桶。
    fn apply_control_msg(&mut self, (n_gen, z_gen, msg): (u64, u64, WorkerMsg)) {
        match msg {
            WorkerMsg::SetRecolor(doc_id, params, epoch) => {
                // 只更新参数（重着色刷新走 RecolorRefresh）；同参写入幂等，跳过重复。
                // BLOCK：worker 采纳 view 消息携带的世代（view 唯一真源；接线前多次变更经补推
                // 折叠成一次消息，靠携带的最终世代对齐），不自行递增。
                let cur = self
                    .doc_states
                    .get(&doc_id)
                    .map(|st| st.recolor_epoch)
                    .unwrap_or(0);
                if let Some(st) = self.doc_states.get_mut(&doc_id) {
                    st.recolor_epoch = cur.max(epoch);
                    st.recolor = params;
                    // 网格缓存存的是「最终着色」位图（仅 CPU 回退模式；GPU 门控下存 raw/luma、
                    // 着色在绘制时现算）：切档即旧色失效 → 整文档清空（格卡廉价可秒级重渲，
                    // 避免夜/日档切换残留旧色卡；GPU 模式清亦无害）。
                    st.grid_cache.clear();
                }
                // 缓存已清 → 预熟从新几何中心重扫（旧游标会漏扫；新色按当前带宽窗口以新色重熟，
                // 窗口内已缓存页跳过）。
                if let Some(p) = self.grid_prewarm.as_mut()
                    && p.doc_id == doc_id
                {
                    p.reach = 0;
                    p.dir = -1;
                    p.done = false;
                }
            }
            WorkerMsg::SetGridPrewarm(doc_id, full_card, quick_card, scale_factor, geom) => {
                // 预熟开启/目标/几何更新（「网格在用」显式信号）：进入网格 / 卡宽变化 / 滚动
                // 重定中心时 view 推送全清 + 低清两档目标宽 + 带宽几何（center/window/near）+
                // 风暴标志。分三种：
                //  - **风暴（`geom.storm=true`，批S2）**：风暴位并入几何比较（`p.geom != geom`
                //    含风暴翻转）→ 停滚/起手边界重推时**从新中心重扫**最终带；worker 侧不对
                //    风暴做特殊暂停（风暴真正不烧 pdfium 由 view 侧 `grid_step_gen` 把已滚走
                //    旧带请求世代 drop 承担——这里只保持预熟跟随中心，短跳风暴仍能预热落点带）。
                //  - 跨桶（full 档目标分桶变了）→ 目标作废，从新中心重扫新桶；
                //  - 同桶但几何变了（滚动/重定中心，非风暴）→ 更新几何、扫描从新中心重起；
                //  - 同桶同几何重复推送 → 幂等：**不重置扫描进度**（推进中的预熟不打断）。
                let same_doc = self
                    .grid_prewarm
                    .as_ref()
                    .is_some_and(|p| p.doc_id == doc_id);
                let cur_bucket = self
                    .grid_prewarm
                    .as_ref()
                    .map(|p| grid_bucket_width(p.full_card * p.scale_factor.max(1.0)));
                let new_bucket = grid_bucket_width(full_card * scale_factor.max(1.0));
                match self.grid_prewarm.as_mut() {
                    Some(p) if same_doc => {
                        let geom_changed = p.geom != geom;
                        if cur_bucket != Some(new_bucket) || geom_changed {
                            p.full_card = full_card;
                            p.quick_card = quick_card;
                            p.scale_factor = scale_factor;
                            p.geom = geom;
                            p.reach = 0;
                            p.dir = -1;
                            p.done = false;
                        }
                    }
                    _ => {
                        self.grid_prewarm = Some(GridPrewarm {
                            doc_id,
                            full_card,
                            quick_card,
                            scale_factor,
                            geom,
                            reach: 0,
                            dir: -1,
                            done: false,
                        });
                    }
                }
            }
            WorkerMsg::RecolorRefresh(doc_id, keys, tx) => {
                // 圈定可见集 → 挂分帧状态（4.5 步开始逐批回传）。
                self.start_recolor_refresh(doc_id, keys, tx);
            }
            WorkerMsg::Navigate(doc_id, nav) => {
                // L1/L2：worker 采纳 view 消息携带的导航世代（view 唯一真源），不自行递增；
                // `max` 兜底消息乱序（单通道 FIFO 下本不会发生）。
                if let Some(st) = self.doc_states.get_mut(&doc_id) {
                    st.navigate_gen = st.navigate_gen.max(nav);
                }
            }
            WorkerMsg::SetGridGen(doc_id, g) => {
                // 批S2：worker 采纳 view 消息携带的网格导航世代（view 唯一真源），不自行递增。
                if let Some(st) = self.doc_states.get_mut(&doc_id) {
                    st.grid_gen_mirror = st.grid_gen_mirror.max(g);
                }
            }
            WorkerMsg::SetGridStormWindow(doc_id, win) => {
                // 2026-12-01 修复：storm 窗**直接采用**（覆盖语义，后到覆盖先到）；`None` 移除
                // （全放行）——与世代 `max` 采纳不同，窗是当前有效区间。
                if let Some(st) = self.doc_states.get_mut(&doc_id) {
                    st.grid_storm_window_mirror = win;
                }
            }
            WorkerMsg::SetZoomEpoch(doc_id, zoom) => {
                // Z2：worker 采纳 view 消息携带的缩放世代（view 唯一真源），不自行递增。
                if let Some(st) = self.doc_states.get_mut(&doc_id) {
                    st.zoom_epoch_mirror = st.zoom_epoch_mirror.max(zoom);
                }
            }
            other => enqueue_msg(
                (n_gen, z_gen, other),
                &mut self.render_q,
                &mut self.mid_q,
                &mut self.thumb_q,
                &mut self.grid_q,
                &mut self.rest_q,
            ),
        }
    }

    /// 1) 渲染桶出队（render_q）：世代/缩放守卫命中 → void 回发后 `continue`（守卫语义
    /// `n_gen < navigate_gen` 即该请求已过期、永不渲染），否则按 Render / RenderPreview /
    /// RenderTile 渲。取到消息处理完返回 true（= 外层 `continue`），桶空返回 false。
    fn drain_render(&mut self) -> bool {
        let Some((n_gen, z_gen, msg)) = self.render_q.pop_front() else {
            return false;
        };
        let doc = match &msg {
            WorkerMsg::Render(d, ..)
            | WorkerMsg::RenderTile(d, ..)
            | WorkerMsg::RenderPreview(d, ..) => Some(*d),
            _ => unreachable!("render_q 只入 Render/RenderTile/RenderPreview"),
        };
        // L2.3/Z2：出队 drop——`enqueue-n_gen < navigate_gen[doc]` / `enqueue-zoom <
        // zoom_epoch_mirror[doc]` 直接丢弃不渲（快速连续跳/缩放中间档的旧请求不再白白烧
        // pdfium 带宽；`continue` 跳过渲染与回传，rx 由 view 侧清 pending 时已 drop，静默）。
        if let Some(d) = doc {
            let cur = self
                .doc_states
                .get(&d)
                .map(|st| st.navigate_gen)
                .unwrap_or(0);
            if n_gen < cur {
                // **死 pending 自愈（B）**：守卫命中 = 本请求已过期、永不渲染——向请求通道回发
                // void（None），view 侧据此移除 pending 条目（否则该条目静默死占在途预算）。
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            let zcur = self
                .doc_states
                .get(&d)
                .map(|st| st.zoom_epoch_mirror)
                .unwrap_or(0);
            if z_gen < zcur {
                // 同上：缩放中间档请求已过期 → void 回发，防死 pending 占死预算。
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        match msg {
            WorkerMsg::Render(doc_id, req, tx) => {
                // 批S1：真正「开始渲封面」计数（已过世代/缩放守卫，即将调 pdfium）。
                COVER_RENDER_STARTS.fetch_add(1, Ordering::Relaxed);
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        // doc 与 raw_cache 为同 `DocState` 不相交字段，可并存借出；active_page
                        // 为 WorkerState 独立字段（同逻辑见 drain_mid/thumb/grid）。
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let page = self.active_page.get(&st.doc, doc_id, req.page);
                        page.and_then(|page| {
                            render_page(page, req, p, &mut st.raw_cache, RawKind::Cover, gpu)
                        })
                        .map(|mut r| {
                            r.recolor_epoch = epoch;
                            r
                        })
                    }
                    None => None,
                };
                // 批G3-P1b：刚可能写入 raw 缓存（Cover）→ 收敛多 tab 全局预算。
                self.enforce_raw_global_budget();
                let _ = tx.send(result);
            }
            WorkerMsg::RenderPreview(doc_id, req, tx) => {
                // F4 廊封面预览：同 Render 几何与优先级，但 kind=Mid → `finalize_render` 的
                // Mid/Thumb 分支：**不入 raw 缓存**（瞬态底图，切档刷新无消费方）。
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let page = self.active_page.get(&st.doc, doc_id, req.page);
                        page.and_then(|page| {
                            render_page(page, req, p, &mut st.raw_cache, RawKind::Mid, gpu)
                        })
                        .map(|mut r| {
                            r.recolor_epoch = epoch;
                            r
                        })
                    }
                    None => None,
                };
                let _ = tx.send(result);
            }
            WorkerMsg::RenderTile(doc_id, req, tx) => {
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let page = self.active_page.get(&st.doc, doc_id, req.page);
                        page.and_then(|page| render_tile(page, req, p, &mut st.raw_cache, gpu))
                            .map(|mut r| {
                                r.recolor_epoch = epoch;
                                r
                            })
                    }
                    None => None,
                };
                // 批G3-P1b：刚可能写入 raw 缓存（Tile）→ 收敛多 tab 全局预算。
                self.enforce_raw_global_budget();
                let _ = tx.send(result);
            }
            _ => unreachable!("render_q 只入 Render/RenderTile/RenderPreview"),
        }
        true
    }

    /// 2) LOD 占位：Mid（中清）> Thumb（缩略），低于渲染、高于其余。世代/缩放守卫语义同
    /// render_q（**死 pending 自愈（B）**：守卫命中同样回发 void，否则占位链永久失能）。
    fn drain_mid(&mut self) -> bool {
        let Some((n_gen, z_gen, msg)) = self.mid_q.pop_front() else {
            return false;
        };
        let doc = match &msg {
            WorkerMsg::Mid(d, ..) => Some(*d),
            _ => unreachable!("mid_q 只入 Mid"),
        };
        if let Some(d) = doc {
            let cur = self
                .doc_states
                .get(&d)
                .map(|st| st.navigate_gen)
                .unwrap_or(0);
            if n_gen < cur {
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            let zcur = self
                .doc_states
                .get(&d)
                .map(|st| st.zoom_epoch_mirror)
                .unwrap_or(0);
            if z_gen < zcur {
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        match msg {
            WorkerMsg::Mid(doc_id, page_idx, sf, tx) => {
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let pg = self.active_page.get(&st.doc, doc_id, page_idx);
                        pg.and_then(|pg| render_mid(pg, page_idx, sf, p, &mut st.raw_cache, gpu))
                            .map(|mut r| {
                                r.recolor_epoch = epoch;
                                r
                            })
                    }
                    None => None,
                };
                let _ = tx.send(result);
            }
            _ => unreachable!("mid_q 只入 Mid"),
        }
        true
    }

    /// 2) LOD 占位：Thumb（缩略）。世代/缩放守卫语义同 render_q。
    fn drain_thumb(&mut self) -> bool {
        let Some((n_gen, z_gen, msg)) = self.thumb_q.pop_front() else {
            return false;
        };
        let doc = match &msg {
            WorkerMsg::Thumb(d, ..) => Some(*d),
            _ => unreachable!("thumb_q 只入 Thumb"),
        };
        if let Some(d) = doc {
            let cur = self
                .doc_states
                .get(&d)
                .map(|st| st.navigate_gen)
                .unwrap_or(0);
            if n_gen < cur {
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            let zcur = self
                .doc_states
                .get(&d)
                .map(|st| st.zoom_epoch_mirror)
                .unwrap_or(0);
            if z_gen < zcur {
                void_render_request(&msg);
                RENDER_GUARD_VOIDED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        match msg {
            WorkerMsg::Thumb(doc_id, page_idx, tx) => {
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let pg = self.active_page.get(&st.doc, doc_id, page_idx);
                        pg.and_then(|pg| render_thumb(pg, page_idx, p, &mut st.raw_cache, gpu))
                            .map(|mut r| {
                                r.recolor_epoch = epoch;
                                r
                            })
                    }
                    None => None,
                };
                let _ = tx.send(result);
            }
            _ => unreachable!("thumb_q 只入 Thumb"),
        }
        true
    }

    /// 0.5) 收口一宗**已真正落盘**的磁盘写回（worker 主循环每轮最先 poll，主 agent 打工态
    ///      一览见模块头；IO 线程 FIFO 完成序 == 提交序，单槽逐次配平）：
    ///      - `Ok` = 写临时文件 + fsync + rename 全部成功 → 此刻才把 `new_stores` 提交到
    ///        `doc_states[doc].stores`（保「stores 只在真正落盘后更新」现状语义）；
    ///      - `Err` = IO 线程错误**原样**回传（文案逐字一致，绝不丢）；
    ///      随后把 IO 终态投递给 view 等待方（`PendingWriteIo::reply`）——**成功送达 view
    ///      = 磁盘+fsync+rename 真正完成之后**（严格契约，不得提前）。
    /// 返回 `true` = 已收口一宗（外层 `continue` 回主循环；view 的保存 future 已被唤醒、
    /// rest 家族随之解阻塞）。
    fn drain_write_io(&mut self) -> bool {
        let Some(outcome) = self.write_io.try_completion() else {
            return false;
        };
        let Some(pending) = self.pending_writeio.take() else {
            // 收到完成但无在途项：理论不可达（单槽 + FIFO 配平）。防御：丢弃防错、不 panic。
            return true;
        };
        if outcome.is_ok() {
            // 只在真正落盘后提交 stores 新镜像（Save/Extract 无 new_stores = None → 不动）。
            if let Some(new_stores) = &pending.new_stores
                && let Some(st) = self.doc_states.get_mut(&pending.doc_id)
            {
                st.stores = Some(new_stores.clone());
            }
        }
        (pending.reply)(outcome);
        true
    }

    /// 提交一宗磁盘写回：worker 已产出内存 `bytes`（pdfium 重编码），把纯文件 IO 交给
    /// [`WriteIoDriver`]（独立 IO 线程）执行并登记在途项——worker **不等**立刻回渲染主循环；
    /// 落盘完成由 [`Self::drain_write_io`] 收口（更新 stores + 回传 view）。
    ///
    /// `new_stores`: IO 成功后要写入 stores 的新镜像（写盘编辑型）；纯落盘（Save/Extract）
    /// 为 `None`。`reply`: 把 IO 终态投递给 view tx 的闭包（只在 IO 完成后调用一次）。
    ///
    /// 单槽不变式：`drain_rest` 在在途期整体让出 → 任一时刻至多一宗在途（`debug_assert`
    /// 防错），保序（现状单线程顺序）零乱序。
    fn submit_write_io(
        &mut self,
        doc_id: DocId,
        target: PathBuf,
        bytes: Vec<u8>,
        new_stores: Option<Arc<Vec<u8>>>,
        reply: Box<dyn FnOnce(anyhow::Result<()>)>,
    ) {
        debug_assert!(
            self.pending_writeio.is_none(),
            "rest 写回已被在途项整体阻塞，不该再提交第二宗"
        );
        if self.write_io.submit(target, bytes) {
            self.pending_writeio = Some(PendingWriteIo {
                doc_id,
                new_stores,
                reply,
            });
        } else {
            // 防御：IO 线程已退出（worker 生命周期内理论不可达）→ 立即回传错误，绝不丢错误、
            // 绝不把 view 等待方留在永久挂起（正常时 reply 恒由 [`Self::drain_write_io`] 在
            // 真正落盘后才调用）。
            reply(Err(anyhow!("磁盘写回线程已退出，写盘未执行")));
        }
    }

    /// 3) 其余 FIFO（rest_q）：Open / Close / Text / Search / 写回·页操作·注释读回。
    ///    Search 只登记成分片状态；写回类与注释读回属低频结构操作，不抢栅格化。rest 类与
    ///    导航/缩放世代无关，`n_gen`/`z_gen` 恒忽略（rest 类不参与世代比对）。`pdfium` 供
    ///    Open/OpenPath 载入（`DocState` 不持有它，`run` 借入）。
    fn drain_rest(
        &mut self,
        pdfium: &'a Pdfium,
        fpdf: &'a dyn PdfiumLibraryBindings,
    ) -> bool {
        // 在途磁盘写回未完成 → 阻塞**整个 rest 家族**（Open/Close/Text/写回/页操作/注释读回
        // 一律让位）：与现状单线程串行顺序一致——前一宗写回必须「完全落盘 + stores 更新 +
        // view 回传」后才处理下一宗（否则同/异 doc 的 stores 时间线会乱、保序被破坏）。
        // 渲染/占位/网格不受影响，照常插队——这正是「写盘移出 worker」的目标。
        if self.pending_writeio.is_some() {
            return false;
        }
        let Some((_gen, _z, msg)) = self.rest_q.pop_front() else {
            return false;
        };
        match msg {
            WorkerMsg::Open(doc_id, bytes, tx) => {
                let t0 = std::time::Instant::now();
                // T3 延迟克隆：打开不再镜像源字节（stores 留空，省一份整本驻留）；首写/首读经
                // [`writeback::materialize_stores`] 从 live 渲染 doc 惰性物化。原始 bytes 移给
                // 渲染 doc（pdfium 内部 source_byte_buffer 持有）。
                let result = match pdfium.load_pdf_from_byte_vec(bytes, None) {
                    Ok(doc) => {
                        let t1 = std::time::Instant::now();
                        let dims = doc_page_dims(&doc);
                        let t2 = std::time::Instant::now();
                        // 批G2-B：outline 提取**不再同步**——Open 返回即 dims 完成，目录由独立
                        // 的 [`WorkerMsg::Outline`] 在后台提取、异步送达 view（打开首帧不被 TOC
                        // 重文档拖后）。
                        if timing() {
                            eprintln!(
                                "[{:.1}ms] [OPEN-STRUCT] load={:.1}ms dims({}) total={:.1}ms (outline 已异步化)",
                                crate::pdf::timing_ms(),
                                t1.duration_since(t0).as_secs_f64() * 1e3,
                                dims.len(),
                                t2.duration_since(t0).as_secs_f64() * 1e3,
                            );
                        }
                        self.doc_states.insert(doc_id, DocState::new(doc));
                        Ok(dims)
                    }
                    Err(e) => Err(anyhow::anyhow!("PDF 解析失败：{e}")),
                };
                let _ = tx.send(result);
            }
            // 批G2-P1a：路径直开（免整档入读）。中文路径安全——见 [`PdfWorker::open_from_path`]。
            // 失败给 Err，view 层 `open_from_path_fallback` 回退字节打开。
            WorkerMsg::OpenPath(doc_id, path, tx) => {
                let t0 = std::time::Instant::now();
                let result = if force_byte_open_for_test() {
                    // 测试专用强制回退门：让「路径失败 → 字节回退仍可用」判别式真实执行
                    // （K173：证明防御路径被走到，非假绿）。
                    Err(anyhow!(
                        "测试强制回退字节打开（VUICK_PDF_FORCE_BYTE_OPEN=1）"
                    ))
                } else {
                    match pdfium.load_pdf_from_file(&path, None) {
                        Ok(doc) => {
                            PATH_OPEN_OK.fetch_add(1, Ordering::Relaxed);
                            let dims = doc_page_dims(&doc);
                            if timing() {
                                eprintln!(
                                    "[{:.1}ms] [OPEN-PATH] {:?} pages={} load+dims={:.1}ms",
                                    crate::pdf::timing_ms(),
                                    path,
                                    dims.len(),
                                    t0.elapsed().as_secs_f64() * 1e3,
                                );
                            }
                            self.doc_states.insert(doc_id, DocState::new(doc));
                            Ok(dims)
                        }
                        Err(e) => Err(anyhow::anyhow!("路径直开失败（{path:?}）：{e}")),
                    }
                };
                let _ = tx.send(result);
            }
            // 批G2-B：后台 outline 提取（低优先级 rest 类，不抢栅格化）；异步送达 view。
            WorkerMsg::Outline(doc_id, tx) => {
                let outlines = match self.doc_states.get(&doc_id) {
                    Some(st) => {
                        OUTLINE_EXTRACT_STARTS.fetch_add(1, Ordering::Relaxed);
                        extract_outline(&st.doc)
                    }
                    None => Vec::new(),
                };
                let _ = tx.send(outlines);
            }
            WorkerMsg::Close(doc_id) => {
                // 问题 A：先释放活跃页缓存句柄（FPDF_ClosePage）再 drop 关文档
                // （FPDF_CloseDocument），防「文档已关、缓存页句柄悬空」的 UAF。
                self.close_doc(doc_id);
            }
            WorkerMsg::Text(doc_id, page, tx) => {
                // 走 worker 侧页文本缓存（与 search 同池共用）：Text 预取暖搜索、搜索暖预取，
                // 同文档内不重复抽取。
                let result = self.doc_states.get(&doc_id).and_then(|st| {
                    cached_page_text(&mut self.page_text_cache, &st.doc, doc_id, page)
                });
                let _ = tx.send(result);
            }
            WorkerMsg::PageImages(doc_id, page, tx) => {
                let result = self
                    .doc_states
                    .get(&doc_id)
                    .and_then(|st| extract_page_images(&st.doc, page));
                let _ = tx.send(result);
            }
            WorkerMsg::ImagePixels(doc_id, page, obj_index, w, h, tx) => {
                let result = self
                    .doc_states
                    .get(&doc_id)
                    .and_then(|st| extract_image_pixels(&st.doc, page, obj_index, w, h));
                let _ = tx.send(result);
            }
            WorkerMsg::Search(doc_id, needle, tx) => {
                if needle.is_empty() {
                    let _ = tx.send(Some(PdfSearchResults {
                        hits: Vec::new(),
                        truncated: false,
                    }));
                } else if let Some(page_count) = self
                    .doc_states
                    .get(&doc_id)
                    .map(|st| st.doc.pages().len() as usize)
                {
                    // 只登记成分片状态：后续每轮在「步骤 4」分片执行，不整段占用 worker。
                    self.pending_search = Some(PendingSearch {
                        doc_id,
                        needle: needle.chars().collect(),
                        next_page: 0,
                        page_count,
                        hits: Vec::new(),
                        truncated: false,
                        tx,
                    });
                } else {
                    let _ = tx.send(None);
                }
            }
            // ---- 写回 / 页操作 / 注释读回 ----
            //     写盘型写回（Annotate/InsertBlankPage/DeletePage/ExtractPage/Save/SplitToFile）
            //     = **两阶段收口**：① worker 只做 pdfium 内存准备（重编码成 bytes）+ 提交给
            //     独立 IO 线程（[`Self::submit_write_io`]），不等、立即回渲染主循环；② 落盘
            //     （写临时文件+fsync+rename）完成后经 [`Self::drain_write_io`] 更新 stores 并
            //     把 Ok/Err 回传 view（**成功只在真正落盘后送达**）。结果语义逐字不变。
            WorkerMsg::Annotate(doc_id, items, out, tx) => {
                let prep = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_prepare(st, fpdf, |b, raw| {
                        apply_annotations_raw(b, raw, &items)
                    })
                });
                match prep {
                    Ok((new_bytes, count)) => {
                        // stores 新镜像 = 待落盘同一份 bytes；IO 成功后才提交（现状语义：
                        // 落盘失败 → stores 保持操作前基线）。
                        let new_stores = Arc::new(new_bytes);
                        let job_bytes = (*new_stores).clone();
                        self.submit_write_io(
                            doc_id,
                            out,
                            job_bytes,
                            Some(new_stores),
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res.map(|()| count));
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::InsertBlankPage(doc_id, at, w, h, out, tx) => {
                let prep = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_prepare(st, fpdf, |b, raw| {
                        let page = unsafe { b.FPDFPage_New(raw, at as c_int, w as f64, h as f64) };
                        if page.is_null() {
                            return Err(anyhow!("插入空白页失败（at={at} {w:.1}x{h:.1}pt）"));
                        }
                        // 新页句柄须 Close 释放（同 FPDF_LoadPage 的对称语义）
                        unsafe { b.FPDF_ClosePage(page) };
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                match prep {
                    Ok((new_bytes, count)) => {
                        let new_stores = Arc::new(new_bytes);
                        let job_bytes = (*new_stores).clone();
                        self.submit_write_io(
                            doc_id,
                            out,
                            job_bytes,
                            Some(new_stores),
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res.map(|()| count));
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::DeletePage(doc_id, index, out, tx) => {
                // 越界/单页守卫以**实际待写 bytes**（stores←raw 句柄页数）为准，而非
                // `doc`（渲染文档可能在连环操作中滞后于 stores，旧计数会误判/漏判）。
                let prep = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_prepare(st, fpdf, |b, raw| {
                        let count = unsafe { b.FPDF_GetPageCount(raw) } as usize;
                        if count <= 1 {
                            return Err(anyhow!("不能删除仅剩的 1 页（当前 {count} 页）"));
                        }
                        if index >= count {
                            return Err(anyhow!("页码越界：删除第 {index} 页（共 {count} 页）"));
                        }
                        unsafe { b.FPDFPage_Delete(raw, index as c_int) };
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                match prep {
                    Ok((new_bytes, count)) => {
                        let new_stores = Arc::new(new_bytes);
                        let job_bytes = (*new_stores).clone();
                        self.submit_write_io(
                            doc_id,
                            out,
                            job_bytes,
                            Some(new_stores),
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res.map(|()| count));
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::ExtractPage(doc_id, index, out, tx) => {
                let prep = self
                    .doc_state_mut(doc_id)
                    .and_then(|st| writeback_extract_prepare(st, fpdf, index));
                match prep {
                    Ok(bytes) => {
                        // 提取不改 stores（new_stores=None）；落盘成功后回传 Ok / 失败原样 Err。
                        self.submit_write_io(
                            doc_id,
                            out,
                            bytes,
                            None,
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res);
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::Save(doc_id, out, tx) => {
                let prep = self.doc_state_mut(doc_id).and_then(|st| writeback_save_prepare(st, fpdf));
                match prep {
                    Ok(bytes) => {
                        // 另存/刷新不改 stores；落盘成功后回传 Ok / 失败原样 Err。
                        self.submit_write_io(
                            doc_id,
                            out,
                            bytes,
                            None,
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res);
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            // 待保存模型：内存级页面操作 / 镜像替换——只改 stores，不写盘。
            WorkerMsg::MemOpInsert(doc_id, at, w, h, tx) => {
                let result = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_mem(st, fpdf, |b, raw| {
                        let page = unsafe { b.FPDFPage_New(raw, at as c_int, w as f64, h as f64) };
                        if page.is_null() {
                            return Err(anyhow!("插入空白页失败（at={at} {w:.1}x{h:.1}pt）"));
                        }
                        unsafe { b.FPDF_ClosePage(page) };
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                let _ = tx.send(result);
            }
            WorkerMsg::MemOpDelete(doc_id, index, tx) => {
                let result = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_mem(st, fpdf, |b, raw| {
                        let count = unsafe { b.FPDF_GetPageCount(raw) } as usize;
                        if count <= 1 {
                            return Err(anyhow!("不能删除仅剩的 1 页（当前 {count} 页）"));
                        }
                        if index >= count {
                            return Err(anyhow!("页码越界：删除第 {index} 页（共 {count} 页）"));
                        }
                        unsafe { b.FPDFPage_Delete(raw, index as c_int) };
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                let _ = tx.send(result);
            }
            WorkerMsg::MemOpReorder(doc_id, new_order, tx) => {
                let result = self
                    .doc_state_mut(doc_id)
                    .and_then(|st| reorder_edit_mem(st, fpdf, new_order));
                let _ = tx.send(result);
            }
            WorkerMsg::MemOpBatchDelete(doc_id, pages, tx) => {
                let result = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_mem(st, fpdf, |b, raw| {
                        let count = unsafe { b.FPDF_GetPageCount(raw) } as usize;
                        // 逐页校验 + 去重（重复项只删一次，不视作错误）。
                        // HashSet 记录已见页：插入成功 = 首次出现 → 保序收集（O(n)，
                        // 替代原 `Vec::contains` 的 O(n²)）。
                        let mut seen: HashSet<usize> = HashSet::with_capacity(pages.len());
                        let mut to_delete: Vec<usize> = Vec::with_capacity(pages.len());
                        for &p in pages.iter() {
                            if p >= count {
                                return Err(anyhow!(
                                    "页码越界：批量删除第 {p} 页（共 {count} 页）"
                                ));
                            }
                            if seen.insert(p) {
                                to_delete.push(p);
                            }
                        }
                        // 保留至少 1 页（对齐单页删除「不能删除仅剩的 1 页」不变式，防产出
                        // 0 页文档）。
                        if to_delete.len() >= count {
                            return Err(anyhow!(
                                "批量删除将删光全部 {count} 页（须保留至少 1 页）"
                            ));
                        }
                        // 按索引降序循环删除：先删高位，低位下标不受已删高位位移影响
                        // （升序删会因下标位移错删）。
                        to_delete.sort_unstable_by(|a, b| b.cmp(a));
                        for &p in to_delete.iter() {
                            unsafe { b.FPDFPage_Delete(raw, p as c_int) };
                        }
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                let _ = tx.send(result);
            }
            WorkerMsg::MemOpRotate(doc_id, pages, quarter, tx) => {
                let result = self
                    .doc_state_mut(doc_id)
                    .and_then(|st| rotate_edit_mem(st, fpdf, &pages, quarter));
                let _ = tx.send(result);
            }
            WorkerMsg::Print(doc_id, target, pages, tx) => {
                let result = self
                    .doc_state_mut(doc_id)
                    .and_then(|st| print::print_doc(st, fpdf, doc_id, &target, &pages));
                let _ = tx.send(result);
            }
            WorkerMsg::ExportPages(doc_id, pages, out, tx) => {
                // 导出不再整本同步（长档一次性栅格+落盘会饿死 render/mid/thumb）：只把请求
                // 登成 [`PendingExport`] 分片状态挂 `pending_export`，由主循环步骤 4.7 每片推进
                // 一段后 `continue`，让瓦片/封面在导出期间插队。**登记即取 stores 快照**
                //（[`materialize_stores`]，存进 [`PendingExport::snapshot`]）：导出快照 = 登记
                // 时刻，此后到达的任何写回/Close 都影响不到本导出（对齐旧同步路径「导出不可
                // 被打断」的起点语义）。文档不存在 → 原地回传 Err（与现状同步路径同文案）。
                let prep = self.doc_state_mut(doc_id).and_then(|st| materialize_stores(st));
                match prep {
                    Ok(snapshot) => {
                        // FIFO 排队：多导出请求依次处理（与旧同步路径 rest_q 顺序逐个一致，
                        // 防并发覆盖挂起先发调用）；同批仅队头分片推进、其余排队等待。
                        self.pending_export.push_back(PendingExport::new_request(
                            fpdf,
                            pages,
                            out,
                            tx,
                            snapshot,
                        ));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::SplitToFile(doc_id, (start, end), out, tx) => {
                // 拆分 = ① 区间提取落盘 + ② 从当前移除（降序删）。分两阶段：worker 先做
                // 全部 FPDF 内存准备（`writeback_split_prepare` 产出 extracted 区段 bytes +
                // 移除区间后的 after 镜像 + 计数），再提交 extracted 给 IO 线程落盘；
                // **IO 成功后**才提交 stores 新镜像（after）并回传 `Ok((written, mem))`——
                // 保证「拆出文件真正落盘前当前文档不变」的现状语义（文件写失败 → 整个操作
                // Err、stores 送回操作前基线）。
                let prep = self
                    .doc_state_mut(doc_id)
                    .and_then(|st| writeback_split_prepare(st, fpdf, start, end));
                match prep {
                    Ok((extracted, written, mem)) => {
                        // 文件 `out` 应写**拆分出的区段**（extracted）；stores 新镜像 = 剩余
                        // 内容（after）。IO 成功后才提交 stores 并回传 Ok。
                        let new_stores = Arc::new(mem.after.clone());
                        self.submit_write_io(
                            doc_id,
                            out,
                            extracted,
                            Some(new_stores),
                            Box::new(move |res: anyhow::Result<()>| {
                                let _ = tx.send(res.map(|()| (written, mem)));
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            WorkerMsg::MergeFromBytes(doc_id, src_bytes, tx) => {
                // 追加合并复用 `writeback_edit_mem` 骨架（before/after/count + stores 更新）：
                // 闭包内从**字节消息**解析（view 侧读端已走过大小上界 `PDF_MERGE_MAX_SRC_BYTES`
                // 与「合并源过大」文案——worker 不再读文件、不再阻塞 pdfium 单工作线程；字节经
                // 通道切边，view 侧元数据预检 + 有界读盘后才发此消息）+ `FPDF_ImportPages` 追加。
                // 解析失败快速 Err 护栏（坏字节 → pdfium 快速失败，不 OOM）。
                let result = self.doc_state_mut(doc_id).and_then(|st| {
                    writeback_edit_mem(st, fpdf, |b, raw| {
                        let src_raw = unsafe { load_raw_doc(b, &src_bytes)? };
                        let src_count = unsafe { b.FPDF_GetPageCount(src_raw) } as usize;
                        if src_count == 0 {
                            unsafe { b.FPDF_CloseDocument(src_raw) };
                            return Err(anyhow!("合并源不含任何页面"));
                        }
                        let dst_count = unsafe { b.FPDF_GetPageCount(raw) } as usize;
                        // 追加：`FPDF_ImportPages` 的 index 是**插入位置**，必须传「目标文档
                        // 当前页数」才能追加到尾部（传 0 = 插到开头）。
                        let range = if src_count == 1 {
                            "1".to_string()
                        } else {
                            format!("1-{src_count}")
                        };
                        let ok =
                            unsafe { b.FPDF_ImportPages(raw, src_raw, &range, dst_count as c_int) };
                        unsafe { b.FPDF_CloseDocument(src_raw) };
                        if !b.is_true(ok) {
                            return Err(anyhow!(
                                "合并导入失败（FPDF_GetLastError={}）",
                                fpdf_last_error(b)
                            ));
                        }
                        Ok(unsafe { b.FPDF_GetPageCount(raw) } as usize)
                    })
                });
                let _ = tx.send(result);
            }
            WorkerMsg::MemRestoreBytes(doc_id, bytes, tx) => {
                // 原语义：仅当 stores 已有该文档条目（已物化）才允许替换镜像；未物化 → Err。
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) if st.stores.is_some() => {
                        let len = bytes.len();
                        st.stores = Some(Arc::new(bytes));
                        Ok(len)
                    }
                    _ => Err(anyhow!("文档 {doc_id} 不存在（无法恢复镜像）")),
                };
                let _ = tx.send(result);
            }
            WorkerMsg::MemGetBytes(doc_id, tx) => {
                // T3：惰性物化后读回（None = 文档不存在 / 物化失败）。
                let r = self
                    .doc_state_mut(doc_id)
                    .ok()
                    .and_then(|st| materialize_stores(st).ok())
                    .map(|b| b.to_vec());
                let _ = tx.send(r);
            }
            WorkerMsg::MemState(doc_id, tx) => {
                // T3 DIAG 只读探针：stores 物化状态（不触发物化）。
                // `None` = 尚未物化（打开即省一份源字节）；`Some(len)` = 已物化字节长。
                let r = self
                    .doc_states
                    .get(&doc_id)
                    .and_then(|st| st.stores.as_ref().map(|b| b.len()));
                let _ = tx.send(r);
            }
            WorkerMsg::RawCacheLen(doc_id, tx) => {
                let n = self
                    .doc_states
                    .get(&doc_id)
                    .map_or(0, |st| st.raw_cache.len());
                let _ = tx.send(n);
            }
            WorkerMsg::GridCacheLen(doc_id, tx) => {
                let n = self
                    .doc_states
                    .get(&doc_id)
                    .map_or(0, |st| st.grid_cache.len());
                let _ = tx.send(n);
            }
            WorkerMsg::GridCacheBuckets(doc_id, tx) => {
                let entries = self
                    .doc_states
                    .get(&doc_id)
                    .map(|st| {
                        st.grid_cache
                            .iter()
                            .map(|e| (e.page, e.bucket_px))
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = tx.send(entries);
            }
            WorkerMsg::NavigateGen(doc_id, tx) => {
                let n = self
                    .doc_states
                    .get(&doc_id)
                    .map(|st| st.navigate_gen)
                    .unwrap_or(0);
                let _ = tx.send(n);
            }
            WorkerMsg::ReadAnnotations(doc_id, page, tx) => {
                let result = match self.doc_states.get(&doc_id) {
                    Some(st) => read_annotations(&st.doc, page)
                        .ok_or_else(|| anyhow!("文档或第 {page} 页不存在")),
                    None => Err(anyhow!("文档 {doc_id} 不存在")),
                };
                let _ = tx.send(result);
            }
            _ => unreachable!(
                "rest_q 只入 Open/Close/Text/PageImages/ImagePixels/Search/写回/页操作/注释读回"
            ),
        }
        true
    }

    /// 3.5) Grid 网格缩略图（背景信道，**最低优先级**）：排序 render > mid > thumb > rest >
    ///      grid——仅当 render/mid/thumb/rest 均空时才出队（rest 类恒先于 grid）。
    ///      桶内 FIFO + **批S2 grid 世代** + Z2 缩放 drop + **风暴窗 never-start**（网格请求
    ///      只对 `grid_gen_mirror` 比对——读侧 `navigate_gen`（Render 类家系）与网格解耦）。
    ///      ⚠️ 已知陷阱：grid 桶出队守卫命中用 `continue`（**不回** `void_render_request`），
    ///      ⚠️ 与 render/mid/thumb 的「死 pending 自愈 void」语义不同——此处必须保留。
    fn drain_grid(&mut self) -> bool {
        let Some((n_gen, z_gen, msg)) = self.grid_q.pop_front() else {
            return false;
        };
        let doc = match &msg {
            WorkerMsg::Grid(d, ..) => Some(*d),
            _ => unreachable!("grid_q 只入 Grid"),
        };
        // 桶内 FIFO + 批S2 grid 世代 + Z2 缩放 drop（旧世代网格卡不渲；守卫命中 continue，
        // 不回 void——网格侧的死卡由 view 侧 `grid_step_gen` 清 pending，语义保留）。
        if let Some(d) = doc {
            let gcur = self
                .doc_states
                .get(&d)
                .map(|st| st.grid_gen_mirror)
                .unwrap_or(0);
            if n_gen < gcur {
                return true;
            }
            let zcur = self
                .doc_states
                .get(&d)
                .map(|st| st.zoom_epoch_mirror)
                .unwrap_or(0);
            if z_gen < zcur {
                return true;
            }
            // 2026-12-01 修复：**风暴窗 never-start**——页出当前风暴窗 ([ws,we]) → 直接 drop
            // 不渲（滚走的旧带在出队侧被窗拦下，代替逐帧 `grid_step_gen` 世代杀；窗 = 派发带
            // 超集 → 窗内请求永不误杀、idle 升级不受限）。缺失 = 无窗 = 全放行。
            if let Some((ws, we)) = self
                .doc_states
                .get(&d)
                .and_then(|st| st.grid_storm_window_mirror)
                && let WorkerMsg::Grid(_, page, ..) = &msg
                && (*page < ws || *page > we)
            {
                return true;
            }
        }
        match msg {
            WorkerMsg::Grid(doc_id, page, card_width, scale_factor, tx) => {
                let gpu = crate::recolor::gpu_recolor_gate();
                let result = match self.doc_states.get_mut(&doc_id) {
                    Some(st) => {
                        let p = st.recolor;
                        let epoch = st.recolor_epoch; // W1 世代回填
                        let r = render_grid(
                            &st.doc,
                            page,
                            card_width * scale_factor.max(1.0),
                            p,
                            &mut st.grid_cache,
                            &mut self.grid_seq,
                            gpu,
                        );
                        r.map(|mut r| {
                            r.recolor_epoch = epoch;
                            r
                        })
                    }
                    None => None,
                };
                let _ = tx.send(result);
            }
            _ => unreachable!("grid_q 只入 Grid"),
        }
        true
    }

    /// 4) 无渲染/占位/其他积压时，跑一片在途检索再回主循环（新渲染消息可插队）。每片至多
    ///    数页/数 ms，因此检索期间的前台渲染冻结有上界，不再拖到全文扫完。
    fn drain_search_slice(&mut self) -> bool {
        let Some(mut ps) = self.pending_search.take() else {
            return false;
        };
        match self.doc_states.get_mut(&ps.doc_id) {
            Some(st) => search_slice(st, &mut self.page_text_cache, &mut ps),
            None => {
                // 文档已被 Close：收尾（返回已扫到的部分结果）
                ps.page_count = ps.next_page;
            }
        }
        if ps.is_done() {
            let _ = ps.tx.send(Some(PdfSearchResults {
                hits: ps.hits,
                truncated: ps.truncated,
            }));
        } else {
            self.pending_search = Some(ps);
        }
        true
    }

    /// 4.5) 重着色刷新**分帧分批**回传：每轮循环只就地重着色并回传一个 [`RECOLOR_BATCH_BYTES`]
    ///      的批次（≥ 1 条，首批 = scope 首=近中心页），随后回主循环——渲染/占位消息可在批次间
    ///      插队。全部回传完（keys 空）→ 记录 `last_refreshed`、断通道；raw 恒为未着色单真值
    ///      （现算现发，绝不改缓存）。
    fn drain_refresh_batch(&mut self) -> bool {
        let Some(mut pr) = self.pending_refresh.take() else {
            return false;
        };
        let doc_id = pr.doc_id;
        // 预建 (kind,page,row,col)→条目下标 索引：每 key O(1) 查，替代原逐 key 线性扫描缓存的
        // O(keys×cache)。本块内 raw_cache 不被改动，整块复用同一不可变借用（cache_vec），
        // batch 内 `&RawEntry` 亦借用自它（借用在最后一次使用后即结束，供收尾 get_mut）。
        let cache_vec = self.doc_states.get(&doc_id).map(|st| &st.raw_cache);
        let index: HashMap<(RawKind, usize, u32, u32), usize> = cache_vec
            .map(|v| {
                v.iter()
                    .enumerate()
                    .map(|(i, e)| ((e.kind, e.page, e.row, e.col), i))
                    .collect()
            })
            .unwrap_or_default();
        let mut budget = RECOLOR_BATCH_BYTES as i64;
        let mut batch: Vec<&RawEntry> = Vec::new();
        while let Some(key) = pr.keys.front().copied() {
            // 查该 key 的缓存原图（已被 FIFO 挤出 → 跳过该 key：view 保持旧着色，用户滚回/缩放
            // 到该格时走常规渲染按新参数现算，不补回传）。【预期行为】48MB 预算紧张下「滚出再滚回」
            // 的首可视页封面恰是最早写入的最旧条目，最易被挤出 → 刷新对该 key 为空跳过 = **部分
            // 刷新**（回传 ⊆ 仍驻留缓存的可见集子集），靠下一交互重渲恢复（WARN-1/WARN-2 钉死）。
            let raw = cache_vec.and_then(|v| {
                index
                    .get(&(key.kind, key.page, key.row, key.col))
                    .map(|&i| &v[i])
            });
            match raw {
                Some(raw) => {
                    let cost = raw.bgra.len() as i64;
                    if !batch.is_empty() && cost > budget {
                        break; // 本批预算满（≥ 1 条已装入）
                    }
                    budget -= cost;
                    batch.push(raw);
                    pr.keys.pop_front();
                }
                None => {
                    pr.keys.pop_front();
                }
            }
        }
        for en in recolored_entries(&batch, pr.params, crate::recolor::gpu_recolor_gate()) {
            let _ = pr.tx.send(en);
        }
        if pr.keys.is_empty() {
            // 本批把剩余全发完 → 记录完成参数（同参短路基准），tx 随后 drop 断通道。
            if let Some(st) = self.doc_states.get_mut(&doc_id) {
                st.last_refreshed = pr.params;
            }
        } else {
            self.pending_refresh = Some(pr); // 下轮循环继续下一批
        }
        true
    }

    /// 4.7) 在途导出**分片推进**（[`PendingExport`]）：每轮只推进**队头**一片工作后 `continue`
    ///      回主循环——建状态（用登记时快照载入/校验/建目标文档）或一段 `FPDF_ImportPages`
    ///      或收尾落盘——让 render/mid/thumb 瓦片在导出期间插队（长档导出不再整本同步饿死
    ///      栅格化）；全部段导完再一次性 `FPDF_SaveAsCopy` 落盘并回传页数，队头结束、下一
    ///      请求出队。**Close 中途不影响本导出**：快照在登记时刻已取（[`PendingExport::snapshot`]），
    ///      即使 doc_states 已 remove 该文档，导出仍用快照完成导入+落盘并回传 Ok——对齐旧
    ///      同步路径「导出不可被打断」语义。
    fn step_pending_export(&mut self) -> bool {
        // 在途磁盘写回未完成 → 导出分片暂停（不让导出收尾的落盘与在途写回并发出队——现状
        // 单线程下导出片不可能在一宗写回中途跑；导出快照已在登记时刻取好，不受写回影响，
        // 此处仅避免并发落盘）。渲染/占位不受影响；IO 完成一经 [`Self::drain_write_io`] 收口，
        // 下轮即恢复推进。
        if self.pending_writeio.is_some() {
            return false;
        }
        let Some(mut pe) = self.pending_export.pop_front() else {
            return false;
        };
        match pe.phase {
            ExportPhase::Setup => {
                // 首片：用登记时快照载入 raw → 严格校验 → 建目标文档；失败在此回传原样 Err
                //（begin 内句柄已关净、目标文件未产生）。**不再按 doc_states 判存**——快照已
                // 在手，Close 中途不影响本导出（导出用快照完成落盘并回传 Ok）。
                match pe.begin() {
                    // 建好 → 仍是队头（`push_front` 保持），下轮开始逐段导入。
                    Ok(()) => self.pending_export.push_front(pe),
                    Err(e) => {
                        let _ = pe.tx.send(Err(e));
                    }
                }
            }
            ExportPhase::Importing => match pe.step_import() {
                Ok(true) => {
                    // 还有段：回主循环，让渲染/占位插队（仍为队头）。
                    self.pending_export.push_front(pe);
                }
                Ok(false) => {
                    // 段全导完：收尾落盘 + 关柄 + 回传去重后页数；队头结束不回队。
                    let result = pe.finish();
                    let _ = pe.tx.send(result);
                }
                Err(e) => {
                    // 导入失败：`pe` Drop 关闭句柄，回传原样 Err；队头结束不回队。
                    let _ = pe.tx.send(Err(e));
                }
            },
        }
        true
    }

    /// 5.5) 网格**带宽预熟**（本线，M1+T6）：走到这里即证 render/mid/thumb/rest/grid 全空 +
    ///       pending_search/pending_refresh 无（任一非空都会在更早步骤 `continue` 走掉）且预熟
    ///       启用未完成时，按当前 idle 片推进一页（近带全清+低清、中带仅低清，写进
    ///       `grid_cache`）。检测到推进/收尾 → true（外层 `continue` 回主循环查队列，任何真实
    ///       消息到达即被抢占）；预熟未启用 → false。扫描**从中心页起双向交替外扩**（`reach`/
    ///       `dir`），窗口刷齐 → 自然 idle（`grid_prewarm = None`）。
    fn step_grid_prewarm(&mut self) -> bool {
        // 先把预熟字段按值取出（避免 `grid_prewarm` 借用跨 render_grid 与状态清/改）。
        let Some((pre_doc_id, pre_full, pre_quick, pre_scale, geom, reach, dir, done)) =
            self.grid_prewarm.as_ref().map(|p| {
                (
                    p.doc_id,
                    p.full_card,
                    p.quick_card,
                    p.scale_factor,
                    p.geom,
                    p.reach,
                    p.dir,
                    p.done,
                )
            })
        else {
            return false;
        };
        let Some(page_count) = self
            .doc_states
            .get(&pre_doc_id)
            .map(|st| st.doc.pages().len() as usize)
        else {
            // 预熟文档已关闭（正常应经 Close 清 prewarm，这里兜底防 race）。
            self.grid_prewarm = None;
            return true;
        };
        if done {
            // 已刷齐 → 停（自然 idle；滚动重新定心推新几何时重新开启）。
            self.grid_prewarm = None;
            return true;
        }
        let scale = pre_scale.max(1.0);
        let full_px = pre_full * scale;
        let quick_px = pre_quick * scale;
        let full_bucket = grid_bucket_width(full_px);
        let quick_bucket = grid_bucket_width(quick_px);
        let (lo, hi) = geom.window;
        let (near_lo, near_hi) = geom.near;
        let center = geom.center_page.min(page_count.saturating_sub(1));
        // 额定最大页距：窗口两端到中心最远距离（`reach` 越过即双侧必已扫遍 → 刷齐）。
        let max_reach = hi.saturating_sub(center).max(center.saturating_sub(lo));

        // 锁定本 idle 片的目标文档（doc + grid_cache 为同 `DocState` 不相交字段，可并存借出）。
        let Some(st) = self.doc_states.get_mut(&pre_doc_id) else {
            self.grid_prewarm = None;
            return true;
        };
        let cache: &mut Vec<GridEntry> = &mut st.grid_cache;
        let doc: &PdfDocument<'_> = &st.doc;

        // 从当前扫描游标推进：跳过窗口外 / 已刷齐页，定位本 idle 片待渲页（至多一页）。
        // `has_full`/`has_quick` 在此页渲染前捕获（本片未渲它；两档都缺失才待渲）。
        let mut scan = (reach, dir);
        let mut pending: Option<usize> = None;
        let mut finish = false;
        let mut has_full = false;
        let mut has_quick = false;
        while pending.is_none() && !finish {
            let (r, d) = scan;
            if r > max_reach {
                finish = true;
                break;
            }
            // 候选页 = center ± r（按当前侧）；r=0 = 中心页本身。
            let cand = if r == 0 {
                center
            } else if d >= 0 {
                center.saturating_add(r)
            } else {
                center.saturating_sub(r)
            };
            // 推进扫描：处理完当前侧翻转方向；回同侧时页距 +1（下、上、下…交替外扩）。
            if d >= 0 {
                scan = (r, -1);
            } else {
                scan = (r + 1, 1);
            }
            if cand < lo || cand > hi {
                continue; // 窗口外（一侧越界；另一侧由 max_reach 覆盖继续扫）
            }
            let in_near = cand >= near_lo && cand <= near_hi;
            has_full = cache
                .iter()
                .any(|e| e.page == cand && e.bucket_px == full_bucket);
            has_quick = cache
                .iter()
                .any(|e| e.page == cand && e.bucket_px == quick_bucket);
            // 近带 → 需全清 + 低清双档；中带（window 内 beyond near）→ 仅低清。
            let need_full = in_near && !has_full;
            let need_quick = !has_quick;
            if need_full || need_quick {
                pending = Some(cand);
                break;
            }
            // 该页所需桶已齐 → 继续推进扫描。
        }

        if finish {
            // 窗口刷齐 → 自然 idle（不再整本推进）。
            self.grid_prewarm = None;
            return true;
        }
        if let Some(cand) = pending {
            let p = st.recolor;
            let gpu = crate::recolor::gpu_recolor_gate();
            let in_near = cand >= near_lo && cand <= near_hi;
            // 近带 → 全清 + 低清双档；中带 → 仅低清（与 view 风暴/idle 双档同口径：「中带仅低清」
            // 保证中带页不占全清内存。若与全清同桶（极窄退化档）第二次 render_grid 命中缓存零成本）。
            if in_near && !has_full {
                render_grid(doc, cand, full_px, p, cache, &mut self.grid_seq, gpu);
            }
            if !has_quick {
                render_grid(doc, cand, quick_px, p, cache, &mut self.grid_seq, gpu);
            }
            // 无论 render 成功与否都推进扫描：失败（页无法渲染）不卡死预熟循环。
            if let Some(pre) = self.grid_prewarm.as_mut()
                && pre.doc_id == pre_doc_id
            {
                pre.reach = scan.0;
                pre.dir = scan.1;
            }
            return true; // 回主循环查队列（真实消息到达即抢占）
        }
        // 理论不可达（while 循环要么 finish 要么定位 pending）：兜底置 idle。
        self.grid_prewarm = None;
        true
    }

    /// `RecolorRefresh` 的登记：挂到 `pending_refresh`，主循环随后按批分帧回传。**同参短路
    /// （worker 端双保险）**：与上次**已完成**的刷新参数一致时直接断开通道（不重复回传同样
    /// 内容）——view 侧同参已短路，此处防重复派发冗余。
    fn start_recolor_refresh(
        &mut self,
        doc_id: DocId,
        keys: Vec<RecolorKey>,
        tx: mpsc::Sender<RecolorEntry>,
    ) {
        let params = self.doc_states.get(&doc_id).and_then(|st| st.recolor);
        let last = self
            .doc_states
            .get(&doc_id)
            .and_then(|st| st.last_refreshed);
        if last == params {
            // 同参短路：上次已用同参数完成过刷新 → 无新内容可回传。
            drop(tx);
            return;
        }
        self.pending_refresh = Some(PendingRefresh {
            doc_id,
            keys: keys.into(),
            tx,
            params,
        });
    }

    /// 批G3-P1b：多 tab 全局预算收敛——所有文档 raw 字节总和 > [`config::pdf::RAW_CACHE_GLOBAL_BYTES`]
    /// 时，从「当前字节量 > [`config::pdf::RAW_CACHE_DOC_FLOOR_BYTES`] 且用量最大」的文档逐最久
    /// 未用条目，循环到总和回到全局内（每 doc 保底 floor，防某个 tab 被别的 tab 饿死）。
    /// D2 单值化：raw 缓存内嵌 per-doc [`DocState`]，投影成 `(&mut Vec, DocId)` 切片喂
    /// `cache` 簇纯函数（同一算法供 map 版/切片版共用）。
    fn enforce_raw_global_budget(&mut self) {
        let global = config::pdf::RAW_CACHE_GLOBAL_BYTES;
        let floor = config::pdf::RAW_CACHE_DOC_FLOOR_BYTES;
        let mut caches: Vec<(&mut Vec<RawEntry>, DocId)> = self
            .doc_states
            .iter_mut()
            .map(|(id, st)| (&mut st.raw_cache, *id))
            .collect();
        cache::enforce_raw_global_budget_slices(&mut caches, global, floor);
    }

    /// 取某文档的 per-doc 状态；缺失 → 与原 [`writeback::materialize_stores`] 缺失时的同文案
    /// Err（多条写回/页操作消息在文档不存在时统一经本函数首报「文档不存在」）。
    fn doc_state_mut(&mut self, doc_id: DocId) -> anyhow::Result<&mut DocState<'a>> {
        self.doc_states
            .get_mut(&doc_id)
            .ok_or_else(|| anyhow!("文档 {doc_id} 不存在（无法物化 stores）"))
    }

    /// `Close`：per-doc 状态**单值化一次 remove**——原 15 处手工清理（docs/stores/recolor/
    /// recolor_epoch/navigate_gen/zoom_epoch_mirror/grid_gen_mirror/grid_storm_window_mirror/
    /// last_refreshed/raw_cache/grid_cache）全部收进 [`DocState`]；新增状态若漏列会自动随 remove
    /// 一起释放（杜绝残留键：DocId 单调不复用 → 无界增长 + 复用误伤）。另需：先释放活跃页缓存
    /// 句柄（FPDF_ClosePage 先于 FPDF_CloseDocument，防悬空句柄 UAF）、清该文档页文本缓存条目
    /// （跨文档共享 LRU）、停掉持该文档的预熟/在途重着色刷新（对角态）。
    fn close_doc(&mut self, doc_id: DocId) {
        // 问题 A：先释放活跃页缓存句柄（FPDF_ClosePage）再 drop 关文档（FPDF_CloseDocument），
        // 防「文档已关、缓存页句柄悬空」的 UAF。
        self.active_page.clear_doc(doc_id);
        self.doc_states.remove(&doc_id);
        // worker 侧页文本缓存跨文档共享：随文档清该 doc 条目（原 `page_text_cache.clear_doc`）。
        self.page_text_cache.clear_doc(doc_id);
        // 预熟随文档关闭一并停（防 doc_id 复用残留旧预熟游标）。
        if self
            .grid_prewarm
            .as_ref()
            .is_some_and(|p| p.doc_id == doc_id)
        {
            self.grid_prewarm = None;
        }
        // 关闭本应在途的重着色刷新（残留分帧状态会在空 raw 上空转）。
        if self
            .pending_refresh
            .as_ref()
            .is_some_and(|pr| pr.doc_id == doc_id)
        {
            self.pending_refresh = None;
        }
    }
}

/// 把工作消息按优先级类分桶（render > mid > thumb > rest > grid），桶内保持到达顺序（FIFO）。
/// 分桶后各桶互不交错：Render/Mid/Thumb/rest 的严格类优先级 + 同类 FIFO 与原「单队 +
/// position/remove 扫描」的调度语义一致，只是每轮取舍从 O(n) 扫描降为 O(1) 取桶头；
/// **Grid（网格缩略图）为新增的最低背景信道**（在 rest 之下，仅当 render/mid/thumb/rest
/// 均空时才被出队，见 run 循环 3.5）——rest 类（Open/Close/Text/Search/写回）的调度
/// 语义不因 Grid 而改变、恒先于网格卡执行。
/// `(n_gen, msg)` = L2.2 通道包装（view 发送时打戳 enqueue-n_gen；出队时 render 类按世代 drop）。
fn enqueue_msg(
    (n_gen, z_gen, msg): (u64, u64, WorkerMsg),
    render_q: &mut VecDeque<(u64, u64, WorkerMsg)>,
    mid_q: &mut VecDeque<(u64, u64, WorkerMsg)>,
    thumb_q: &mut VecDeque<(u64, u64, WorkerMsg)>,
    grid_q: &mut VecDeque<(u64, u64, WorkerMsg)>,
    rest_q: &mut VecDeque<(u64, u64, WorkerMsg)>,
) {
    match msg {
        WorkerMsg::Render(..) | WorkerMsg::RenderTile(..) | WorkerMsg::RenderPreview(..) => {
            render_q.push_back((n_gen, z_gen, msg))
        }
        WorkerMsg::Mid(..) => mid_q.push_back((n_gen, z_gen, msg)),
        WorkerMsg::Thumb(..) => thumb_q.push_back((n_gen, z_gen, msg)),
        // Grid 网格缩略图是**背景信道**：独立桶（优先级 ≤ Thumb），只在更高优先桶空时出队。
        WorkerMsg::Grid(..) => grid_q.push_back((n_gen, z_gen, msg)),
        _ => rest_q.push_back((n_gen, z_gen, msg)),
    }
}

/// 取 pdfium 最近一次错误码的简短描述（诊断用）。
fn fpdf_last_error(bindings: &dyn PdfiumLibraryBindings) -> String {
    let code = unsafe { bindings.FPDF_GetLastError() };
    match code {
        0 => "未知".into(),
        v => format!("0x{v:x}"),
    }
}

/// 全局自增文档 ID（进程级原子）。
fn next_doc_id() -> DocId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 取文档每页尺寸（结构解析，快）：优先 `FPDF_GetPageSizeByIndexF`（页树 MediaBox，
/// **不加载页对象**，免去逐页 Resources/字体解析，实测 87 页 284ms → ~5ms）；个别 PDF
/// 该 API 失败时回退逐页加载量尺寸。`Open` / `OpenPath` 两分支共用（逐字节同口径）。
fn doc_page_dims(doc: &PdfDocument<'_>) -> PageDims {
    match doc.pages().page_sizes() {
        Ok(sizes) => sizes
            .into_iter()
            .map(|r| (r.width().value, r.height().value))
            .collect(),
        Err(_) => doc
            .pages()
            .iter()
            .map(|p| (p.width().value, p.height().value))
            .collect(),
    }
}

/// 测试专用强制回退门（`VUICK_PDF_FORCE_BYTE_OPEN=1`）：让 [`WorkerMsg::OpenPath`] 恒
/// Err → 驱动 `open_from_path_fallback` 的「路径失败 → 字节回退仍可用」判别式。每次读取
///（不缓存）：测试在持 pdfium 锁时设置后再清除，保证判别式真实命中（K173 防假绿）。
fn force_byte_open_for_test() -> bool {
    std::env::var_os("VUICK_PDF_FORCE_BYTE_OPEN").is_some_and(|v| v == "1" || v == "true")
}

#[cfg(test)]
mod tests;
