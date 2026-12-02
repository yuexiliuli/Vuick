//! PDF 阅读器子模块：文档打开 / 加载装配 / 状态访问器 / 阅读导航 / 分页几何 / 每帧装配入口。
//! 纯搬移自 `view/open.rs`（K205 拆分），逻辑逐字不变。子模块按职责拆到 `open/` 下：
//! - [`zoom`]：阅读缩放锚点；[`grid`]：网格总览/多选/拖拽；[`recolor`]：重着色/背景；
//! - [`annot`]：待保存注释模型；[`release`]：资源释放。
//! 本模块保留打开/加载核心、状态访问器、阅读导航、分页几何与自由辅助函数。

use super::*;
// 包5 I2：`spawn_open` 泛型打开 Future 尾样板的 trait / 返回类型（与 ops.rs 共享尾样板）。
use gpui::Task;
use std::future::Future;

mod annot;
mod grid;
mod recolor;
mod release;
mod zoom;

/// 两路径是否指向**同一文件**（P1 数据丢失防护用）：先各自 `canonicalize` 对拍（把盘上
/// 已存在文件归一化成绝对路径，`.`/`..`、大小写、分隔符差异都能消除）；`out` 目标尚未
/// 创建时 `canonicalize` 失败 → 退化回字面路径相等比较（防漏纯拼写同路径）。
fn same_file_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// 提取输出路径的**同步可写性预检**：原子写盘先在同目录建临时文件（`save_raw_doc_to_file`
/// → `File::create(tmp)`，`tmp = 父目录.join(..)`），故父目录缺失 / 目标是现有目录必然
/// 失败——在菜单决策点（异步提取发起前）即置错，杜绝「成功 toast 恒假 + 失败双 toast」。
/// 空父路径（裸文件名）回退系统临时目录，放行。返回 `Some(错误文案)` = 注定失败。
/// wave8 评审 P1：目标 == 当前打开的文档路径也要拒——导出/拆分原子写盘会把盘上源文件
/// **覆盖成子集**（内存镜像不变、dirty 不置），原文件丢失且无撤销保护。
pub(crate) fn extract_target_precheck(cur_path: &Path, out: &Path) -> Option<String> {
    if same_file_path(cur_path, out) {
        return Some(format!(
            "无法导出/拆分到 {}：不能覆盖当前打开的文档",
            out.display()
        ));
    }
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Some(format!(
            "无法提取到 {}：目标目录不存在（{}）",
            out.display(),
            parent.display()
        ));
    }
    if out.is_dir() {
        return Some(format!("无法提取到 {}：目标路径是现有目录", out.display()));
    }
    None
}

/// 合并源的**读端有界读盘**（wave8 评审 R7/P2-A2：把「元数据预检 + 整档读盘」从 pdfium
/// worker 线程挪到 view 侧后台线程，worker 只收字节消息——绝不让合并源读盘阻塞全局
/// pdfium 渲染/页操作队列）：
/// 1. **元数据预检**：`len > PDF_MERGE_MAX_SRC_BYTES` → 快拒（零分配）；
/// 2. **真边界读**：`Read::take(上限 + 1)` 兜住「元数据之后文件被外部追加」的 TOCTOU，
///    读满即判超限 Err——是 check-then-read 的真边界、非 `metadata` 一次 check-then-use。
///
/// 返回 `Err` 时绝无字节进 worker。超限/读失败统走 `last_modify_error` 既有错误面。
pub(crate) fn read_merge_source_bounded(path: &Path) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let meta = std::fs::metadata(path)
        .map_err(|e| anyhow::Error::msg(format!("无法读取合并源 {}：{e}", path.display())))?;
    if meta.len() > PDF_MERGE_MAX_SRC_BYTES {
        return Err(anyhow::Error::msg(format!(
            "合并源过大（{} 字节，上限 {}）：{}",
            meta.len(),
            PDF_MERGE_MAX_SRC_BYTES,
            path.display()
        )));
    }
    let mut file = std::fs::File::open(path)
        .map_err(|e| anyhow::Error::msg(format!("无法读取合并源 {}：{e}", path.display())))?;
    // 有界读：最多读 `上限 + 1` 字节（再多也截断返回），读满判超限——超大源不会一次性
    // 整档进内存（未满上限的正常源自然读到 EOF 得完整内容）。
    let mut buf = Vec::new();
    file.by_ref()
        .take(PDF_MERGE_MAX_SRC_BYTES + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > PDF_MERGE_MAX_SRC_BYTES {
        return Err(anyhow::Error::msg(format!(
            "合并源过大（实际读取 {} 字节，上限 {}）：{}",
            buf.len(),
            PDF_MERGE_MAX_SRC_BYTES,
            path.display()
        )));
    }
    Ok(buf)
}

/// 撤销栈「整档快照」条目预算（wave8 评审 R6）：连续页面操作在撤销栈里各持一份整档
/// `Vec<u8>` 镜像（内存 ~ 全档大小），无界增长会随操作数线性吃内存（N 次操作 = N × 档大
/// 小）。预算 = 最多保留 [`UNDO_MAX_MEM_ENTRIES`] 条 `RestoreMemory`，超出淘汰最旧一条
/// （`RemoveAnnot`/`AddAnnotBack` 注释逆操作大小恒定、不含整档镜像，不受此限）。
/// 推导：32 条对正常文档（<50MB）≈ 1.6GB 最坏上限、可回滚最近一轮批量操作；512MB 巨型
/// 档 × 32 = 16GB 理论最坏，仍比「无界随操作数增长」可控（save/另存时 `undo_stack.clear()`
/// 既有语义会整栈清空）。
const UNDO_MAX_MEM_ENTRIES: usize = 32;

/// 撤销栈预算裁剪（**纯逻辑，便于单测**，所有 `RestoreMemory` 入栈点唯一入口的底层）：
/// `RestoreMemory` 条目数 > [`UNDO_MAX_MEM_ENTRIES`] → 从最前**循环**淘汰最旧一条
/// RestoreMemory（其余类型条目保留原位置），直到条目数 ≤ 预算——幂等归位（生产按每次
/// push 调用，一次至多淘汰 1 条；测试可一次灌入多条目后单次归位）。保证栈内整档快照恒
/// ≤ 预算。
pub(crate) fn enforce_undo_mem_budget(stack: &mut VecDeque<UndoEntry>) {
    loop {
        let mem_count = stack
            .iter()
            .filter(|e| matches!(e, UndoEntry::RestoreMemory { .. }))
            .count();
        if mem_count <= UNDO_MAX_MEM_ENTRIES {
            break;
        }
        if let Some(pos) = stack
            .iter()
            .position(|e| matches!(e, UndoEntry::RestoreMemory { .. }))
        {
            stack.remove(pos);
        } else {
            break;
        }
    }
}

impl PdfViewer {
    /// 创建阅读器并异步加载 `path`（读文件 + 解析 + 量页在后台，UI 不阻塞）。
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            path,
            worker: None,
            doc_id: 0,
            dims: Vec::new(),
            dims_hash: super::dims_fnv_hash(&[]),
            grid_dims_hash: super::dims_fnv_hash(&[]),
            page_layout_dims: Vec::new(),
            pending_rotation: None,
            page_tops: Vec::new(),
            total_height: 0.0,
            slots: Vec::new(),
            pending_thumb: HashMap::new(),
            pending_mid: HashMap::new(),
            mid_lru: VecDeque::new(),
            pending_tiles: HashMap::new(),
            pending_cover: HashMap::new(),
            pending_prefetch_cover: HashMap::new(),
            obs: ObsCounters::new(),
            pending_recolor: None,
            tile_bytes: 0,
            tile_budget_state: None,
            budget_geom_cache: None,
            degrade_frames: HashMap::new(),
            degraded: HashSet::new(),
            tile_budget_cap_override: None,
            tile_pump_running: false,
            last_scroll_y: 0.0,
            scroll_dir: 0,
            scroll_velocity: 0.0,
            prev_fast: false,
            speed_state: SpeedState::Idle,
            nav_gen: 0, // L1/L2：导航世代（view 唯一真源，worker 经 Navigate 镜像）
            jump_armed: false,
            jump_target: None,
            last_center_page: None,
            stop_small_frames: 0,
            zoom_armed: false,
            settle_tile_burst: false,
            zoom_idle_frames: 0,
            zoom_epoch: 0,
            scroll: ScrollHandle::new(),
            x_zoom_offset: 0.0,
            last_mouse_focus: None,
            last_ui_scroll: (0.0, 0.0),
            state: ui::AsyncState::loading(),
            bg: None,
            recolor: None,
            recolor_epoch: 0,                // W1：随 set_recolor 实际变更 +1
            cover_failures: HashMap::new(),  // W2
            cover_blacklist: HashSet::new(), // W2
            gpu_recolor: crate::recolor::gpu_recolor_gate(),
            pending_drops: Vec::new(),
            outlines: Vec::new(),
            // 焦点句柄须由 Context 创建（gpui 内部注册），同 markdown 预览
            focus_handle: cx.focus_handle(),
            text_pages: HashMap::new(),
            text_lru: VecDeque::new(),
            pending_text: HashMap::new(),
            image_pages: HashMap::new(),
            image_lru: VecDeque::new(),
            pending_images: HashMap::new(),
            selected_image: None,
            sel_anchor: None,
            sel_active: None,
            selecting: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_truncated: false,
            search_active: 0,
            search_pending: None,
            search_pending_seq: 0,
            search_seq: 0,
            zoom: 1.0,
            base_w: PAGE_WIDTH,
            doc_min_ar: 1.0,
            scale_factor: 1.0,
            window_sig: None,
            window_settled: false,
            reload_anchor: None,
            restore_anchor: None,
            restore_pending: None,
            last_modify_error: None,
            last_extract_success: None,
            sel_card: None,
            pending_annots: Vec::new(),
            undo_stack: VecDeque::new(),
            pending_page_ops: 0,
            next_annot_id: 0,
            focused_annot: None,
            panning: false,
            pan_origin: gpui::point(px(0.), px(0.)),
            pan_offset0: gpui::point(px(0.), px(0.)),
            // ---- 网格视图（Grid）状态（wave3）：见 view.rs 结构字段注释 ----
            grid_mode: false,
            page_mode: PageMode::Continuous,
            facing_anchor_col: 0,
            grid_zoom: 1.0,
            last_grid_viewport_w: 0.0,
            grid_scroll: ScrollHandle::new(),
            grid_thumbs: HashMap::new(),
            pending_grid: HashMap::new(),
            grid_storm: false,
            grid_storm_idle_frames: 0,
            grid_scroll_dir: 0,
            grid_storm_last_center: None,
            grid_gen: 0,
            grid_bytes: 0,
            grid_prewarm_pushed: None,
            // B2a：`grid_thumb_latched` 已整格退役（凡有图即上屏，见 `view.rs` 退役注）。
            // 进入网格「以当前阅读页为焦点」（本线 A）：初值 None = 新开无待定位目标。
            grid_pending_entry_page: None,
            // 进入网格时的阅读锚（K177）：磁盘新开 = 全新会话，无入场锚。
            grid_entry_reading: None,
            // S2 网格旋转动画：无待启动标记、无动画会话（磁盘新开 = 全新会话）。
            grid_rotate_pending: None,
            grid_rotate_anim: None,
            // 模式切换轻过渡覆盖层：初始无会话（新开无切换）。
            switch_overlay: None,
            // wave5 网格多选：进入/退出网格时清空，见 `set_grid_mode`
            grid_selected: HashSet::new(),
            grid_anchor: None,
            // wave6 网格拖拽重组：无拖拽（残留安全默认），布局快照空（尚未渲染）
            grid_press: None,
            grid_drag: None,
            grid_layout_cell: std::cell::RefCell::new(None),
            grid_layout_cache: std::cell::RefCell::new(None),
            paged_layout_cell: std::cell::RefCell::new(None),
            paged_fingerprint: None,
            grid_hold_on_reload: false,
        };
        this.start_load(cx);
        this
    }
    /// 后台打开**公共尾样板**（磁盘新开 [`Self::start_load`] 与待保存模型
    /// [`PdfViewer::open_from_bytes`] 共用，包5 I2 收敛）：接收调用方**已构造好的打开
    /// Future**（差异——路径直开 vs 字节打开——由调用方在 Future 里手工编织），在
    /// `background_executor` 运行后统一落地：Ok → `apply_loaded` + 异步 outline 送达；
    /// 弱实体已释放（关标签页 / 丢弃视图）→ `worker.close(doc_id)`（H1 防泄漏：worker 无
    /// Drop 钩子，文档表残留只能靠显式 Close 消息回收——否则每次加载中关 tab 泄漏整份
    /// pdfium 句柄 + 字节附件）；Err → `set_error + refresh + notify`。`open_from_bytes`
    /// 的 Err 分支额外清 `pending_rotation`（旋转→重开失败→同页数成功重载防残留标记），
    /// 经 `clear_pending_rotation_on_err` 参数化保留差异（逐字对齐两调用点现状）。
    /// ⚠️ 调用方必须 `.detach()`（K37）：不 detach 句柄在 drop 即取消，打开静默不执行。
    pub(crate) fn spawn_open(
        &mut self,
        open: impl Future<Output = Result<(PdfWorker, DocId, Vec<(f32, f32)>), String>> + Send + 'static,
        clear_pending_rotation_on_err: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { open.await })
                .await;
            match result {
                Ok((worker, doc_id, dims)) => {
                    // 打开成功：worker 侧此刻已登记 `doc_id`（`docs`/`stores` 插表）。若实体在
                    // 加载中已被释放（关标签页 / 丢弃视图），`weak.update` 返回 Err → 无人落地
                    // `apply_loaded` → 也无人 close → 每次加载中关 tab 泄漏整份 pdfium 句柄 +
                    // 字节附件（`PdfWorker` 无 Drop 钩子，泄漏只能靠显式 Close 消息回收，H1）。
                    // 失败分支补上 close，防 worker 文档表残留。
                    if weak
                        .update(cx, |this, cx| {
                            // outline 不随 Open 同步返回：先装 dims（首帧可用）；目录由后台
                            // 异步提取送达后填入 + notify（批G2-B）。
                            this.apply_loaded(worker.clone(), doc_id, dims, Vec::new(), cx);
                            this.spawn_outline_fetch(worker.clone(), doc_id, cx);
                        })
                        .is_err()
                    {
                        worker.close(doc_id);
                    }
                }
                Err(e) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.state.set_error(e);
                        if clear_pending_rotation_on_err {
                            // IM3：打开失败分支清 `pending_rotation`（`rotate_pages` Ok 置位后
                            // 本链不经过 `apply_loaded` 的 `take` 消费）——极端「旋转→重开字节
                            // 失败→后续同页数成功重载」会被残留标记误判为旋转（stale 哨兵 +
                            // 动画误启动）。
                            this.pending_rotation = None;
                        }
                        cx.refresh_windows();
                        cx.notify();
                    });
                }
            }
        })
    }
    /// 后台加载：读文件 + 经单例 pdfium 工作线程解析 + 量页，完成后在主线程铺页槽。
    /// 批G2-P1a/B：优先**路径直开**（超大文件免整档入读内存）；书签目录不再随 Open 同步
    /// 返回（首帧不被 TOC 重文档拖后），由 [`Self::spawn_outline_fetch`] 后台异步送达填入。
    pub(crate) fn start_load(&mut self, cx: &mut Context<Self>) {
        // S1：磁盘新开 = 全新文档会话——网格稳定纵横比锚清空（`apply_loaded` 按当前
        // dims 重装）、旋转待确认标记复位（防残留旧标记干扰本档 assemble 判别；旋转
        // 标记只由 `rotate_pages` Ok 在 `open_from_bytes` 路径消费）。
        self.page_layout_dims.clear();
        // 评审 NIT（包1 收口）：本行是 [`PdfViewer::grid_dims_hash`] 的**第三（瞬态）写点**——
        // 磁盘新开把稳定纵横比锚清空（`apply_loaded` 按当前 dims 重装，见其对 `grid_dims_hash`
        // 的维护），新开档旋转态下「锚(空)≠dims」的窗口期里缓存布局仍**帧内自洽**（指纹的
        // dims 哈希字段此刻与 grid_layout_dims() 的回退 dims 同源，不入脏），`apply_loaded`
        // 落定即重同步——故此处无需手动改写 `grid_dims_hash`，仅史注明写点全貌（dims /
        // page_layout_dims 之后，第三个）。
        self.pending_rotation = None;
        // S2：磁盘新开 = 全新会话 → 旋转动画一并清（旧文档旋转动画不跨新档）。
        self.clear_grid_rotate_anim();
        let path = self.path.clone();
        // 后台尾样板收敛进 [`Self::spawn_open`]（与待保存模型 `open_from_bytes` 共用 H1
        // 防泄漏 + 统一落地尾；差异——路径直开 vs 字节打开——在构造的 open Future 里保留，
        // Err 分支差异经 `clear_pending_rotation_on_err` 参数化）。
        self.spawn_open(
            async move {
                // 路径直开（中文路径安全：path 不经 UTF-8 C 串，File::open 走平台宽字符）；
                // 失败自动回退既有字节整读打开（永不回归旧路径）。
                let (worker, doc_id, dims) = PdfWorker::open_from_path_fallback(&path)
                    .map_err(|e| format!("无法启动 pdfium：{e}"))?;
                Ok::<_, String>((worker, doc_id, dims))
            },
            // 磁盘新开 Err 分支**不**清 `pending_rotation`（上方 S1 已复位）——差异保留原样。
            false,
            cx,
        )
        .detach();
    }
    /// 批G2-B：后台异步提取书签目录并填入 `self.outlines`（打开返回时 outline 未阻塞）。
    /// 完成送达后 `notify`：侧边栏目录经 [`Self::outlines`] 读取、`notify` 触发重渲染
    /// （gpui 实体读依赖），TOC/大纲填充后 UI 自动刷新不丢。实体已在加载中被释放 →
    /// 结果丢弃（worker 文档由既有 Close 纪律回收）。
    pub(crate) fn spawn_outline_fetch(
        &self,
        worker: PdfWorker,
        doc_id: DocId,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |weak, cx| {
            // 阻塞 recv 移到后台执行器：千级书签目录由 worker 线程算出，但 `recv()` 若留在
            // 前台 `cx.spawn` 会霸占主线程（同步阻塞整个事件循环）。放进 `background_executor`
            // 后主线程仅 `.await` 让出，完成再 hop 回前台 `weak.update` 落地——参照 K167 /
            // file_tree_ops 的「background spawn → 回主线程落地」范式。
            let outlines = cx
                .background_executor()
                .spawn(async move { worker.request_outlines(doc_id).recv().unwrap_or_default() })
                .await;
            let _ = weak.update(cx, |this, cx| {
                // doc_id 守卫：仅当实体仍是同一文档（加载/重载未切走 doc_id）才写入——防
                // 「同实体重载」后旧文档迟到的 async outline 盖掉新文档目录；notify 也随之
                // 只在新值真实落地时发出。
                if this.doc_id == doc_id {
                    this.outlines = outlines;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// 打开成功后的统一装配（`start_load` 磁盘打开与待保存模型 `open_from_bytes`
    /// 内存打开共用）：铺页槽、旧位图转 pending_drops、恢复重载锚点、刷新窗口。
    pub(crate) fn apply_loaded(
        &mut self,
        worker: PdfWorker,
        doc_id: DocId,
        dims: Vec<(f32, f32)>,
        outlines: Vec<PdfOutlineEntry>,
        cx: &mut Context<Self>,
    ) {
        // 文档重载（页数/页面身份变化）先清进行中的切换轻过渡覆盖层（其图来自将被 drain 的
        // 槽位 Arc，随下方旧位图转 pending_drops 下线；以防覆盖层画到已 drop 的纹理）。
        self.switch_overlay = None;
        // S1：稳定纵横比锚与旋转判别前置——`pending_rotation` 在 `rotate_pages` Ok 分支
        // 置位、此处消费（`take`）；`prev_len` 在 `dims` 被替换前定格（旋转不改页数则
        // 新 len == prev_len）。
        let prev_len = self.dims.len();
        let rot = self.pending_rotation.take();
        self.worker = Some(worker);
        self.doc_id = doc_id;
        self.dims = dims;
        // `dims` 变更一次性重算 FNV 哈希（`PagedFingerprint` 的 `dims_hash` 失效源）——
        // 此后 `ensure_window` 每帧指纹比对直接读字段，不再对全量 dims 重哈希（O(N) → O(1)）。
        self.dims_hash = super::dims_fnv_hash(&self.dims);
        // S1 网格稳定纵横比锚：旋转 reload（rot 置位且页数不变）**保留**锚（旋转不改格的
        // 纵横比/行高/总高）；结构性 / 磁盘新开把锚刷新为当前 dims（阅读/文件流仍用旋转
        // 后 `dims` 显示尺寸，仅网格布局走锚）。
        let rot_is_rotation = rot.is_some() && self.dims.len() == prev_len;
        if !rot_is_rotation {
            self.page_layout_dims = self.dims.clone();
            // 网格布局指纹的 dims 哈希维护（包1 1a）：稳定锚刷为当前 dims → 现态
            // `grid_layout_dims()` == dims → 网格 dims 哈希 = `dims_hash`（一次算好，
            // `GridFingerprint::of` 命中判断只 O(1) 读，不再每帧全页重哈希）。
            self.grid_dims_hash = self.dims_hash;
        }
        // 旋转 reload：稳定锚保留（网格格/行高/总高不变）→ `grid_layout_dims()` 不变 →
        // 网格 dims 哈希不改写（上面的分支不落入）。
        // 缓存全文档最小纵横比（contain-fit 用；读缓存字段，勿每帧 O(n) 全扫 dims）。
        self.doc_min_ar = min_ar(&self.dims);
        self.outlines = outlines;
        // 重着色补推：打开/重载时 worker 在 set_recolor 时刻可能尚未就绪，这里在 worker
        // 就位后**总是**把本阅读器的重着色状态按**本文档**推给它（worker 侧按 DocId 键控，
        // 多窗口/多标签各自独立）——保证新文档/重载后的栅格化与 view 状态一致（含 None
        // 复位：防某文档的全局重着色泄漏到其它文档）。**携带 view 世代**：接线前的多次
        // set_recolor 折叠成这一次补推，worker 靠消息里的最终世代对齐（评审 BLOCK）。
        if let Some(w) = self.worker.as_ref() {
            w.set_recolor(self.doc_id, self.recolor, self.recolor_epoch);
        }
        // 阅读进度恢复锚消费（P2：zoom 重置为 1 = fit-width 适配宽基准，只恢复位置——见
        // `apply_restore_anchor`）。真实 scroll 施加延到首个 ensure_window（base_w refit 后）。
        self.apply_restore_anchor();
        let (tops, total) = compute_layout(&self.dims, self.page_width());
        self.page_tops = tops;
        self.total_height = total;
        // 替换槽位前，旧槽的 GPU 位图（封面/缩略/中清/瓦片）先转入 pending_drops，
        // 由下一帧 ensure_window 逐个 cx.drop_image 下线（仅丢 Arc 不 drop_image
        // 会累积显存提交，K14；写回重载路径此前漏此步 → 每次修改泄漏整页显存）。
        // 包4 4e：整槽纹理驱逐收敛进 `drain_slot_images`（防未来新增纹理字段漏收，K14）。
        let mut old_images: Vec<std::sync::Arc<gpui::RenderImage>> = Vec::new();
        for mut slot in self.slots.drain(..) {
            crate::pdf::view::drain_slot_images(&mut slot, &mut old_images);
        }
        self.pending_drops.extend(old_images);
        self.slots = vec![Slot::default(); self.dims.len()];
        // S1 网格资源按「旋转 vs 结构性」分派：
        // - **旋转 reload**：**不**复位 `grid_mode`、**不** `clear_grid_resources`——旧
        //   `grid_thumbs` 全量保留作桥（新栅格异步逐格替换，杜绝整屏占位白闪）。只在途
        //   请求作废（旧 worker 在途结果属旋转前几何/旋转内容，作废）；选中仍清（旋转清
        //   选中 = 既有语义，`grid_selected.clear()` 在下方保留）。
        // - **非旋转**（磁盘打开/结构性重载）：既有全清——旧 doc 尺寸已不适用，卡图与
        //   行带全作废。
        if rot_is_rotation {
            self.pending_grid.clear();
        } else {
            self.grid_mode = false;
            self.clear_grid_resources();
            // 2026-12-02（K177）：结构重载清网格入场阅读锚。例外：**网格保持 reload**
            //（`grid_hold_on_reload` 保持网格：网格内删/拆/合/重排，anchor 一律 None——
            // 阅读 scroll **未重锚**，仍是进入网格时的几何）→ **保留**锚：若清空，网格态
            // `reading_progress`/`current_page` 落回连续分支，Facing 几何 scroll 会被误读成
            // 远小页码（跳页根因重演）；锚的 `min(len-1)` 短路已兜底缩页越界。旋转 reload
            //（True 分支）阅读 scroll 亦未重锚 → 保留锚。仅真正离开网格的重载（阅读模式
            // 操作经 `reload_anchor` 把 scroll 重锚成连续几何）才清。
            if !self.grid_hold_on_reload {
                self.grid_entry_reading = None;
            }
        }
        // S1 旋转 reload：把被转页的旧桥图标标 stale（`bucket=0` 哨兵——真实桶 ≥
        // GRID_BUCKET_PX=32，0 使 `schedule_grid_thumbs` idle 段 B 的 `bucket != full_bucket`
        // 判定成立 → 视作「桥 → 重派全清替换」）；无旧图的页不动（走占位从一开始）。
        // S2：同一分支登记旋转动画**待启动标记**（`apply_loaded` 无 window 句柄，实际起
        // 动画延迟到首个 `ensure_window_grid` 帧——`grid_rotate_pending` 消费清空）。
        if rot_is_rotation && let Some((targets, quarter)) = &rot {
            for &p in targets {
                if let Some(t) = self.grid_thumbs.get_mut(&p) {
                    t.bucket = 0;
                }
            }
            self.grid_rotate_pending = Some((targets.clone(), *quarter));
        }
        // wave5：页数已变 → 选中集/锚点按新页码集合作废（选中集是页码下标语义）。
        self.grid_selected.clear();
        self.grid_anchor = None;
        // wave6：拖拽态随文档作废；拖拽重排后的 reload 保持网格模式（见
        // `grid_hold_on_reload` 字段注释——拖拽重组应在网格内继续，不丢回单列）。
        self.grid_drag = None;
        self.grid_press = None;
        if self.grid_hold_on_reload {
            self.grid_hold_on_reload = false;
            self.grid_mode = true;
        }
        self.state.loading = false;
        // 重载锚点：恢复滚动到目标页（越界夹取到末页；None 保持首帧原位）
        if let Some(anchor) = self.reload_anchor.take() {
            let p = anchor.min(self.dims.len().saturating_sub(1));
            if let Some(top) = self.page_tops.get(p).copied() {
                self.scroll.set_offset(gpui::point(px(0.), px(-top)));
            }
        }
        if timing_view() {
            eprintln!(
                "[{:.1}ms] [VIEW-OPEN-DONE] pages={} tops0={:.1} total={:.1}",
                crate::pdf::timing_ms(),
                self.dims.len(),
                self.page_tops.first().copied().unwrap_or(0.0),
                self.total_height,
            );
        }
        // 关键：`refresh_windows()` 无条件要求重绘（不依赖实体被窗口 tracking）。
        // 仅 `notify()` 在实体未注册 window invalidator 时是空操作 → 首帧后
        // 永远不会再跑 `ensure_window` → 瓦片/封面从未被调度（“CPU 低、不变化”）。
        cx.refresh_windows();
        cx.notify();
    }
    /// 滚动到指定页（目录跳转）。页码越界时忽略。
    ///
    /// 分页页拍（Facing，R6）：目标页所在行 = `page / cols`，让该行**行顶对齐视口顶**
    /// （`offset = −row_top[r]×zoom`）；连续 = 既有 `page_tops[page]` 顶对齐。分页快照缺失
    /// （模式刚切、布局未装配）→ 回退连续口径（页列对齐，保证目录跳转永不落空）。
    pub fn scroll_to_page(&mut self, page_index: usize) {
        if page_index >= self.dims.len() {
            return;
        }
        // A4：目录/导航/双击跳页撤销切换期轻过渡覆盖层（交互即取消；跳页立即重排）。
        self.cancel_switch_overlay();
        // 跳页 = 确定性锚事件：复位非溢出水平偏移/沟槽兜底锚（回中，见复位规则）。
        self.reset_x_zoom();
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.rows > 0
        {
            // 目录/导航跳页 = 确定性锚事件：把 sticky 列钉到所跳之页所在的列
            // （`page % cols`），供 `reading_progress` 分页分支按同列解析「真正
            // 当前页」——右/奇页跳页不丢列（K177：`col = page % cols`，row_page_start
            // = r×cols 同源）。
            if layout.cols > 0 {
                self.facing_anchor_col = page_index % layout.cols;
            }
            // D3 簇 1 单源：行 = `page_row_of`；目标行顶显示像素 = `frac_to_offset(…, frac=0)`。
            let r = crate::pdf::layout::page_row_of(layout, page_index);
            let zoom = self.zoom.max(0.01);
            let mag = crate::pdf::layout::frac_to_offset(layout.row_top[r], 0.0, 0.0, zoom)
                .clamp(0.0, self.paged_max_scroll());
            self.scroll.set_offset(gpui::point(px(0.), px(-mag)));
            return;
        }
        let top = self.page_tops.get(page_index).copied().unwrap_or(0.0);
        self.scroll.set_offset(gpui::point(px(0.), px(-top)));
    }
    /// 滚动到指定页并**垂直居中**（状态栏页码输入框跳页用，A3）。页码越界时忽略。
    ///
    /// 与 [`Self::scroll_to_page`]（顶对齐）同结构，仅把「页顶对齐视口顶」换成「目标页
    /// **垂直居中**」：
    /// - 连续：`scroll_y = page_tops[page] − (视口高 − 该页显示高)/2`，clamp 进
    ///   `[0, total_height]`（页显示高 == 视口高时才恒等退化为顶对齐；页显示高 > 视口时
    ///   页顶位在视口顶上方「下滚进页居中」，页显示高 < 视口其上钳 0。clamp 为粗钳，
    ///   gpui 布局再按真实量程 content−viewport 回夹，末页贴底不减居中语义）。
    /// - 分页（Facing）：`scroll_y = row_top[r]×zoom − (视口高 − cell_h[page]×zoom)/2`，
    ///   clamp `paged_max_scroll()`；沿用 `reset_x_zoom` + `facing_anchor_col` 确定性锚事件
    ///   （与 `scroll_to_page` 同源 —— `facing_anchor_col` 把 sticky 列钉到所跳之页所在列，
    ///   供 `reading_progress` 分页分支还原「真正当前页」）。
    pub fn scroll_to_page_centered(&mut self, page_index: usize) {
        if page_index >= self.dims.len() {
            return;
        }
        // 跳页 = 确定性锚事件：复位非溢出水平偏移/沟槽兜底锚（回中，同 scroll_to_page）。
        self.reset_x_zoom();
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.rows > 0
        {
            if layout.cols > 0 {
                self.facing_anchor_col = page_index % layout.cols;
            }
            // 演算（K177）：视口高 = scroll.bounds().size.height（显示 px，同 reading_progress
            // 分页分支的 vh 源）。目标内容顶 = 行顶×zoom −（视口高 − 该页显示高 cell_h[page]×zoom）/2
            // —— cell_h 按页索引（每页自身高，行内两页不等高时以目标页自身高居中，与该页
            // reading_progress 的 frac 同分母语义）。行 = `page_row_of`（D3 簇 1 单源）、
            // 行顶 = `frac_to_offset(row_top, cell_h, frac=0)`。clamp 进分页纵向量程。
            let zoom = self.zoom.max(0.01);
            let vh = f32::from(self.scroll.bounds().size.height);
            let r = crate::pdf::layout::page_row_of(layout, page_index);
            let cell_h = layout.cell_h.get(page_index).copied().unwrap_or(0.0);
            let row_top_z =
                crate::pdf::layout::frac_to_offset(layout.row_top[r], cell_h, 0.0, zoom);
            let cell_h_z = cell_h * zoom;
            let mag = (row_top_z - (vh - cell_h_z) / 2.0).clamp(0.0, self.paged_max_scroll());
            self.scroll.set_offset(gpui::point(px(0.), px(-mag)));
            return;
        }
        // 连续：页上缘 −（视口高 − 该页显示高）/2，clamp 进 [0, total_height]。
        let top = self.page_tops.get(page_index).copied().unwrap_or(0.0);
        let disp_h = self
            .dims
            .get(page_index)
            .copied()
            .map_or(0.0, |d| display_height(d, self.page_width()));
        let vh = f32::from(self.scroll.bounds().size.height);
        let mag = (top - (vh - disp_h) / 2.0).clamp(0.0, self.total_height.max(0.0));
        self.scroll.set_offset(gpui::point(px(0.), px(-mag)));
    }
    /// PDF 阅读器的**焦点句柄**（外壳状态栏页码输入框 Esc 取消后归还焦点用）。渲染期
    /// 阅读滚动容器 `.track_focus(&self.focus_handle)` 挂焦，聚焦即接住键盘事件。
    pub fn focus_handle_ref(&self) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
    /// `#[doc(hidden)]`：外壳状态栏 E2E 测试取证（K138 锁真实对位量）——返回当前读数
    /// `(内容已下滚 px scroll_y, 视口高 px vh, 目标页显示上缘 px top, 目标页显示高 px h)`
    /// （0 基页；未加载/越界 → `None`）。**分页** 显示口径 = 行顶/页高 × zoom（与
    /// [`Self::scroll_to_page_centered`] / `reading_progress` 分页分支同源）；**连续** =
    /// `page_tops` / `display_height`。测试据此按同一算式独立推导期望居中偏移并断言。
    #[doc(hidden)]
    pub fn page_reading_geometry(&self, page: usize) -> Option<(f32, f32, f32, f32)> {
        if self.dims.is_empty() || self.page_tops.len() != self.dims.len() {
            return None;
        }
        let scroll_y = f32::from(-self.scroll.offset().y);
        let vh = f32::from(self.scroll.bounds().size.height);
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.rows > 0
        {
            let zoom = self.zoom.max(0.01);
            // D3 簇 1 单源：行 = `page_row_of`；行顶显示 = `frac_to_offset(…, frac=0)`。
            let r = crate::pdf::layout::page_row_of(layout, page);
            let cell_h = layout.cell_h.get(page).copied().unwrap_or(0.0);
            let top = crate::pdf::layout::frac_to_offset(layout.row_top[r], cell_h, 0.0, zoom);
            let h = cell_h * zoom;
            return Some((scroll_y, vh, top, h));
        }
        let top = self.page_tops.get(page)?;
        let dim = self.dims.get(page)?;
        Some((scroll_y, vh, *top, display_height(*dim, self.page_width())))
    }
    /// 把页列滚到「内容已滚动的像素数」（0 = 顶部；越界夹到文档量程内）。`#[doc(hidden)]`：
    /// 主要供 headless 集成测试构造「页内非零偏移」的阅读位置（生产滚动由滚轮 / 滚动条 /
    /// [`Self::scroll_to_page`] 目录跳页驱动）。
    #[doc(hidden)]
    pub fn scroll_to_top_px(&mut self, scroll_y: f32) {
        if self.dims.is_empty() {
            return;
        }
        let sy = scroll_y.clamp(0.0, self.total_height.max(0.0));
        self.scroll.set_offset(gpui::point(px(0.), px(-sy)));
    }
    /// 当前阅读位置：`(页下标 0 基, 页内比例, zoom)`；`None` = 文档未加载完成。
    ///
    /// **连续模式**：页内比例 = `(scroll_y − tops[K]) / 显示高`（`display_height(pw)`，随
    /// zoom/页宽伸缩）——绝不可以用 pt 高（页高 pt 与显示高相差一个 `pw/pt_w` 缩放因子，跨
    /// zoom 会失配）。与 [`Self::set_restore_anchor`] 的恢复公式互逆：同档往返无漂移。
    ///
    /// **分页模式**（Facing）：返回 `(真正当前页, 该页页内比例, zoom)`——`r0` =
    /// `first_visible_row` 首行，当前页 = `row_page_start[r0] + facing_anchor_col`
    /// （**sticky 列记忆**，0=左/偶、1=右/奇；末行 ragged 仅 1 页时夹回 0）。同行两列
    /// 顶对齐 → y 轴无法区分「在哪一列」，必须靠确定性锚事件（[`Self::set_page_mode`]
    /// restore / Facing `scroll_to_page`）把列钉进 `facing_anchor_col` 再解析。frac =
    /// `(内容顶 − 行顶) / cell_h[page]`（**页内比例**，分母用该页自身高，非行高——与
    /// `ensure_window` 分页 restore 同分母互逆，连续 ↔ Facing 的 `(page, frac)` 互为精确逆；
    /// 与 zoom 无关：内容顶/行顶/页高同为显示口径，zoom 约掉）。
    pub fn reading_progress(&self) -> Option<(usize, f32, f32)> {
        if self.dims.is_empty() || self.page_tops.len() != self.dims.len() {
            return None;
        }
        // 网格模式：阅读位置 = 网格入场锚（`grid_entry_reading`，`set_grid_mode(true)` 在翻转
        // 前按当前阅读模式捕获）。网格滚动（`grid_scroll`）不碰阅读 scroll；若此刻走下方连续
        // 分支，会用 Facing 几何（行高远小于连续页高）的阅读 scroll 反算页码 → 页码远小于
        // 真实（单列40→双页39→网格≈10 跳页根因）。页下标夹合法。
        // `None`（未进网格/旧会话）→ 照常走下方既有分支。
        if self.grid_mode
            && let Some((page, frac)) = self.grid_entry_reading
        {
            let total = self.dims.len();
            return Some((page.min(total.saturating_sub(1)), frac, self.zoom));
        }
        let scroll_y = f32::from(-self.scroll.offset().y);
        // 分页分支：首可见行 → (真正当前页, 页内比例)。快照缺失/空布局回落连续口径。
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.rows > 0
        {
            let zoom = self.zoom.max(0.01);
            let content_top = scroll_y.max(0.0);
            // 换算 = `paged_scroll_fit`（包4 4c 单源；`content_top` 下游 `offset_to_frac` 仍用）。
            let (scroll_y_fit, vh) =
                paged_scroll_fit(scroll_y, f32::from(self.scroll.bounds().size.height), zoom);
            if let Some((r0, _)) = layout.first_visible_row(scroll_y_fit, vh) {
                let row_top = layout.row_top[r0];
                // 页解析（D3 簇 1 单源 `row_page_of`）：行内 anchor_col 列（sticky
                // `facing_anchor_col`，0/1）对应页下标，末行 ragged 仅 1 页自动夹回末页。
                let page = crate::pdf::layout::row_page_of(layout, r0, self.facing_anchor_col);
                // 页内比例（D3 簇 1 单源 `offset_to_frac`）：分母 = 该页自身高 `cell_h[page]`
                // （非行高）——与 ensure_window 分页 restore 同分母，行内两页不等高时把
                // 「页内»行内」换算收进该页自身；内容顶/行顶/页高同为显示口径，zoom 约掉。
                let cell_h = layout
                    .cell_h
                    .get(page)
                    .copied()
                    .unwrap_or(1.0)
                    .max(f32::EPSILON);
                let frac = crate::pdf::layout::offset_to_frac(content_top, row_top, cell_h, zoom);
                return Some((page, frac, self.zoom));
            }
        }
        // 连续分支（原样）。
        let k = first_visible_page(&self.dims, &self.page_tops, self.page_width(), scroll_y);
        let top = self.page_tops.get(k).copied().unwrap_or(0.0);
        let disp_h = display_height(self.dims[k], self.page_width()).max(1.0);
        let frac = ((scroll_y - top) / disp_h).clamp(0.0, 1.0);
        Some((k, frac, self.zoom))
    }
    /// 设置「阅读进度恢复锚」（外壳打开 PDF 时写入；`apply_loaded` 装配后消费）。
    /// `page_index` = 页下标（消费时夹取到合法页）；`in_page_frac` 与 `zoom` 在此防呆 clamp
    /// （比例 [0,1]、zoom [ZOOM_MIN, ZOOM_MAX]）。
    pub fn set_restore_anchor(&mut self, page_index: usize, in_page_frac: f32, zoom: f32) {
        self.restore_anchor = Some((
            page_index,
            in_page_frac.clamp(0.0, 1.0),
            zoom.clamp(ZOOM_MIN, ZOOM_MAX),
        ));
    }
    /// 消费「阅读进度恢复锚」（`apply_loaded` 装配后调用）：恢复阅读位置 `(页, 页内进度)`，
    /// 但缩放**重置为 1.0 = fit-width 适配宽基准**（P2：重开 PDF 不再恢复上次缩放倍率，
    /// 只恢复位置——`zoom` 字段读回被忽略）。`#[doc(hidden)]`：headless 判别测直接驱动本
    /// 入口（`apply_loaded` 需真实 `PdfWorker`，无 pdfium 夹具造不出）。
    #[doc(hidden)]
    pub(crate) fn apply_restore_anchor(&mut self) {
        if let Some((page, frac, _zoom)) = self.restore_anchor.take() {
            self.zoom = 1.0;
            if !self.dims.is_empty() {
                self.restore_pending = Some((page, frac));
            }
        }
    }
    /// 页数（文档尚未加载完时为 0）。P4 拆 crate 后根包 app::tests 亦消费，取消 `cfg(test)`。
    pub fn page_count(&self) -> usize {
        self.dims.len()
    }
    /// 当前文档路径（Phase B 书签按路径关联持久化用）。
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    /// 重命名同步：文件被外部改名后更新阅读器内部路径（标题 / 保存写回目标随之正确）。
    /// 文件内容未变，`worker`/`doc_id` 保持有效，无需重载。
    pub fn set_path(&mut self, path: PathBuf) {
        self.path = path;
    }
    /// 当前第一张可见页（1 基）与总页数（状态栏滚动位置显示用）。
    /// 仅派生自既有滚动状态（`scroll` 偏移 + 页列布局 [`first_visible_page`]），不新增
    /// 状态；文档未加载完成（`dims` 为空）时返回 `None`。与 EPUB 页码口径一致：
    /// 「第一张可见页」如实反映视口，不含 `keep_window` 的 MARGIN 缓冲。
    ///
    /// **分页模式**（Facing）：返回 `(行首页下标 + 1 = row_page_start[r0] + 1, 总页数)`。
    pub fn current_page(&self) -> Option<(usize, usize)> {
        if self.dims.is_empty() {
            return None;
        }
        // 网格模式：显示「网格入场阅读锚页」（1 基）——语义 = 离开阅读面时的页。网格滚动不碰
        // 阅读 scroll；连续几何误读 Facing 阅读 scroll 会把页码反算得远小（单列40→双页39→
        // 网格≈10 跳页根因）。`None`（未进网格/旧会话）→ 走下方既有分支。
        if self.grid_mode
            && let Some((page, _)) = self.grid_entry_reading
        {
            let total = self.dims.len();
            return Some((page.min(total.saturating_sub(1)) + 1, total));
        }
        // 分页分支：首可见行 r0 → 行首页 +1（1 基）。快照缺失/空布局回落连续。
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.rows > 0
        {
            let zoom = self.zoom.max(0.01);
            // 换算 = `paged_scroll_fit`（包4 4c 单源；`content_top` 仅喂换算，可消）。
            let (scroll_y_fit, vh) = paged_scroll_fit(
                f32::from(-self.scroll.offset().y),
                f32::from(self.scroll.bounds().size.height),
                zoom,
            );
            if let Some((r0, _)) = layout.first_visible_row(scroll_y_fit, vh) {
                // D3 簇 1 单源：列 0（行首页）→ 页下标，再 +1 转 1 基。
                let page = crate::pdf::layout::row_page_of(layout, r0, 0) + 1;
                return Some((page, self.dims.len()));
            }
        }
        // 首帧 `scroll` 偏移为 0 → `first_visible_page` 起始页即第 1 页，布局后精确。
        let scroll_y = f32::from(-self.scroll.offset().y);
        let first = first_visible_page(&self.dims, &self.page_tops, self.page_width(), scroll_y);
        Some((first + 1, self.dims.len()))
    }
    /// 分页页排（Facing）布局视口 `(宽, 高)`：读取**阅读滚动容器**（`scroll`）真实
    /// bounds——分页页排复用阅读 scroll，故视口源与连续阅读一致（不同于网格的
    /// [`grid_viewport`] 读 `grid_scroll`）；首帧 `scroll.bounds()` 为 0 回退窗口尺寸
    /// （同 [`Self::wrap_width`] 首帧口径），两轴夹 ≥1 防退化布局。
    /// **包4 4d 单源**：与 `grid_viewport` / `wrap_width` 收敛进公共
    /// [`crate::pdf::view::scroll_viewport`]（原本 grid 与 paged 逐行同构漏收敛的漂移面）。
    pub(crate) fn paged_viewport(&self, window: &Window) -> (f32, f32) {
        scroll_viewport(&self.scroll, window)
    }
    /// 设置阅读页排模式（连续/双页；状态层 + 跨模式**页对应重锚**）。
    /// - **幂等**：模式未变且不在网格态时直接返回（不重复 `notify`）。
    /// - **网格互斥**：若正处于网格总览，先退出网格（`set_grid_mode(false)`——清网格
    ///   选中集/在途资源，单列滚动保持）再落新模式：网格只是一时总览，选新阅读页拍即
    ///   回到阅读主面。
    /// - **页对应重锚**（2026-11-20 对齐修复，K30/K49）：模式真的变化（非网格态）时，翻转
    ///   前用 [`Self::reading_progress`] 现有口径捕获当前 `(页, 页内比例)` 挂进
    ///   `restore_pending`，下一帧 `ensure_window` 装配新模式分页快照后按既有逆换算
    ///   （分页 `r = page/cols`、连续 `page_tops[k]`）落地到**同一页**——连续 ↔ Facing 互切
    ///   不跳页、切后首可见行贴行顶（`frac==0` 时）；`frac>0` 时按页内比例保留偏移，行顶可
    ///   不贴视口（自由滚动无吸附，停在行中间即保持，勿误判为回归）。此前只
    ///   翻状态不动 scroll 像素：同一像素跨模式深向差
    ///   ≈4.5×（连续页高 2079px vs Facing 行高 912px）→ 切到 Facing 页号 ≈4× 跳变 + 内容
    ///   偏上半个行高（无吸附时代由行内比例保留偏移兜底）。
    /// - **网格也捕获**（2026-11-30 修正，K221）：网格只是一时总览，进出网格不改单列
    ///   `scroll`（网格滚动由独立 [`Self::grid_scroll`] 驱动），故网格态 `reading_progress`
    ///   走连续分支、读到的恰是「进入网格前」的阅读位 = 读者离开时的正确锚点。真实翻转
    ///   （`real_flip`）时即使在网格态也必须捕获并先退出网格再落新模式（序列见函数体：
    ///   先 `restore_pending`、后 `set_grid_mode(false)`），否则跨网格锚丢失、新模式按旧
    ///   连续偏移反算深页整页跳变（26→85 / 8→29）。`real_flip==false`（页拍同模式，如
    ///   Facing 进网格再退网格）不捕获、仅退出网格。
    pub fn set_page_mode(&mut self, mode: PageMode, cx: &mut Context<Self>) {
        if self.page_mode == mode && !self.grid_mode {
            return;
        }
        // 真实阅读模式翻转（非网格态）：翻转前捕获，供页对应重锚。
        let real_flip = self.page_mode != mode;
        // 切换轻过渡覆盖层（B1/Path-K, 2026-12-01/02）：**真实翻转**（非网格 = 阅读旧态、
        // 网格态 = 网格旧态）翻转前捕捉内容快照（旧态活底图，宁糊不白），覆盖层钉住旧画面
        // 并滑动插值到目标态直到目标带就绪 / `SLIDE+UNVEIL` 静候到点后摘除——防「单↔双↔网格
        // 切换 to 带新页白卡 15-70ms」（真机实证）。`reduce_motion` / 加载中 → 不建（直切，
        // Path-K 再扩网格单密度）。restore_pending 首帧施加目标滚动 → 摘罩即新布局。
        if real_flip {
            // 阅读翻转 / 网格态退网格：带捕捉（现状；进网格全页捕捉只由 set_grid_mode(true) 专走）。
            self.capture_switch_overlay(cx, false);
        }
        // 模式切换 = 非「鼠标缩放」水平位移 → 复位非溢出水平偏移（回中，见复位规则）。
        self.reset_x_zoom();
        // 真实模式翻转 → 页对应重锚：用当前模式既有口径捕获 (页, 页内比例)，交给
        // ensure_window 的 restore_pending 逆换算在下一帧落地（镜像阅读进度恢复时序）。
        // 文档未加载（reading_progress=None）→ 不设 pending（保持滚动位，等效旧行为）。
        // **网格态也捕获**（2026-11-30 修正）：进出网格不改单列 `scroll`，网格态
        // `reading_progress` 走连续分支、读到的正是「进入网格前」的阅读位——必须捕获再
        // 交给下方 `set_grid_mode(false)`，否则跨网格锚丢弃、新模式错锚深页（26→85）。
        // `real_flip==false`（页拍同模式退出网格）不捕获、保持滚动位原样。
        if real_flip && let Some((page, frac, _zoom)) = self.reading_progress() {
            self.restore_pending = Some((page, frac));
        }
        if self.grid_mode {
            self.set_grid_mode(false, cx);
        }
        self.page_mode = mode;
        cx.notify();
    }
    /// 是否已加载完成。P4 拆 crate 后根包 app::tests 亦消费，取消 `cfg(test)`。
    pub fn is_loaded(&self) -> bool {
        !self.state.loading && self.worker.is_some() && !self.dims.is_empty()
    }
    /// 无任何输入下「已调度渲染」进度快照（根包 app::tests 的 PDF 用例消费，验证
    /// 「负载完成 → notify → 窗口重绘」链条会主动发起瓦片/封面调度）：
    /// `(首槽已落瓦片数, 首槽封面是否已入, 在途瓦片请求数)`。
    /// P4 拆 crate 后 app::tests 不能直接读 `slots`/`pending_tiles`（pdf crate 私有字段），
    /// 经此只读访问器取数。
    pub fn tiles_schedule_progress(&self) -> (usize, bool, usize) {
        let s0 = self.slots.first();
        (
            s0.map(|s| s.tiles.len()).unwrap_or(0),
            s0.map(|s| s.cover.is_some()).unwrap_or(false),
            self.pending_tiles.len(),
        )
    }
    /// 当前页列显示宽度 = 自适应容器宽的基线 `base_w` × 缩放 `zoom`。
    /// 打开即「适应窗口宽」（见 [`Self::base_w`]），Ctrl+滚轮在其上缩放。
    ///
    /// **设备像素网格量化**（缩放发糊根治的最小点）：显示矩形在 GPUI 绘制时被
    /// [`layout::snap_to_device`] 同款/`snap_bounds` 取整到设备像素网格，而 worker 位图宽
    /// = `ceil(page_width·sf)`（固定取整）→ 当 `page_width·sf` 非整数时，`round(X)/ceil(X)≠1`
    /// → GPU 双线性重采样，随缩放相位交替糊/清晰。这里把页宽按当前 DPI 量化
    /// （`round(page_width·sf)/sf`），`page_width·sf` 恒为整数 → 位图与显示矩形逐纹素 1:1。
    /// 全部消费方（布局/tile 规划/封面/worker 栅格/overlay）都经本 getter → 自动自洽，
    /// 页宽仅偏移 ≤0.5 设备 px，对 fit-width / Z1 锚定 / scroll 范围无感知影响。
    pub(crate) fn page_width(&self) -> f32 {
        crate::pdf::layout::snap_to_device(self.base_w * self.zoom, self.scale_factor)
    }
    /// 分页页拍（Facing）是否激活：`!grid_mode && page_mode != Continuous && 非空`。
    /// 与 `ensure_window` 建分页快照的判据同源——命中/滚动/跳页统一走它，
    /// 保证「有分页快照 ⇔ 分页几何生效」两处不漂移（R1-R7 共用的门）。
    pub(crate) fn paged_mode_active(&self) -> bool {
        !self.grid_mode && self.page_mode != PageMode::Continuous && !self.dims.is_empty()
    }
    /// **每页显示宽**（R1 密度收敛 helper）：分页页拍 = `PagedLayout::cell_w_per_row[page/cols]
    /// × zoom`（行内 contain-fit 页宽，几何 = `cell_rect(page).w × zoom`，渲染同口径）；
    /// 连续 / 网格 / 无分页快照 = 既有 [`Self::page_width`]（适配宽 × zoom）。
    ///
    /// 分页页拍与连续页列的显示宽口径不同（前者 fit 整页入视口、后者只 fit 宽）——
    /// 消耗方在分页模式必须喂本值（命中几何 `pt_to_local`/`local_to_pt` 用该页真实宽，
    /// 否则页内坐标换算失真）。**瓦片/封面位图密度暂仍按 [`Self::page_width`]**
    /// （render.rs 的三路分发对 tile_ok/cover 密度用连续 page_width 硬核对，S5b 再精修）。
    /// **设备网格量化（Facing 清晰线）**：与 [`Self::page_width`]/[`crate::pdf::layout::
    /// snap_to_device`] 同款——显示矩形绘制按设备像素取整、位图宽按 ceil，卡宽不量化时
    /// `page_cell_width·sf` 带分数 → 位图/显示 0/1px 下采样交替（糊）；量化后与
    /// [`Self::paged_display_rect`] 的卡宽逐值一致（命中/密度/渲染同一口径）。
    pub(crate) fn page_cell_width(&self, page: usize) -> f32 {
        if let Some(layout) = self.paged_layout_cell.borrow().as_ref() {
            let r = page / layout.cols;
            if let Some(&w) = layout.cell_w_per_row.get(r) {
                return crate::pdf::layout::snap_to_device(
                    w * self.zoom.max(0.01),
                    self.scale_factor,
                );
            }
        }
        self.page_width()
    }
    /// 分页态调度窗口（A 线，闭区间页下标）：换算后经 `layout::paged_schedule_window`，
    /// `k_rows = PAGED_WINDOW_ROWS`；非分页 / 无快照 / 空 → `None`（`ensure_window` 回落
    /// 连续 `keep_window` ±MARGIN 窗口）。布局快照以 `Ref` guard 借出 `&PagedLayout` 直读
    /// （不整表 clone，`ensure_window` 每帧执行路径零分配）。
    pub(crate) fn paged_schedule_window(
        &self,
        scroll_y: f32,
        viewport_h: f32,
    ) -> Option<(usize, usize)> {
        if !self.paged_mode_active() {
            return None;
        }
        let guard = self.paged_layout_cell.borrow();
        let layout = guard.as_ref()?;
        if layout.rows == 0 {
            return None;
        }
        // 换算 = `paged_scroll_fit`（包4 4c 单源；原内联 `-(scroll_y.max(0)/zoom)` + `vh/zoom`）。
        let (scroll_y_fit, vh_fit) = paged_scroll_fit(scroll_y, viewport_h, self.zoom.max(0.01));
        crate::pdf::layout::paged_schedule_window(
            layout,
            scroll_y_fit,
            vh_fit,
            self.dims.len(),
            config::pdf::PAGED_WINDOW_ROWS,
        )
    }
    /// 分页态可见中心页（F4 走廊中心 / `evict_prefetch_covers` 的回收锚）：可见行页区间
    /// 算术中心。非分页 / 无快照 / 空 → `None`（调用方回落连续 `first_visible_page`）。
    /// 快照同样以 `Ref` guard 借出直读，不整表 clone。
    pub(crate) fn paged_vis_center(&self, scroll_y: f32, viewport_h: f32) -> Option<usize> {
        if !self.paged_mode_active() {
            return None;
        }
        let guard = self.paged_layout_cell.borrow();
        let layout = guard.as_ref()?;
        if layout.rows == 0 {
            return None;
        }
        // 换算 = `paged_scroll_fit`（包4 4c 单源）。
        let (scroll_y_fit, vh_fit) = paged_scroll_fit(scroll_y, viewport_h, self.zoom.max(0.01));
        let (s, e) =
            crate::pdf::layout::paged_visible_pages(layout, scroll_y_fit, vh_fit, self.dims.len())?;
        Some((s + e) / 2)
    }
    /// **分页页拍的唯一显示矩形源**（R1，K153 单一真源）：把 zoom=1 fit 口径的
    /// `PagedLayout::cell_rect(page)` 换算到当前 `zoom` 的**显示矩形** `(x, y, w, h)`。
    /// 渲染卡定位 / 命中（`window_to_pt`）/ 选中弹卡（`page_local_to_window`）/ 瓦片可见矩形
    /// （`page_visible_rect`）**全部只经本函数**——杜绝各处 `r.x*zoom` 散算导致的「水平不
    /// 居中 / zoom≠1 命中错位」（原 bug 2：把居中坐标 `r.x` 也乘 zoom → zoom<1 越缩越左偏）。
    ///
    /// - 尺寸随 zoom 缩放：`cw = r.w·z`、`ch = r.h·z`。
    /// - **水平按视口重算居中**（关键修复）：行内容宽 `spread = cols·cw + (cols−1)·gap·z`；
    ///   `left_pad = max(0, (viewport_w − spread)/2)`；`x = left_pad + c·(cw + gap·z)`。
    ///   `padding` 不乘 zoom。`spread ≤ 视口` 时整行在视口内水平居中（`zoom<1` 缩小只让页变小、
    ///   周围留白，不左偏）；`spread > 视口` 时 `left_pad=0` 左对齐 + 横向溢出可平移。
    ///   （注：`viewport_w − spread)/2` 与旧的 `padding + (content_w − spread)/2` 在
    ///   `spread ≤ content_w`（即所有 zoom ≤ 1）时代数恒等，故 zoom=1 与 `cell_rect` 逐值一致。）
    /// - 垂直沿用 S5b 口径：`y = r.y·z`（= `row_top[r]·z`，与 wheel/snap/scroll_to_page 同行界）。
    pub(crate) fn paged_display_rect(&self, page: usize) -> Option<crate::pdf::layout::Rect> {
        let guard = self.paged_layout_cell.borrow();
        let layout = guard.as_ref()?;
        let viewport_w = f32::from(self.scroll.bounds().size.width);
        paged_rect_from_layout(
            layout,
            page,
            self.zoom.max(0.01),
            self.x_zoom_offset,
            viewport_w,
            self.scale_factor,
        )
    }
    /// (**B 线密度真源**) 页卡显示尺寸 `(w, h)`（CSS px）：分页 = `paged_display_rect(page)`
    /// 的 `(w, h)`（cell 宽 × zoom、卡高按纵横比）；连续 / 网格 / 无分页快照 =
    /// `(page_width, display_height)`（连续口径，行为逐字节不变）。瓦片/封面密度 +
    /// `visible_tile_range_axis` 对账 + render 侧封面有效性判定**全部只经本函数**——消除
    /// 「分页卡按连续 page_width 密度过采样 ~2.3×（线性）/ ~5×（像素面积，本窗口）」（S5b 落地）。
    pub(crate) fn page_card_display_size(&self, page: usize) -> (f32, f32) {
        if let Some(rect) = self.paged_display_rect(page) {
            return (rect.w, rect.h);
        }
        let pw = self.page_width();
        let h = self
            .dims
            .get(page)
            .copied()
            .map_or(pw, |d| display_height(d, pw));
        (pw, h)
    }
    /// 页卡显示宽（CSS px，`page_card_display_size` 的宽分量；密度计算最常用）。
    #[inline]
    pub(crate) fn page_card_display_w(&self, page: usize) -> f32 {
        self.page_card_display_size(page).0
    }
    /// 分页滚动**纵向量程**（显示 px）：可视内容可滚范围 = `PagedLayout 总高 × zoom − 视口高`
    /// （≥0）。分页容器内容高 = `total_height×zoom`、与连续 `total_height` 无关——跳页/恢复
    /// 目标都须按它夹（末行顶 + 视口高可能超出文档底，gpui 布局会把偏移再夹到下界，
    /// 这里先夹保证 `last_scroll_y` 记录的也是夹后值 → 无假速度）。无分页快照回落连续量程。
    pub(crate) fn paged_max_scroll(&self) -> f32 {
        let guard = self.paged_layout_cell.borrow();
        let Some(layout) = guard.as_ref() else {
            return self.total_height.max(0.0);
        };
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        (layout.total_height * self.zoom.max(0.01) - viewport_h).max(0.0)
    }
    /// 当前缩放倍数（Ctrl+滚轮在 `base_w` 基线上的倍率；1.0 = 适应窗口宽的 100%）。
    /// 外壳状态栏缩放百分比显示用：`zoom_factor() * 100` 即 zoom%。
    pub fn zoom_factor(&self) -> f32 {
        self.zoom
    }
    /// 书签目录访问器（侧边栏目录使用）。
    pub fn outlines(&self) -> &[PdfOutlineEntry] {
        &self.outlines
    }
}

/// 分页显示矩形纯变换（[`PdfViewer::paged_display_rect`] 与模式切换动画 to 矩形共用）：
/// 把 zoom=1 fit 口径的 `layout.cell_rect(page)` 换算到当前 `zoom` 的显示矩形。
/// - 尺寸随 zoom 缩放：`cw = r.w·z`、`ch = r.h·z`。
/// - **卡宽设备网格量化**（Facing 缩放文字清晰根治，与连续 `page_width()` 同款）：显示矩形
///   在 GPUI 绘制时被 `snap_bounds` 取整到设备像素网格、worker 位图宽 = ceil，未量化的
///   `r.w·z` 令 `card_w·sf` 带分数 → 位图宽(ceil) 与显示宽(round) 差 0/1px，fraction<0.5 时
///   round<ceil 下采样 1px = 糊、≥0.5 时 1:1 = 锐，随缩放各档不同 fraction 清晰↔模糊周期
///   交替（与连续 mod-4 同因，Facing 漏修）。这里把卡宽按当前 DPI 量化
///   （`round(cw·sf)/sf`）→ `card_w·sf` 恒整数 → 位图-显示逐纹素 1:1，文字稳定锐利；
///   **密度（render_scale/cover_scale）、位图宽、绘制宽、派发全部沿用本量化后宽度**
///   （消耗方一律经 `paged_display_rect`/`page_card_display_w` 取，全链一个口径）。
/// - 水平按视口重算居中：`spread = cols·cw + (cols−1)·gap·z`；`left_pad = max(0,
///   (viewport_w − spread)/2)`；`x = left_pad + x_off + c·(cw + gap·z)`（`viewport_w ≤ 0`
///   回退「恰容纳整行 + 两侧 padding」）。
/// - 垂直：`y = r.y·z`。
fn paged_rect_from_layout(
    layout: &PagedLayout,
    page: usize,
    z: f32,
    x_off: f32,
    viewport_w_in: f32,
    scale_factor: f32,
) -> Option<crate::pdf::layout::Rect> {
    let r = layout.cell_rect(page)?;
    let cw = crate::pdf::layout::snap_to_device(r.w * z, scale_factor);
    let ch = r.h * z;
    let cols = layout.cols as f32;
    let gap = layout.h_gap * z;
    let spread = cols * cw + (cols - 1.0) * gap;
    let mut viewport_w = viewport_w_in;
    if viewport_w <= 0.0 {
        viewport_w = spread + 2.0 * layout.padding;
    }
    let left_pad = ((viewport_w - spread) / 2.0).max(0.0);
    let c = (page % layout.cols) as f32;
    let x = left_pad + x_off + c * (cw + gap);
    Some(crate::pdf::layout::Rect {
        x,
        y: r.y * z,
        w: cw,
        h: ch,
    })
}

#[cfg(test)]
#[path = "../open_tests.rs"]
mod tests;
