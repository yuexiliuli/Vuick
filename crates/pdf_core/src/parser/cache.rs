//! worker 侧「未着色原图」raw 缓存条目与预算簇（[`RawEntry`] + `cache_raw` + 预算查询）。
//!
//! raw 缓存语义：**单真值 = 未着色 bgra**；切档（`SetRecolor`）只对缓存内原图重跑
//! `apply_recolor` 现算新着色副本回传刷新可见区，不失效缓存槽、不重调 pdfium 栅格。
//! 预算 = [`config::pdf::RAW_CACHE_BYTES`]（高倍可见集的 3×封面 + 瓦片镜像），超支回收
//! **最久未用（LRU）**；测试可经 [`set_raw_cache_budget_for_test`] 压到极小钉死逐出预期。
//! 批G3-P1b 多 tab 全局封顶：[`enforce_raw_global_budget`] 在 worker 每次写缓存的渲染后
//! 收口「所有文档 raw 总和 ≤ [`config::pdf::RAW_CACHE_GLOBAL_BYTES`]」，且每文档保底
//! [`config::pdf::RAW_CACHE_DOC_FLOOR_BYTES`]（不因别 tab 被饿死）。
//!
//! 跨簇可见性（模块重组）：`RawEntry` 由 `render`（finalize_render 构造/读取）与根 `run`
//! （4.5 重着色刷新按 key 查缓存）直接读写字段 → 结构+字段升 `pub(crate)`；`cache_raw` 由
//! `render::finalize_render` 调用、`raw_cache_touch` 由 `finalize_render` 命中分支调用、
//! `enforce_raw_global_budget` 由根 `run` 的 Render/RenderTile 出口调用 → 均 `pub(crate)`。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{DocId, RawKind};

/// worker 侧「未着色原图」缓存条目（单真值 = raw bgra；切档重着色由 raw 现算现发）。
/// 与 view 层 [瓦片 key=(row,col) / 封面单槽 / 中清 / 缩略] 同构键控，另存密度标尺
/// `scale` 与几何，供重着色刷新回传后 view 侧按原几何替换显示位图。
pub(crate) struct RawEntry {
    pub(crate) kind: RawKind,
    pub(crate) page: usize,
    pub(crate) row: u32,
    pub(crate) col: u32,
    pub(crate) x0: u32,
    pub(crate) y0: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) full_w: u32,
    pub(crate) full_h: u32,
    pub(crate) scale: f32,
    pub(crate) bgra: Vec<u8>,
}

impl RawEntry {
    /// 跨可见性（模块重组）：`parser/tests.rs` 引用（缓存预算账目求和）→ 升 `pub(crate)`。
    pub(crate) fn bytes(&self) -> u64 {
        self.bgra.len() as u64
    }
}

/// 测试覆盖（仅 `#[cfg(test)]`）：raw 缓存预算的进程级覆盖——`set_raw_cache_budget_for_test`
/// 可把预算压到极小（如 2MB）以钉死「48MB 预算紧张 → 首可视页封面被逐出 → 切档部分
/// 刷新」的预期行为（WARN-2 专项测试）。0 = 用生产常量 [`config::pdf::RAW_CACHE_BYTES`]。
/// 须像门控/曲线一样持 pdfium 全局串行锁时设置、测试结束还原（同 K28 并发纪律）。
/// 跨 crate 可见性：静态恒编译（仅 `raw_cache_budget` 的 `#[cfg(test)]` 分支读它，生产惰性），
/// 三个钩子取消 `#[cfg(test)]` 供主 crate `pdf` 测试模块直接经重导出调用（非测试构建下惰性）。
static RAW_CACHE_BUDGET_OVERRIDE: AtomicU64 = AtomicU64::new(0);
#[doc(hidden)]
pub fn set_raw_cache_budget_for_test(v: u64) {
    RAW_CACHE_BUDGET_OVERRIDE.store(v, Ordering::Relaxed);
}
#[doc(hidden)]
pub fn raw_cache_budget_override() -> u64 {
    RAW_CACHE_BUDGET_OVERRIDE.load(Ordering::Relaxed)
}
/// 当前 raw 缓存预算：测试覆盖非 0 → 用它（极小值钉死逐出行为）；默认生产常量。
#[doc(hidden)]
pub fn raw_cache_budget() -> u64 {
    #[cfg(test)]
    {
        let o = RAW_CACHE_BUDGET_OVERRIDE.load(Ordering::Relaxed);
        if o != 0 {
            return o;
        }
    }
    config::pdf::RAW_CACHE_BYTES
}

/// 把本轮栅格化的**未着色原图**写入文档 raw 缓存（预算超支时回收**最久未用**）。
/// **LRU 语义（批G3-P1b，替代旧 FIFO）**：Vec 队尾 = 最近使用（MRU）、队首 = 最久未用
/// （LRU）。命中（同 key 同密度同尺寸）/ 替换（同 key 异密度）/ 新建都视作一次使用并挪到
/// 队尾；预算超支从队首逐最久未用——防「首可视/近期页封面反被先逐、滚回/切档即重栅」。
/// worker 侧看不到 view 的视口信息，但「近期=可见」的近似已由使用序覆盖，无需 keep-window。
/// 同 key（kind/页/格号）同密度同尺寸 → 复用既有原图、不重复占用，返回 `false`（调用方
/// 仍可用本轮刚栅格化的同内容 raw 作着色出口）；其余情况写入/替换并返回 `true`。
/// `budget` = 该缓存的字节预算（生产传 [`config::pdf::RAW_CACHE_BYTES`]；测试可传极小值
/// 验证逐出行为，K27 证据入仓）。O(n) 挪动/扫描仅在小预算（48MB 级 ≈ 几十条）下发生，
/// 单文档缓存规模有界，非渲染热路径。
///
/// 跨簇可见性（模块重组）：`render::finalize_render` 调用 → 升 `pub(crate)`。
pub(crate) fn cache_raw(cache: &mut Vec<RawEntry>, entry: RawEntry, budget: u64) -> bool {
    let key_same = |e: &RawEntry| {
        e.kind == entry.kind && e.page == entry.page && e.row == entry.row && e.col == entry.col
    };
    if let Some(i) = cache.iter().position(|e| key_same(e)) {
        if (cache[i].scale - entry.scale).abs() <= 1e-4
            && cache[i].w == entry.w
            && cache[i].h == entry.h
        {
            // 同密度同尺寸：内容必然一致，复用既有 raw（不重复占内存）；命中挪到队尾（LRU bump）。
            if i + 1 != cache.len() {
                let e = cache.remove(i);
                cache.push(e);
            }
            return false;
        }
        cache.remove(i); // 密度/尺寸已变 → 旧条目过期，替换（下面 push 新的到队尾 = 最近使用）
    }
    cache.push(entry);
    // 预算收敛：超支时回收最久未用（队首 = 最久未用；单文档缓存规模有界，O(n) 扫足够）。
    let mut over: i64 = cache.iter().map(RawEntry::bytes).sum::<u64>() as i64 - budget as i64;
    while over > 0 && !cache.is_empty() {
        over -= cache.remove(0).bytes() as i64;
    }
    true
}

/// 命中 bump（LRU 使用序，批G3-P1b）：把 `(kind, page, row, col)` 条目挪到队尾（最近使用）。
/// 服务 `finalize_render` 的「重渲同格已缓存同密度」分支——重渲同格 = 再次使用（可见/近期），
/// 若不 bump 会被当成最先写入的最旧条目先逐出。找不到（已被逐出 / 未缓存）则静默无操作。
///
/// 跨簇可见性（模块重组）：`render::finalize_render` 命中分支调用 → 升 `pub(crate)`。
pub(crate) fn raw_cache_touch(
    cache: &mut Vec<RawEntry>,
    kind: RawKind,
    page: usize,
    row: u32,
    col: u32,
) {
    if let Some(i) = cache
        .iter()
        .position(|e| e.kind == kind && e.page == page && e.row == row && e.col == col)
    {
        if i + 1 != cache.len() {
            let e = cache.remove(i);
            cache.push(e);
        }
    }
}

/// 多 tab 全局预算收敛（worker 侧，批G3-P1b）：所有文档 raw 字节总和 > `global` 时，从
/// 「当前字节量 > `floor` 且用量最大」的文档逐最久未用条目，循环到总和回到 `global` 内；
/// 任一文档都不被逐到 ≤ `floor` 之下（floor 保底 = 该 tab 的可见集不被别的 tab 饿死）。
/// 语义取舍：选「用量最大」的 doc 逐出 + 每 doc 内逐 LRU 队首，即等效于跨 doc 的
/// 近用优先（避免为边际收益维护跨 doc 全局 LRU 排序/状态机）；某单条目超 floor 被整条
/// 逐出而低于 floor 属可接受（全局上限优先于 floor 软边界）。全部文档都已被逐到 floor
/// 仍超支 → 停止并接受超支（病态超多 tab 场景的软边界）。
///
/// 调用时机：worker 完成一次**会写 raw 缓存的**渲染（Render/RenderTile）后；每次调用
/// 付一次 O(总条目) 的总和扫描（单文档 48MB 级、有界，文档数通常 ≤ 几个，≈ 几十条
/// 的 `bgra.len()` 求和，微秒级，可接受）；**逐出循环**只在真的超全局预算时才跑——超出
/// 才有 O(条目) 的 `remove(0)`，非每次渲染付逐出成本。
///
/// 跨簇可见性（模块重组）：根 `run` 调用 → 升 `pub(crate)`。
pub(crate) fn enforce_raw_global_budget(
    raw_cache: &mut HashMap<DocId, Vec<RawEntry>>,
    global: u64,
    floor: u64,
) {
    let mut caches: Vec<(&mut Vec<RawEntry>, DocId)> =
        raw_cache.iter_mut().map(|(id, v)| (v, *id)).collect();
    enforce_raw_global_budget_slices(&mut caches, global, floor);
}

/// [`enforce_raw_global_budget`] 的「&mut 切片」核心（D2 方案包 B 新增）：把每个文档的 raw
/// 缓存投影成 `(cache, doc_id)` 对遍历。raw 缓存单值化后内嵌 per-doc `DocState`，worker 不再
/// 持有独立的 `HashMap<DocId, Vec<RawEntry>>`——`WorkerState` 用它喂本函数，同一套收敛算法
/// 供 map 版（纯函数测试）与 worker 版共用，杜绝算法两份实现。
pub(crate) fn enforce_raw_global_budget_slices(
    caches: &mut [(&mut Vec<RawEntry>, DocId)],
    global: u64,
    floor: u64,
) {
    fn doc_bytes(v: &[RawEntry]) -> u64 {
        v.iter().map(RawEntry::bytes).sum()
    }
    let mut total: u64 = caches.iter().map(|(v, _)| doc_bytes(v)).sum();
    while total > global {
        // 选「字节 > floor 且用量最大」的文档逐出（逐到 floor 为止）。
        let mut target: Option<usize> = None;
        let mut target_bytes = 0u64;
        for (i, (v, _)) in caches.iter().enumerate() {
            let bytes = doc_bytes(v);
            if bytes > floor && (target.is_none() || bytes > target_bytes) {
                target = Some(i);
                target_bytes = bytes;
            }
        }
        match target {
            Some(i) => {
                let v = &mut caches[i].0;
                let dropped = v.remove(0).bytes();
                total = total.saturating_sub(dropped);
            }
            None => break, // 全部 ≤ floor：再逐会饿死其余 tab → 接受超支（软边界）
        }
    }
}
