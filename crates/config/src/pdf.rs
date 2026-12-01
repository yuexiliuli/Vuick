//! PDF 渲染相关配置常量（页面几何、渲染/缓存上限）。

/// PDF 页面渲染宽度（px）。
pub const PAGE_WIDTH: f32 = 840.0;
/// **自适应宽度（fit-width）**用户偏好（默认开）：打开 PDF 默认按窗口内容宽度铺满
/// （连续 `base_w = content_w`；Facing `cell_w = cap_w`），窗口/侧边栏拉宽拉窄 → 页面随
/// 宽度重新适应。关闭（`false`）回 **contain-fit**（整页入屏、高度优先）。
/// env `VUICK_PDF_FIT_WIDTH` 显式存在时**优先于**本常量：`0` 强制回 contain-fit（等价于
/// 本常量为 false），非 `0` / 未设置走 fit-width。
pub const FIT_WIDTH: bool = true;
/// 模式切换形态变换动画的**漂移取消阈值**（px）：滚动条拖拽/键盘滚动导致 `scroll.offset()`
/// 漂移超过本值 → 判定为用户直接操作、取消过渡；**不超过本值的亚像素漂移**是形态变换自身
/// `restore_pending` 恢复滚动被 gpui 按设备像素网格量化（如 −2.039→−2.0，≤0.5 逻辑 px）的
/// 产物，不是用户操作 → 吸收不取消（2026-11-30 morph 线实证；`restore_pending` 的大段滚动
/// 由 ensure 早块先同步进 `last_ui_scroll`，此处只兜网真实用户漂移）。
pub const MORPH_DRIFT_CANCEL_MIN_PX: f32 = 1.0;
/// 相邻页**垂直**间距（px）：默认（连续）模式行间上页↔下页之间的页间距。
/// 与双页（Facing）模式行间垂直间距 [`PAGED_GAP_Y`] **取齐**（`PAGE_GAP == PAGED_GAP_Y`），
/// 两模式的「上下页间距」统一为同一常量源（本仓几何统一口径）。
pub const PAGE_GAP: f32 = PAGED_GAP_Y;
/// 页面**纵向**外边距（px）：默认（连续）模式的上下外边距。
/// 与横向外边距 [`PAGE_PAD_X`] **取齐**（`PAGE_PAD_Y == PAGE_PAD_X`），与双页（Facing）模式
/// 「四周外白取齐 = `PAGE_PAD_X`」同口径——两模式的「上下外白」统一为同一常量源。
pub const PAGE_PAD_Y: f32 = PAGE_PAD_X;
/// 页面横向外边距（px）：默认（连续）模式左右外边距，双页（Facing）模式四周外白同此值。
pub const PAGE_PAD_X: f32 = 20.0;
/// 双页（Facing）页排：同行左页↔右页之间的水平页间距（px）。
pub const PAGED_GAP_X: f32 = 1.0;
/// 双页（Facing）页排：上页↔下页（行间）的垂直页间距（px）。
/// 默认（连续）模式行间垂直间距 [`PAGE_GAP`] 与此取齐（唯一取值源）。
pub const PAGED_GAP_Y: f32 = 6.0;
/// 渲染缩放上限（相对显示 DPI 的倍率）：实际封顶 = `MAX_RENDER_SCALE × zoom × scale_factor`。
/// 高 DPI 屏上渲染尺寸必须先够到“显示物理像素”（宽 = `page_width × DPI`），否则 GPU 对
/// 低分辨率位图上采样拉伸 → 文字/图像发糊；本常量是“自然物理尺寸”上允许的额外余量。
pub const MAX_RENDER_SCALE: f32 = 1.5;
/// 位图密度（px/pt）绝对上限：Ctrl+滚轮高倍缩放或超高 DPI 时仍保持清晰。
/// 内存不再由位图密度承载——瓦片渲染（见下）每片恒 512px，密度再高也只把大页切成更多
/// 小片、按视口按需渲染，故阈值可以放得很宽（4× → 16×）。
pub const MAX_BITMAP_SCALE: f32 = 16.0;
/// 页面缩放倍数范围（Ctrl+滚轮可调）：0.5×～8×。
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 8.0;
/// 每格滚轮（≈1 行）的缩放倍率增幅（12%）。
pub const ZOOM_STEP: f32 = 0.12;
/// 可见窗口外保留的页数（虚拟化/预取缓冲）。
pub const MARGIN: usize = 3;
/// 分页页拍（Facing）调度窗外扩的**行数**：分页每行 ≈ 一屏，±3 行 = 对齐连续
/// [`MARGIN`]=3 的几屏缓冲；上界 `7×cols` 页远小于在途/驻留预算（封面窗由
/// `COVER_INFLIGHT`/楼层驻留独立限流，走廊由 `PREFETCH_COVER_BUDGET_BYTES` 兜底）。
/// A 线消费方 = `open::ensure_window` 的 `paged_schedule_window`（B 线缓冲/渲染分页几何）。
pub const PAGED_WINDOW_ROWS: usize = 3;
/// 整页位图内存保留上限（页数）。内容层已瓦片化、不再走整页位图，本常量仅供
/// [`crate::pdf::layout::plan_page_work`] 的回归测试锚点使用。
pub const CACHE_MAX_PAGES: usize = 8;
/// 滚动速度（px/帧，EMA）超过此值视为"快速拖动"：改派缩略/中清占位、暂停瓦片派发，
/// 避免把 GPU/pdfium 烧在即将滚过的页面上。
pub const MOVE_THRESHOLD_PX: f32 = 160.0;
/// 速度迟滞退出比率：**进入**快速模式仍用 [`MOVE_THRESHOLD_PX`]，**退出**用它×本
/// 比率（更小阈值）——临界速度下保持上一状态，避免 LOD 降级/恢复反复横跳。
pub const MOVE_THRESHOLD_LOWER_RATIO: f32 = 0.7;
/// 高速带（VeryFast）进入阈值倍数：`MOVE_THRESHOLD_PX × 本常量` ≈ 480px/帧。
/// 中速带（Fast）已改派满密度封面，高速带再进一步——**只平移已缓存帧、不派任何新栅格**
/// （已缓存封面/瓦片原位即锐，新进视口页由 F4 预取走廊兜底，本波未实现）。退出用其 ×
/// [`MOVE_THRESHOLD_LOWER_RATIO`] 迟滞，防 480px/帧 附近横跳。
pub const MOVE_THRESHOLD_VERY_RATIO: f32 = 3.0;
// ---- L0 缩略图层（拖动期间"永远有内容"，消除"加载中"白块）。**纯内存**：
// 不落盘、不编码 WebP；超 [`THUMB_CACHE_PAGES`] 按距离 LRU 淘汰。----
/// 缩略图目标显示宽（px，LOD 低清层）：pdfium 下采样 ~1ms/张。
pub const THUMB_WIDTH: f32 = 260.0;
/// 同时在途的缩略图请求上限（独立于瓦片/中清额度）。
pub const MAX_THUMB_INFLIGHT: usize = 4;
/// 内存中保留的缩略图页数上限（超限丢离视口中心最远者；每张 ~0.37MB RGBA，
/// 12 张 ≈ 5MB——覆盖快速拖动最近 ~1.5 屏，兼顾内存；封面到位即回收该页缩略（F2））。
pub const THUMB_CACHE_PAGES: usize = 12;
// ---- L0.5 中清 LOD（快速拖动时的清晰度）：260px 缩略图拉 3.2× 到 840px 必然糊，
// 加一档 ~520px 中清页，拖动时可辨识标题/段落结构，且比瓦片整屏便宜（~5ms/张）----
/// 中清目标显示宽（px）：快速拖动时优先派发/显示，作瓦片下方的占位底图。
pub const MID_WIDTH: f32 = 520.0;
/// 同时在途的中清请求上限（仅快速拖动期使用，独立于瓦片/缩略图在途）。
pub const MAX_MID_INFLIGHT: usize = 4;
/// 内存中保留的中清页数上限（每张 ~1.5MB RGBA，6 张 ≈ 9MB；中清可 ~5ms 重建，
/// 且整页封面到来即回收该页中清——低驻留即可，快速拖动最近 ~1 屏）。
pub const MID_CACHE_PAGES: usize = 6;
/// 文本层 LRU 缓存页数上限（每页 ~20-100KB，24 页 <3MB；选中/复制/搜索用）。
pub const TEXT_CACHE_PAGES: usize = 24;
/// 同时并发预取的文本页数上限（低优先级，不抢栅格化带宽）。
pub const TEXT_INFLIGHT: usize = 4;
// ---- 图片盒懒加载缓存（点击/右键命中图片 + 「复制图片」用）----
// 页图片盒数据极小（每页仅若干包围盒 + 自然尺寸，KB 级），缓存大一点无内存压力；
// 命中测试/选中描框需「点击即知」→ 可见页图片盒像文本层一样**按页预取**（懒加载），
// 无任何图片交互时零开销（worker 侧 PageImages 低优先级不抢栅格化）。
/// 图片盒 LRU 缓存页数上限（每页 KB 级，兜底可见页滑动窗口）。
pub const IMAGE_CACHE_PAGES: usize = 48;
/// 同时并发预取的图片盒页数上限（低优先级，同文本层）。
pub const IMAGE_INFLIGHT: usize = 4;
// ---- 瓦片（Tile）渲染：SumatraPDF 式分块，内存按「视口」而非「页面积」封顶 ----
/// 瓦片边长（位图像素）：每片独立后台栅格化。内存 = 可见瓦片数 × TILE_SIZE² × 4，
/// 视口 2K 屏（1920×1080 @1x）约 3×3=9 片 ≈ 9MB，不再随整页缩放面积爆炸。
pub const TILE_SIZE: u32 = 512;
/// 瓦片出血（位图像素）：四周多渲染 2px，消除相邻瓦片拼接缝（跨格的粗线条/阴影被
/// 裁到片缘）。SumatraPDF / Chrome 的 PDF 拼片同款做法。
pub const TILE_BLEED: u32 = 2;
/// 可见视口之外纵向（滚动方向）再预取一圈瓦片（边缘缓冲）：保留 1 行余量，滚动掉帧时
/// 下一行已在槽，滚动过程不闪底。
pub const TILE_MARGIN: u32 = 1;
/// 瓦片**横向**（跨列/平移方向）缓冲区：0（P1 ①）。本阅读器纵向滚动为主，横向平移仅在
/// 放大溢出时可用（`zoom>1` 且内容宽于视口）且属低频；横向整列预取在高倍/宽窗下每列 =
/// 整页行数 × ~1MB，是纯浪费——收紧到 0，避开宽轴整列进钉住集。仅纵向余量保留。
pub const TILE_MARGIN_COL: u32 = 0;
/// 同时排队给 pdfium 线程的瓦片请求上限（瓦片 ~512px、比整页便宜一个量级，可更高并发）。
pub const TILE_INFLIGHT: usize = 6;
/// 瓦片内存字节预算（512²×4≈1MB/片；32MB ≈ 32 片，覆盖整页封面未覆盖场景——高倍缩放
/// 封面超预算走纯瓦片、或缩放出封面的瞬间。常态下有同密度封面驻留的页不再双份持有瓦片，
/// 故预算可按需下调）。超预算按「离视口中心最远」LRU 淘汰并显式 `drop_image`。
/// **本值是动态预算的下限**（R3）：高倍钉住收敛下，可见格数 × 单格字节 ×
/// [`TILE_BUDGET_KEEP_FACTOR`] 可能超过本值（sf2 zoom4 宽窗 ≈30–98 片 ≈30–98MB）——
/// 见 [`TILE_CACHE_BYTES_MAX`]，动态预算在 `[本值, 上限]` 内随可见集伸缩。
pub const TILE_CACHE_BYTES: u64 = 32 * 1024 * 1024;
/// 动态瓦片预算**硬顶**（字节，R3）：预算 = `max(TILE_CACHE_BYTES, 可见格数 × 单格字节 ×
/// 1.25)`，夹在本值与无上限之间。取 128MiB：覆盖最恶劣可见窗口（如 sf2.0 zoom4 宽窗
/// ~98 片 ×1.25 ≈122MiB），且钉住集 ≤ 预算**天然成立**——稳态仍绑定工作集、非满额。
/// 再超本值（可见格 >~102）→ R4 均匀 0.5 降级兜底（宁均匀不格子、内存有界、无死锁）。
pub const TILE_CACHE_BYTES_MAX: u64 = 128 * 1024 * 1024;
/// 动态瓦片预算相对「可见钉住集」的**余量系数**（R3）：预算 = `max(固定, 可见格数 ×
/// 单格字节 × 本值)`。1.25 覆盖「可见矩形 + TILE_MARGIN 边格 + 边缘残片 + 派发在途瞬时
/// 叠加」的名义字节估算余量，令钉住集在有界内存内稳定收敛、不被逐出不震荡。
pub const TILE_BUDGET_KEEP_FACTOR: f32 = 1.25;
/// worker 侧「未着色原图」缓存总预算（CPU 字节，**CPU 重着色回退缓存**）：仅 CPU 重着色
/// 路径（GPU 门控关闭 / `GPUI_PDF_GPU_RECOLOR=0`）填充并消费——GPU 门控默认路径 0 消费者、
/// 不写缓存（见 `pdf::parser::finalize_render`）。切档（`SetRecolor`）不再清 view 缓存、重调
/// pdfium 重栅，而是对 worker 缓存内该文档的原图重跑 `apply_recolor` 重传刷新——为保证切档
/// 能覆盖「已在屏上」的可见集合（封面 + 瓦片 + 中清/缩略），worker 需保留与 view 显示集
/// 相当的原图镜像。48MB ≈ 高倍可见集（3× 整页封面 ~12MB + 瓦片 ~12MB + 余量），比旧 96MB
/// 更贴近可见集稳态（≈ 1.5× `TILE_CACHE_BYTES` + 封面余量），超可见集部分本就该被回收。
/// 内存取舍：单真值 = 未着色原图（本缓存的 CPU 字节为切档不重栅带来的**新增内存**）；
/// 着色显示副本现算现发、view 侧只驻留着色 GPU 位图（既有），不在 worker 重复驻留。
/// 超预算按「最早写入」回收最旧（单文档缓存、规模有界）。
/// 【预期行为：48MB 预算紧张下的部分刷新】「滚出再滚回」后首可视页封面恰是**最早写入**的
/// 最旧条目 → 预算紧张（≤预算的行程)时它可能已被 FIFO 挤出 → 切档（`SetRecolor`）刷新时该
/// 页封面**暂不重着色**，靠下一交互（滚回/缩放重渲）按新参数现算恢复——这是预算取舍下的
/// **预期行为**，不是缺陷（专项测试 `recolor_switch_partial_refresh_when_visible_cover_evicted`
/// 正向钉死：回传 ⊆ 仍驻留缓存的可见集子集、被挤出 key 不回传、切档 0 重栅、不崩）。
/// 注：批G3-P1b 起逐出语义升级为 **LRU（最近最少用）**（见 cache.rs），「最早写入」改为
/// 「最久未用」——近期/可见页的封面不再因「先写入」被先逐出。
pub const RAW_CACHE_BYTES: u64 = 48 * 1024 * 1024;
/// worker 侧 raw 缓存**跨文档全局上限**（字节，批G3-P1b）：单文档自限 [`RAW_CACHE_BYTES`]，
/// 多 tab 各自近满则总内存随 tab 数无界叠加。本值为所有已打开文档 raw 字节总和封顶——
/// 超限时 worker 从「当前用量最大」的文档逐最久未用条目（逐出方向见 cache.rs），且每文档
/// 不逐到低于 [`RAW_CACHE_DOC_FLOOR_BYTES`]。取 128MiB ≈ 2.7 个满载单 doc：常规 2-3 个
/// PDF tab 各自近满（≤3×48MiB）也不触发；再多的 tab 才把最重者压缩向 floor——总量恒有界。
pub const RAW_CACHE_GLOBAL_BYTES: u64 = 128 * 1024 * 1024;
/// worker 侧 raw 缓存**每文档保底**（字节，批G3-P1b，全局封顶的 floor）：跨 doc 全局逐出时
/// 任何一文档不被逐到低于本值——保该 tab 的「当前可见 cover+瓦片」原图仍在（≈ 一页顶配可见
/// 集量级），滚回/切档不整页重栅。取 16MiB ≈ [`RAW_CACHE_BYTES`] 的 ⅓（约 1.7 个整页封面）。
pub const RAW_CACHE_DOC_FLOOR_BYTES: u64 = 16 * 1024 * 1024;
// ---- 首屏“整页锐化封面”（SumatraPDF 首遍同款）：档廉价时整页一渲即铺满首屏，
// 瓦片再在下层精修——消除“首屏几十片瓦片串行渲染 → 模糊十几秒”----
/// 封面整页位图字节上限：≤ 本值才走「整页一渲」封面（高倍缩放/超大页超预算 → 纯瓦片）。
pub const COVER_SIZE_BUDGET: u64 = 32 * 1024 * 1024;
/// 封面渲染密度硬上限（px/pt）：首帧封面用**满显示密度**（实测整页渲染 ~10-50ms，
/// Open 已近免费），一渲即锐利、不再等瓦片精修。本值只是防病理性超高倍率的护栏
/// （超预算由 [`COVER_SIZE_BUDGET`] 先拦；更高密度下可见区更小，瓦片本就填得很快）。
pub const COVER_SCALE_CAP: f32 = 4.0;
/// 邻居页封面密度上限（px/pt，P1 ③）：封面窗内「不可见」的滑入/滑出邻居页封面降到
/// 本密度档（A4 每张 ~2MB 级，比满密度 4.0 的 ~31MB 降一个量级）——**可见页仍满密度**；
/// 邻居入视瞬间经既有 stale→prev_cover 桥 + 满密度重派无缝接管（防翻页闪白）。
pub const COVER_SCALE_CAP_NEIGHBOR: f32 = 2.0;
/// 单张封面位图**像素面积硬上限**（P1 ⑤，保底护栏）：量级参考 A4@4.0（≈1200 万 px/页），
/// 防极端病理性页（超大格式/超高宽）把多张封面驻留池顶爆。语义为「像素钳制」，与
/// [`COVER_SIZE_BUDGET`]（字节闸）双闸同向；当前字节闸（32MB ≈ 840 万 px）更紧时自然
/// 先触发，本值作为命名保底、将来字节闸放宽时仍兜住面积。
pub const COVER_AREA_BUDGET: u64 = 12_000_000;
/// 高倍 cover 回收的最低「截断比」（S5）：仅当 `render_scale > cover_scale × 本值`（cap 截断
/// 造成明显密度差、且该倍率下视口覆盖的瓦片量小、预算可承受）才回收 cap 截断的 cover 交给
/// 1:1 瓦片接管。**1.5 → 1.3（R5）**：动态预算（[`TILE_CACHE_BYTES_MAX`]）下高倍可见瓦片集
/// 必被钉住收敛，cap cover 的截断密度差阈值收紧（1.3×）让其在收敛后**提前退席**、消掉
/// 高倍整页 cover 的驻留峰值；仅「render_scale ≈1.3–1.5× cover_scale」的中档仍保 cover
/// （避免 4.0 vs ~5.2-6.0 处的回收-重派环；≤1.3× 属同密度/刀刃区，本不回收）。cap 不升。
pub const COVER_RETIRE_MIN_RATIO: f32 = 1.3;
/// 同时在途的封面渲染上限：可见页封面 + 滚动方向邻居预取封面（空闲预热 1-2 页，
/// 滚到即立即锐利，不必等整页瓦片逐片来）。
pub const COVER_INFLIGHT: usize = 3;
// ---- F4 空闲预取走廊（WPS「好像全部已加载」的来源）：idle 早退前把窗口±2 的
// 低成本半密度整页底图预取进槽，高速平移切入时新页短暂模糊但不「加载中」----
/// 走廊封面渲染密度（相对满密度封面 [`crate::pdf::layout::cover_scale`] 的比例）。
/// 0.5 密度 = 位图像素 1/4（~5MB/页、~5-12ms/页），走廊填得更深更便宜，「滚动即
/// 清晰」的观感足够（高速平移期只是匆匆一瞥，降速后由满密度封面/瓦片接管）。
pub const PREFETCH_COVER_DENSITY: f32 = 0.5;
/// 走廊封面单帧最多新派发数（跨帧预算）：idle 每帧 ≤2，空闲期消化、不洪起 worker 队列。
pub const PRE_FETCH_COVER_INFLIGHT: usize = 2;
/// 走廊封面显存/内存总预算（字节）：0.5 密度 A4 适配宽 ~2.6-5MB/页，40MB ≈ 8-15 页走廊。
/// 独立于窗口封面（`COVER_SIZE_BUDGET`/`COVER_INFLIGHT`），超预算按距视口中心 LRU 收回。
pub const PREFETCH_COVER_BUDGET_BYTES: u64 = 40 * 1024 * 1024;
/// 走廊窗口：可见页两侧各外扩的页数（idle 期间预取 [vis±2]，覆盖高速平移一两次大跳）。
pub const PREFETCH_COVER_MARGIN: usize = 2;
// ---- 网格视图（Grid 档）缩略图通道（wave2）：按卡宽渲染的独立后台缩略链路。
// 与 L0/L0.5（THUMB/MID）、raw、封面、瓦片缓存**完全隔离**：预算 LRU 独立、调度为
// 背景信道（优先级 ≤ thumb）→ 网格模式绝不抢/不逐出阅读器驻留（见 parser 的 Grid 档）----
/// 网格缩略图目标宽量化分桶（px）：请求卡宽（逻辑 px）× DPI 得到的目标像素宽向本值
/// 取整成桶，同一桶共用同一缓存项——网格卡 resize/滚动重排出的相邻自然宽度落同桶 →
/// 缓存命中复用、不重栅。取 32：网格卡宽 ~150-600px、±16px 粒度视觉无差，又避免每
/// px 一档把缓存 key 打散（32× 减少 resize 抖动，对应「px = pt × scale」中 px 侧量化）。
pub const GRID_BUCKET_PX: u32 = 32;
/// 网格缩略图缓存**最低**字节预算（worker 侧预算 LRU 的下限）：预算现在按「当前文档整本
/// 驻留」动态抬升（见 [`GRID_CACHE_FULL_DOC_MAX`]），本值只作小文档的兜底下限。单卡
/// ~0.3-1.5MB RGBA（卡宽 200-600px、A4 纵横比），32MB ≈ 20-100 张卡 = 覆盖 4K 网格视口
/// 一屏到两屏。网格卡滚动重用率高（同页同桶命中不重栅）；与阅读器 THUMB/MID/raw/cover
/// 缓存互不共享、互不逐出（后台信道独立护栏，绝不干扰阅读器驻留）。
pub const GRID_CACHE_BYTES: u64 = 32 * 1024 * 1024;
/// 网格缓存**单文档整本驻留上限**（worker 侧动态预算的封顶，本批「当前文档不逐出」杠杆）：
/// 预算 = min(整本估算 = 页数 × **单卡实际字节** × 5/4（为全清+低清两档并存留余量）, 本上界)
///        .max(32MB 下限)——单卡实际字节在 `render_grid`
/// 写入时用「刚渲染条目的真实 `w×h×bpp`」推导（同文档同分桶近等尺寸、DPI>1 卡面积按平方
/// 放大自动跟上，不在 worker 侧写死估算），只在归并上限时用本值。量级推导：单卡 RGBA =
/// 卡宽² × 纵横比(≈1.414) × 4B → 卡宽 150px ≈ 127KB、200px ≈ 226KB、280px ≈ 443KB、
/// 300px ≈ 509KB，即「卡 ~146-470KB」；500 页 A4 全清 280px ≈ 221MB。取 256MB 单文档 =
/// 全清 280px 可容 ~577 页整本驻留、600px 大卡 ~117 页、DPI2 卡（~1.9MB）~135 页——
/// 常规文档整本命中零逐出（滚动任意方向零闪 + 空闲预熟可补齐，直击「之前已加载被丢弃」）；
/// 只对超长文档/病态大卡才触 LRU 逐最旧（预算内不逐出、超出按 LRU）。
pub const GRID_CACHE_FULL_DOC_MAX: u64 = 256 * 1024 * 1024;
/// 网格缩略图**view 侧字节预算**（`grid_thumbs` GPU 纹理账，本批「字节账+预算落地」杠杆）：
/// 与 worker CPU 预算（256MB 单文档）对齐但独立收紧到 96MB——view 侧是**每窗口 GPU 纹理**
/// （卡 ~每纹 ~300-450KB RGBA，96MB ≈ 210-320 张卡 ≈ 4-8 屏卡片），且 GPU 显存还要服务
/// 阅读器瓦片/封面等常驻纹理，故按 window 独立记账、宁可少驻留也不挤占显存。可视带
/// （+保留窗，≈2-3 屏）恒 <96MB，预算只在超大文档/多窗口/低清全清双桶并存时兜底逐出
/// 「距可视中心最远」；总驻留上限 = 96MB × 窗口数，可预期。
pub const GRID_VIEW_BUDGET_BYTES: u64 = 96 * 1024 * 1024;
/// 网格缩略图**每帧**最多新派发数（view 侧跨帧预算，量级对齐 [`PRE_FETCH_COVER_INFLIGHT`]=2，
/// 网格行带预取加宽到容 2 行后提到 4/帧）：网格是背景信道（优先级 ≤ thumb），单帧只派
/// 少量、空闲期消化，不洪起 worker 队列、不抢阅读器栅格化带宽（本任务只落地常量；
/// view 侧 wave3 消费按本值限量派发）。
pub const GRID_PREFETCH_INFLIGHT: usize = 4;
/// 网格缩略图**低清快速档**每帧最多新派发数（view 侧跨帧预算，风暴期专用）：低清档渲染
/// 面积只有全清廉 1/4（pdfium 栅格 ≈4× 快），故风暴期可以把每帧预算提到 8 仍不洪起
/// worker 队列、不抢阅读器栅格化带宽——快滚期每帧 ≤8 张低清图先落位替代「第 N 页」
/// 占位，停滚后由 idle 档（`GRID_PREFETCH_INFLIGHT`=4）升级全清。风暴期只补「完全无图」
/// 页、已有任何图的页不碰。
pub const GRID_QUICK_PREFETCH_INFLIGHT: usize = 8;
// ---- 网格带宽预熟（本线 M1+T6）：worker 预熟由「整本单调游标」改为「以视口中心页为
// 核心的水平带宽」——近带全清+低清双档、中带仅低清、更远不预熟。view 每次进入网格/
// 卡宽变化/滚动重定中心时把几何（中心页 + 近/中带页区间）随 SetGridPrewarm 下发 worker。
// 两条锁死的几何不变式：
//  ① 近带（每侧 [`GRID_NBAND_ROWS`] 行）⊇ view 可视带+保留窗（GRID_ROW_BUFFER=2 +
//     GRID_KEEP_ROWS=2 → 每侧 ≥4 行）——「可视带永不失图」由 view keep_range 保纹理、
//      worker 近带保位图，回看零重栅；
//  ② 中带（每侧额外 [`GRID_MBAND_ROWS`] 行）仅低清——滚回中带命中即显、不再占全清内存。
// 内存落点推导（242p 长文档、A4、default 卡宽 140px、grid_zoom=4 档卡宽 560px → 2 列；
//   default/zoom1 约 6 列、列数随视口变，此处按 2 列示例口径）：
//   近带 ±4 行 = 9 行 × 2 列 = 18 页 × (全清 1.77MB + 低清 0.44MB ≈ 2.2MB) ≈ 40MB；
//   中带 ±6 行（中带外沿 ±10 行，中带仅 = 12 行）× 2 列 = 24 页 × 低清 0.44MB ≈ 10.6MB；
//   合计 ≈ 50MB（几十 MB 量级，且**与文档总页数无关**——242p 整本两档 ≈ 535MB 超
//   GRID_CACHE_FULL_DOC_MAX 256MB cap 触发 LRU 滑动窗/永不完成的负资产就是被本模型根治的
//   对象；scale_factor=2 + 9 列 HiDPI 退化档近带 ≈ 99MB+中带 26MB ≈ 125MB，仍远小于 256MB
//   cap、且同样有界不随页数增长，注释按 grid_zoom2/2 列主口径标 50MB）。
pub const GRID_NBAND_ROWS: usize = 4;
/// 网格**中带**行数（每侧，近带之外额外外扩的行数；中带总外沿 = 近+中 = ±10 行）。中带
/// 页仅预熟**低清**档（滚回即显、占内存小）；近带（±[`GRID_NBAND_ROWS`] 行）才预熟
/// 全清+低清双档。取 6：中带外沿 ±10 行 ≈ 停滚点外 4-5 屏的滚回覆盖（常规回看一步到位
/// 命中低清），配合近带 ±4 行（≈2 屏）让「滚回近/中带内命中不重渲」的可观测窗口覆盖
/// 一个大滚动回合；再大内存线性增长、无额外体验收益。
pub const GRID_MBAND_ROWS: usize = 6;
// ---- L1 滚动条快速跨页跳（直接送达落点，消灭拖完等救援的空白窗）----
/// 大跳判定阈值（页数，L1.1）：`ensure_window` 每帧比较当前可见中心页与上帧可见中心页，
/// 位移超过本值（MARGIN=3 + 走廊 ±2 已够不到的 6-8 页量级）即判定「大跳」→ 置 `jump_armed`
/// `jump_target=当前可见中心`，VeryFast 高速带据此对**落点页**满密度派发封面（而非纯平移
/// 零派发），配合 L2 的 `nav_gen` 世代直接送达落点，消灭「拖完停手后 EMA 0.7ⁿ 衰减
/// ~150-250ms 才重新调度」的空窗。取 7：介于普通一屏快滚（3-5 页）与滚动条/目录大跳（10+
/// 页）之间；太小会把普通快滚误判成大跳而每帧 `nav_gen++` 清空在途（浪费），太大会让
/// VeryFast 纯平移拖到停稳、落点页仍长期「加载中」。
pub const JUMP_PAGES_THRESHOLD: usize = 7;
/// 停稳快进检测的连续帧数 K（L1.3）：连续 K 帧滚动位移 < [`STOP_DETECT_PX`] → 速度**直落
/// Slow**（绕过 0.7ⁿ EMA 衰减），令落点封面立刻被既有 Slow/Idle 调度消费。取 3：滚轮骤停的
/// 前 1-2 帧惯性微移（1-2px）不误触；拖拽中手指微抖（单帧小位移）也不误触——需连续 3 帧
/// 才判定停稳。
pub const STOP_DETECT_FRAMES: u32 = 3;
/// R4 均匀降级「静态帧」阈值：可见页「组不齐 + 预算触硬顶」需连续多少**静态帧**才降级到
/// 均匀 0.5 底。取 3：与 [`STOP_DETECT_FRAMES`] 同量级——瓦片在途串行渲染的瞬时缺口、
/// 滚动静置前的动量帧不误降级；连续 3 帧静态仍不齐 = 结构性超预算 → 切均匀底
/// （宁均匀不格子、内存有界、无死锁）。
pub const DEGRADE_STATIC_FRAMES: u32 = 3;
/// 停稳快进检测位移阈值（px/帧，L1.3）：连续 [`STOP_DETECT_FRAMES`] 帧 |Δy| < 本值 → 判定停稳。
/// 取 2px：小于单个滚轮 notch（~1 行）的典型位移即为「停」；大于 2px 的持续滚动不误触。
pub const STOP_DETECT_PX: f32 = 2.0;
/// 缩放手势防抖帧数（S3）：`zoom_armed` 期间连续 [`ZOOM_DEBOUNCE_FRAMES`] 帧无新 Ctrl+滚轮
/// 缩放事件 → 清 `zoom_armed` 并强制 Slow，让常态调度 `schedule_tiles` 按**最终 cscale**
/// 一次性满密收口（在途旧档由既有 scale 守卫自动弃，无需 cancelRendering）。
/// 取 3：与 [`STOP_DETECT_FRAMES`] 同量级——滚轮事件流（~16ms/档）档间间隙不误收口，
/// 同时「松手后 ~50ms 内重新锐利」（3×16ms）贴合目标可观测行为；太小则缩放中某档间
/// 间隙也会误收口抢派满密（复利雾），太大会让松手后的收口延迟在体感之上（回到「加载中」）。
pub const ZOOM_DEBOUNCE_FRAMES: u32 = 3;
/// 缩放全程清晰（Folio 同款）**调度侧 master 开关**：`zoom_armed` 期间 Idle/Slow/Fast 分支
/// 按**当前 cscale** 满密派发（走 `schedule_tiles`，见 ensure.rs）而非只派 0.5 preview——
/// 缩放期屏显恒为「接近目标密度的满密位图」：每档满密 cover 到即上屏（`collect_cover_results`
/// 的 armed 守卫已删）、被下一档超车的走 S4 桥进 `prev_cover`（1/1.12≈0.89 密度比拉伸），
/// 撤销「0.5 preview 糊底」与「松手才满密、骤跳清晰」的墙。VeryFast+armed 仍走 preview
/// （高速纯平移零满密）+ 仅无底冷页兜底。
/// env `VUICK_PDF_ZOOM_FULL_DISPATCH` 显式存在时**优先于**本默认：`0`/`off` → armed 期回落
/// preview-only 旧行为（运行时 A/B 与回退，K93 姿势）；显式 `1` 仍可强制全量派发（K215）。
pub const ZOOM_FULL_DISPATCH_DEFAULT: bool = true;

/// [`ZOOM_FULL_DISPATCH_DEFAULT`] 的 env **解析纯函数**（K215：判别只锁解析源头值）：
/// 未设置 → `None`（回落默认常量）；设置 `0` / `off`（大小写不敏感）→ `Some(false)`；
/// 其它任意值（含 `1` / `on` / 杂串）→ `Some(true)`（显式开）。
pub fn zoom_full_dispatch_from_env_value(v: Option<&std::ffi::OsStr>) -> Option<bool> {
    let v = v?.to_str()?.trim();
    if v == "0" || v.eq_ignore_ascii_case("off") {
        Some(false)
    } else {
        Some(true)
    }
}

/// armed 期是否走满密派发（默认 on）：env `VUICK_PDF_ZOOM_FULL_DISPATCH` 存在时优先，
/// 未设置回落 [`ZOOM_FULL_DISPATCH_DEFAULT`]。进程内 OnceLock 缓存（只读 env 一次）。
pub fn zoom_full_dispatch_enabled() -> bool {
    let from_env = *ZOOM_FULL_DISPATCH_ENV_CACHE.get_or_init(|| {
        zoom_full_dispatch_from_env_value(std::env::var_os("VUICK_PDF_ZOOM_FULL_DISPATCH").as_deref())
    });
    from_env.unwrap_or(ZOOM_FULL_DISPATCH_DEFAULT)
}

/// [`zoom_full_dispatch_enabled`] 的 env 结果缓存（OnceLock）：进程内只读 env 一次。
static ZOOM_FULL_DISPATCH_ENV_CACHE: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
/// 缩放收口瓦片**一次性出清**预算（S5/E）：防抖到期收口帧对 `cur>4` 页（cap 截断、纯瓦片
/// 供给）把单一 [`TILE_INFLIGHT`]=6 临时抬到本值，可见瓦片一次入队 → 高倍收口不再
/// 3-6 帧逐片雾窗。只抬**在途**不增驻留（`TILE_CACHE_BYTES` 不变，worker 串行渲染仍为
/// 墙钟界）。取 16：> 常规 TILE_INFLIGHT 4 倍、覆盖 2K 视口典型可见片数（6~20）大部；
/// 再多单帧洪入 worker FIFO 对「中心页先锐」无边际收益、反而挤掉后续常态节流。普通滚动
/// 不触发（仅 `zoom_armed` 清空的当帧置位）。
pub const SETTLE_TILE_BURST_MAX: usize = 16;
/// 封面密度**等效上限**（D cap 刀刃稳健化）：`render_scale` 落在 `[COVER_SCALE_CAP,
/// 本值]` 区间时，即便被 [`COVER_SCALE_CAP`] 截断（cover 4.0 vs scale 4.06 ≈98.8% 密度、
/// 1.5% 内视觉无差）也视为「同密度 cover-served」——消除 ×1.12 f32 不幂等在 4.0±1 档
/// 两侧落在 cover(锐) vs 瓦片雾窗(糊) 两翼的**时锐时糊**翻转。取 4.06：比 cap 高 1.5%，
/// 恰好包住「一档 1.12 链」在 cap 邻域的落点离散；更高则高倍页过早用 cap 封面顶 1:1 瓦片
/// （清晰度损失越过可感知线）。仅影响「是否派瓦片/是否视为同密度」的判定，不升 cap 本身。
pub const COVER_DENSITY_EPS_ZOOM: f32 = 4.06;
/// 走廊窗口随速度扩大的上限（页，L3.2）：M(v)=clamp(round(v/平均页高)+1, [`PREFETCH_COVER_MARGIN`],
/// 本值)，高速平移（VeryFast，单帧穿越 4+ 页）期走廊不可能只用 [vis±2] 盖住 → 按速度把滑窗
/// 拉大、滑窗 [vis±M(v)]。预算仍由 [`PREFETCH_COVER_BUDGET_BYTES`]=40MB LRU 封顶、
/// [`PRE_FETCH_COVER_INFLIGHT`]=2/帧 跨帧消化，扩张只影响「先派哪个/先逐哪个」，不改变总预算。
/// 取 8：0.5 密度 A4 ~2.6-5MB/页、40MB 可驻留 8-15 页，[vis±8]=17 窗口按距中心近远排序
/// 「近的先派」，预算先覆盖最可能滚到的一圈；idle 速度≈0 时 M 回落基线 2，既有多测语义不变。
pub const PREFETCH_COVER_MARGIN_MAX: usize = 8;
/// 方向感知逐出（L3.3）的「回退侧驻留加成」（页数）：`evict_prefetch_covers` 的排序键
/// `dist − bonus`，本加成只给「当前滚动方向回退侧、且在走廊窗内」的近期过页面——保这些
/// 退位页的廊封面驻留（滚回瞬间有底图，不落「加载中」）。取 2 = [`PREFETCH_COVER_MARGIN`]：
/// 只影响**同距离内的竞争顺序**，不改变任何预算/驻留计数（回退侧同距离页比远侧多驻留 2 名
/// 的量级），既有内存护栏恒成立。
pub const PREFETCH_RETURN_SIDE_BONUS: usize = 2;
// ---- 批S1 阅读模式 Fast 带滚动风暴 never-start（滚走页封面不派发/不渲）----
/// Fast 带封面派发/在途驻留的**视野 horizon**（页，相对当前可见中心）：持续快速拖动（Fast 带，
/// 每帧 ~0.2-0.5 页）时，只允许「距当前可见中心 ≤ 本值」的页派封面/留在在途队列——更远的已
/// 滚走页**不进队**（never-start，`schedule_fast_covers` 的窗收窄 + 在途驻留剪枝），而不是进队后
/// 被 worker 渲染成浪费（对照 Folio：work for scrolled-away simply never started）。
///
/// 取值依据（241 页 image 长档、视口 ≈ 1 页高）：视口可见带 ≈ 1 页，封面窗本就只覆盖
/// 「可见页 + 滚动方向前瞻 1 页」，故本值须 ≥ 2 才不割断 Fast 带正常封面流（`schedule_fast_covers`
/// 的封面窗内最大离中心距离 ≈ 1.5-2 页）；再留 1 页余量给「在途渲染未完、中心已前移」的页
/// （剪枝不误伤正在渲的可见页封面）。取 3：完整覆盖正常封面窗（≥2）+ 1 页余量。
/// 世代 drop 的 dequeue 兜底不在逐 horizon 步进（实测逐 horizon 步进每步回补全窗在途 →
/// disp 24→224 churn），而由 [`crate::pdf::view::tiles::step_nav_gen`] 在「进入/落出快速带」
/// 两个边界各步进一次承担（见 `ensure.rs`）。
pub const FAST_COVER_HORIZON_PAGES: usize = 3;
