//! 编辑区内查找（Ctrl+F / F3 / Shift+F3）：find 状态机 / 匹配表 / 导航。
//!
//! 与视图的边界（职责清晰，禁止把逻辑堆进 view）：本模块只维护「查询词、匹配表、
//! 当前命中、上限截断、缓存键」等**纯状态与纯函数**；绘制高亮层、输入框接线、防抖
//! 调度全部在 view 层（[`crate::view::mod`] / [`crate::view::render`]）。
//!
//! 坐标约定：匹配表用 UTF-8 **字节偏移**（与 [`Buffer`] 全链路一致）。中文/emoji 的
//! 串位风险由「逐行 slice + 行首字节偏移累加」天然消除——行内匹配始终落在字符边界上，
//! 与光标/选区/滚动共用同一套字节坐标，无需额外 UTF-16 换算。
//!
//! 语义要点（对齐行为表）：
//! - 默认**字面文本查找**（`regex::escape` 转义）+ **忽略大小写**；[`FindOptions`]
//!   可切**正则模式**与**大小写敏感**（开关字段已就位，UI 接线在 slice B）；
//! - **非重叠**匹配（正则 `find_iter` 天然向前推进）；
//! - 匹配上限 [`FIND_MATCH_CAP`]：到上限**立即停止收集**（先收满/到限即刷新的「首 N 个
//!   快显」），状态显示截断版「i/N+」，导航只在上限内回绕；
//! - 文本插删 / 撤销重做后按 `(buffer 版本, 查询词)` 失效重算（防抖同一条路径）；
//! - 光标移动不重算匹配表（缓存只随版本/词失效），只重定位当前命中。

use std::borrow::Cow;
use std::ops::Range;

use ropey::Rope;

use crate::buffer::Buffer;

/// 匹配收集上限：达到即停止收集（`capped=true`），导航只在上限内回绕。
/// 200 = 首屏高频查询的实用上限：再多匹配对「跳下一个」无增益且拖慢收集/内存/绘制。
pub const FIND_MATCH_CAP: usize = 200;

/// 全文桶密度画像的**固定桶数**（大档后台全扫时把「文档行范围」按此分桶，每桶记录
/// 命中数）：有界、与文档大小无关（126MB / 3.29M 行也仅 256 个标记，内存/绘制 O(1)）。
/// 取 256：桶足够粗，高频词「全部落档首」时桶分布仍能覆盖整条轨道（治概览标尺
/// 聚顶不可见）；再密（1024）只增加标记数、对轨道像素（~几百 px）无增益。
pub const FIND_BUCKETS: usize = 256;

/// [`scan_matches_full`] 的**全档扫描产物**（大档后台路径用）：前 ≤cap 匹配（供高亮/
/// 导航/状态）+ 全文**精确**命中总数 + 全文桶密度画像。
#[derive(Debug, Clone, PartialEq)]
pub struct FindScanResult {
    /// 前 ≤cap 个命中的字节区间（升序、非重叠；`capped` 时只含前 cap 个）。
    pub matches: Vec<Range<usize>>,
    /// 是否因命中总数超过 cap 而截断（`matches` 未含全部命中）。
    pub capped: bool,
    /// 全文**精确**命中总数（即使 `capped` 也精确：扫描到 EOF 才最终计数）。
    pub total: usize,
    /// 全文桶密度画像：固定 [`FIND_BUCKETS`] 桶，桶 `b` 覆盖文档行
    /// `[b·lines/N, (b+1)·lines/N)`，值 = 该行范围命中数。有界；无命中桶为 0。
    pub buckets: Vec<u32>,
    /// 桶划分覆盖的文档行数（= 全文行数；供桶中心行 ↔ 轨道占比 t 换算）。
    pub bucket_lines: usize,
}

/// find 匹配选项（引擎侧纯状态；UI 接线在 slice B，本切片只做引擎与纯逻辑）。
///
/// `cap: None` = 不设限（收集全部命中）；`Some(n)` = 只收前 n 个**非重叠**命中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindOptions {
    /// 正则模式：`true` = query 原样编译（不转义、支持正则语法）；
    /// `false` = 字面量（`regex::escape` 转义）。
    pub regex: bool,
    /// 大小写敏感：`true` = 区分大小写；`false` = 忽略大小写（现状语义）。
    pub case_sensitive: bool,
    /// 整词匹配：`true` = 每个命中做词边界后滤（对齐 Monaco `isValidMatch`；
    /// 分隔符 = 编辑器既有 `movement::is_word_char`，非 `\b`）；literal 与 regex、
    /// 同步与后台同源。默认 `false` = 子串匹配（现状语义）。
    pub whole_word: bool,
    /// 匹配上限：`None` 全收集；`Some(n)` = 收满 `n` 个即停。
    pub cap: Option<usize>,
}

impl Default for FindOptions {
    /// 默认 = 现状：字面量 + 忽略大小写 + 子串匹配 + [`FIND_MATCH_CAP`] 上限截断。
    fn default() -> Self {
        Self {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: Some(FIND_MATCH_CAP),
        }
    }
}

/// 编辑区查找状态机（per-`CodeEditor` 一份；CodeEditor 本身 per-tab → find 状态随 tab
/// 实体独立释放，切换/关闭 tab 无残留高亮/句柄）。
#[derive(Default)]
pub struct FindOverlay {
    /// find 条是否打开（编辑区顶部浮层）。
    pub open: bool,
    /// 是否绘制高亮（Esc 关条 → false；F3 复用导航会重新拉起）。
    pub visible: bool,
    /// 当前查询词（与输入框文本同步；Esc 关条后保留供 F3 复用）。
    pub query: String,
    /// 最近一次查询（每次成功收集后更新；F3 无此则不动）。
    pub last_query: String,
    /// 正则模式开关（默认 `false` = 字面量匹配；UI 接线在 slice B）。
    pub regex: bool,
    /// 大小写敏感开关（默认 `false` = 忽略大小写；UI 接线在 slice B）。
    pub case_sensitive: bool,
    /// 整词匹配开关（默认 `false` = 子串匹配；`true` = 词边界后滤，对齐 Monaco
    /// `isValidMatch`。UI 接线在 slice B）。
    pub whole_word: bool,
    /// 匹配表（全文字节区间，升序、非重叠）；达到上限时只含前 [`FIND_MATCH_CAP`] 个。
    pub matches: Vec<Range<usize>>,
    /// 当前命中在 `matches` 的下标。
    pub current: Option<usize>,
    /// 是否因达到上限而截断（状态显示截断版「i/N+」）。
    pub capped: bool,
    /// 匹配表对应的 buffer 版本（文本插删/撤销重做后失效重算）。
    pub matches_version: u64,
    /// 匹配表对应的查询词（与 `query` 一致性判别，防「同版本不同词」命中旧表）。
    pub matches_query: String,
    /// 匹配表对应的正则开关（`land` 时快照；开关变了 → 匹配表失效重算）。
    pub matches_regex: bool,
    /// 匹配表对应的大小写开关（同 `matches_regex`）。
    pub matches_case_sensitive: bool,
    /// 匹配表对应的整词开关（`land` 时快照；开关变了 → 匹配表失效重算）。
    pub matches_whole_word: bool,
    /// 防抖任务代号（过期任务落地被丢弃，陈旧结果不覆盖新输入）。
    pub scan_epoch: u64,
    /// 待重算标记（输入/编辑置位，统一刷新路径消费）。
    pub dirty: bool,
    /// 大档后台扫描**在途**标记：异步扫描启动置 true、任一落地（A/B）或关条置 false。
    /// 在途且 `matches` 为空时 status 显示「扫描中…」而非「无匹配」（防「稀有词扫到尾
    /// 前误报 0 命中」的观感误导）；见 [`Self::status`]。
    pub scanning: bool,
    /// 全档**精确**命中总数：`Some(n)` = 大档后台**全扫**（即使命中超上限也精确，
    /// 状态显示 `i/精确N`）；`None` = 小档同步 cap 截断路径（状态保持既有
    /// 「i/N+」语义）。见 [`Self::status`]。
    pub total: Option<usize>,
    /// 全档桶密度画像（固定 [`FIND_BUCKETS`] 桶，见 [`FindScanResult::buckets`]）：
    /// 仅大档后台全扫产出；小档同步路径恒空 → 概览标尺走既有逐条 individual
    /// marker（零回归，`overview_ruler_marks_find_hits` 等既有测试仍绿）。
    pub buckets: Vec<u32>,
    /// 桶画像覆盖的文档行数（全文行数；供桶中心行 → 轨道占比 t 换算）。0 = 无画像。
    pub bucket_lines: usize,
    /// 最近一次成功落地的**完整结果缓存**（匹配表 + 精确 total + 桶画像 + 对应
    /// `(版本, 词, 开关)` 快照）。`close_bar` 清空展示字段但**保留本缓存**：同词重开/
    /// F3 时 `restore_cached` 零扫描恢复（免重扫、不出「扫描中」）；变词/编辑/开关变化
    /// 按快照不匹配自然失效（缓存键 = `CachedFindResult` 的 (版本, 词, 开关) 字段）。
    pub cached_result: Option<CachedFindResult>,
}

/// [`FindOverlay::cached_result`] 的缓存条目：一次成功落地的完整结果 + 其对应的快照键。
/// `restore_cached` 仅在 `(buffer_version, query, 开关)` 全部一致时才恢复——任何失效源
/// （编辑/改词/开关翻转）变化即拒绝，保证恢复结果与当前输入严格同源。
#[derive(Debug, Clone)]
pub struct CachedFindResult {
    /// 结果对应的 buffer 版本（失效键之一：文本插删后拒绝恢复）。
    pub buffer_version: u64,
    /// 结果对应的查询词（失效键之一：改词后拒绝恢复）。
    pub query: String,
    /// 结果对应的正则开关（失效键之一）。
    pub regex: bool,
    /// 结果对应的大小写开关（失效键之一）。
    pub case_sensitive: bool,
    /// 结果对应的整词开关（失效键之一）。
    pub whole_word: bool,
    /// 匹配表（前 ≤cap 个，升序非重叠）。
    pub matches: Vec<Range<usize>>,
    /// 是否截断（`matches` 未含全部命中）。
    pub capped: bool,
    /// 精确命中总数（`None` = 小档 cap 截断路径未全扫）。
    pub total: Option<usize>,
    /// 全档桶密度画像（大档全扫产；小档空）。
    pub buckets: Vec<u32>,
    /// 桶画像覆盖的文档行数。
    pub bucket_lines: usize,
}

impl FindOverlay {
    /// 是否处于「可绘制高亮」态（关条/无匹配/旧结果失效 → false，零绘制开销）。
    pub fn is_active(&self, buffer_version: u64) -> bool {
        self.visible && !self.matches.is_empty() && self.matches_current(buffer_version)
    }

    /// 计数文案（紧凑卡片版）：`i/N` / `无匹配` / `i/N+`（`N+` = 达到
    /// [`FIND_MATCH_CAP`] 上限截断，总数为 N 而实为更多）/ `扫描中…`（大档后台
    /// 扫描在途且尚无任何命中落地——防「搜什么都无匹配」的假象）。
    pub fn status(&self, buffer_version: u64) -> String {
        // 当前命中序（1 基）：`current` 越界（人工构造/陈旧）时退回 1，防显示越界序。
        let i = self
            .current
            .filter(|c| *c < self.matches.len())
            .map(|c| c + 1)
            .unwrap_or(1);
        // 匹配新鲜度守卫：matches 与当前 `(query, 版本, 开关)` 不一致（在途/已失效）
        // 且还有旧结果可显 → **不把旧 matches 冒充当前结果**，统一「扫描中…」。
        if !self.matches_current(buffer_version) && !self.matches.is_empty() {
            return "扫描中…".to_string();
        }
        // 扫描在途且结果未落地（matches 空）→ 明确「扫描中…」，绝不报「无匹配」。
        if self.scanning && self.matches.is_empty() {
            return "扫描中…".to_string();
        }
        // 大档后台全扫：`total` 已精确（即使命中超上限也「全扫则给精确 N」，
        // 需求「status 精确」）。无命中 → 仍显示「无匹配」。
        if let Some(total) = self.total {
            if self.matches.is_empty() {
                "无匹配".to_string()
            } else {
                format!("{i}/{total}")
            }
        } else if self.capped {
            format!("{i}/{}+", FIND_MATCH_CAP)
        } else if self.matches.is_empty() {
            "无匹配".to_string()
        } else {
            format!("{i}/{}", self.matches.len())
        }
    }

    /// 打开 find 条：如果当前无查询词则带入最近一次查询（有则保持已输入内容）。
    pub fn open_bar(&mut self) {
        self.open = true;
        self.visible = true;
        if self.query.is_empty() {
            self.query.clone_from(&self.last_query);
        }
        self.current = None;
        self.dirty = true;
    }

    /// 关闭 find 条：移除全部高亮、清空匹配表，但**保留 `last_query`** 供 F3/Shift+F3 复用。
    pub fn close_bar(&mut self) {
        self.open = false;
        self.visible = false;
        self.matches.clear();
        self.current = None;
        self.capped = false;
        self.dirty = false;
        // 大档后台产物一并清空（关条后不得残留 total/桶画像；后台扫描落地另有
        // open/visible 守卫拒落，见 find_goto `start_find_background`）。
        self.total = None;
        self.buckets.clear();
        self.bucket_lines = 0;
        self.scanning = false;
    }

    /// 输入词变化 / buffer 编辑失效：只置脏 + 起新代号（统一刷新路径重建匹配，
    /// 一处脏标记，不散点直调重算）。
    pub fn invalidate(&mut self) {
        self.dirty = true;
        self.current = None;
        self.scan_epoch = self.scan_epoch.wrapping_add(1);
    }

    /// 取走一次「防抖已到期」的扫描请求：返回其代号（调用方据此判定落地是否过期）。
    pub fn take_scan_request(&mut self) -> Option<u64> {
        if self.dirty {
            self.dirty = false;
            Some(self.scan_epoch)
        } else {
            None
        }
    }

    /// 落地一批匹配（在给定 buffer 版本 + 查询词下）：替换匹配表并定位当前命中。
    /// `focus_first` = true（输入后首扫）时把首个匹配设为当前。
    /// 本入口 = **小档同步 cap 截断路径**：`total`/`buckets` 一律清空（大档后台全扫
    /// 才产精确总数与桶画像，走 [`Self::land_detailed`]），保证小档行为零回归。
    pub fn land(
        &mut self,
        buffer_version: u64,
        query: String,
        matches: Vec<Range<usize>>,
        capped: bool,
        focus_first: bool,
    ) {
        self.total = None;
        self.buckets.clear();
        self.bucket_lines = 0;
        self.scanning = false; // 任一结果落地 → 结束「扫描中…」在途态
        self.matches = matches;
        self.capped = capped;
        self.matches_version = buffer_version;
        self.matches_query.clone_from(&query);
        // 快照落地时的开关状态：此后任一开关变化 → `fresh_for` 判失效重算，防「旧开关命中新表」。
        self.matches_regex = self.regex;
        self.matches_case_sensitive = self.case_sensitive;
        self.matches_whole_word = self.whole_word;
        self.last_query.clone_from(&query);
        self.visible = true;
        self.current = if focus_first && !self.matches.is_empty() {
            Some(0)
        } else {
            self.current.filter(|c| *c < self.matches.len())
        };
        // 快照进缓存（空查询不缓存）：同词重开/F3 可零扫描恢复。
        self.cache_current();
    }

    /// 落地一批**大档后台全扫**产物（`[`FindScanResult`]`）：匹配表 + 精确总数 + 桶画像。
    /// `total`/`buckets` 由状态 → 精确 status / 概览标尺密度画像消费。
    pub fn land_detailed(
        &mut self,
        buffer_version: u64,
        query: String,
        matches: Vec<Range<usize>>,
        capped: bool,
        total: usize,
        buckets: Vec<u32>,
        bucket_lines: usize,
        focus_first: bool,
    ) {
        // 先走基础落地（其清零 total/buckets——小档同步路径语义），随后覆写大档产物。
        self.land(buffer_version, query, matches, capped, focus_first);
        self.total = Some(total);
        self.buckets = buckets;
        self.bucket_lines = bucket_lines;
        // 覆写 total/桶后再快照缓存（否则缓存只含 `land` 的清零态）。
        self.cache_current();
    }

    /// 匹配表与当前 `(query, 版本, 开关)` 是否一致（**不检查 dirty**：同词 A→B 后台
    /// 升级 / 重开恢复期间肉眼可见的结果应保持展示，不加闪烁）。失效键 = 版本 / 词 /
    /// 正则 / 大小写 / 整词开关任一变化——任一变化即「旧结果」，不冒充当前结果。
    fn matches_current(&self, buffer_version: u64) -> bool {
        self.matches_version == buffer_version
            && self.matches_query == self.query
            && self.matches_regex == self.regex
            && self.matches_case_sensitive == self.case_sensitive
            && self.matches_whole_word == self.whole_word
    }

    /// 快照当前结果进 [`Self::cached_result`]（`land`/`land_detailed` 末尾调用；
    /// 空查询不缓存——空态重开无需恢复）。缓存只增单条、随下次落地覆盖，无泄漏。
    fn cache_current(&mut self) {
        if self.query.is_empty() {
            self.cached_result = None;
            return;
        }
        self.cached_result = Some(CachedFindResult {
            buffer_version: self.matches_version,
            query: self.matches_query.clone(),
            regex: self.matches_regex,
            case_sensitive: self.matches_case_sensitive,
            whole_word: self.matches_whole_word,
            matches: self.matches.clone(),
            capped: self.capped,
            total: self.total,
            buckets: self.buckets.clone(),
            bucket_lines: self.bucket_lines,
        });
    }

    /// 同词重开/关条后 F3：若缓存仍对应当前 `(版本, 词, 开关)` 且当前 matches 为空，
    /// 从缓存**零扫描**恢复展示结果（匹配表 + 精确 total + 桶画像 + 定位首个），
    /// 避免重开同词触发整档重扫（大档原子扫秒级、「重开直接可交互」）。返回是否恢复。
    pub fn restore_cached(&mut self, buffer_version: u64) -> bool {
        let Some(c) = self.cached_result.clone() else {
            return false;
        };
        // 缓存键与当前输入严格一致才恢复；任一失效源变化（编辑/改词/开关）→ 拒绝、
        // 走正常重扫。
        if c.buffer_version != buffer_version
            || c.query != self.query
            || c.regex != self.regex
            || c.case_sensitive != self.case_sensitive
            || c.whole_word != self.whole_word
        {
            return false;
        }
        if !self.matches.is_empty() {
            return false; // 已有展示结果（在途/新落地）→ 不覆盖
        }
        self.matches = c.matches;
        self.capped = c.capped;
        self.total = c.total;
        self.buckets = c.buckets;
        self.bucket_lines = c.bucket_lines;
        self.matches_version = c.buffer_version;
        self.matches_query = c.query;
        self.matches_regex = c.regex;
        self.matches_case_sensitive = c.case_sensitive;
        self.matches_whole_word = c.whole_word;
        self.scanning = false;
        self.visible = true;
        self.current = if self.matches.is_empty() {
            None
        } else {
            Some(0)
        };
        true
    }

    /// 匹配表与给定 `(buffer 版本, 查询词)` 是否一致（失效判定）：版本 / 词 / 正则开关 /
    /// 大小写开关任一变化（或置脏）都视为失效，需要重算。
    pub fn fresh_for(&self, buffer_version: u64, query: &str) -> bool {
        !self.dirty
            && self.matches_version == buffer_version
            && self.matches_query == query
            && self.matches_regex == self.regex
            && self.matches_case_sensitive == self.case_sensitive
            && self.matches_whole_word == self.whole_word
    }

    /// 下一个 / 上一个匹配（跨循环回绕）；无匹配返回 `None`（不动作、不回绕）。
    /// 返回 `(新当前下标, 匹配起点字节)`。
    pub fn step(&mut self, next: bool) -> Option<(usize, usize)> {
        let n = self.matches.len();
        if n == 0 {
            self.current = None;
            return None;
        }
        let cur = self.current.unwrap_or(0);
        let idx = if next {
            (cur + 1) % n
        } else {
            (cur + n - 1) % n
        };
        self.current = Some(idx);
        Some((idx, self.matches[idx].start))
    }

    /// 某行内的查找高亮（行本地字节区间 → (区间, 是否当前命中)）；未可见 / 无匹配
    /// / 空行 / **旧结果失效** → 空。匹配表升序 → 行内查询走二分 + 顺序推进，只遍历本行命中。
    pub fn row_highlights(&self, buffer: &Buffer, line: usize) -> Vec<(Range<usize>, bool)> {
        if !self.visible || self.matches.is_empty() {
            return Vec::new();
        }
        // 匹配新鲜度守卫：旧结果（query/版本/开关与当前不一致）不渲染高亮。
        if !self.matches_current(buffer.version()) {
            return Vec::new();
        }
        let ls = buffer.line_start(line);
        let le = buffer.line_end(line);
        if ls >= le {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = self.matches.partition_point(|m| m.start < ls);
        while i < self.matches.len() {
            let m = &self.matches[i];
            if m.start >= le {
                break;
            }
            let s = m.start.max(ls);
            let e = m.end.min(le);
            if e > s {
                out.push((s - ls..e - ls, self.current == Some(i)));
            }
            i += 1;
        }
        out
    }
}

/// 查询匹配策略（每次扫描构建一次，跨行复用）：
/// 字面量走 memchr/内联核 字节快路径（脱离逐行 regex），正则 / 特殊大小写折叠走 regex 兜底。
enum LineMatcher {
    /// 字面量 + 区分大小写：memmem 直接字节搜索。ASCII/非 ASCII needle 均与旧 regex 路径
    /// 逐字节恒等（UTF-8 自同步：合法 needle 字节序列只命中真实字符，不会在非边界误中）。
    ByteExact { needle: Vec<u8> },
    /// 字面量 + 忽略大小写（ASCII needle；含 k/K/s/S 时须 `no_special_fold` 放行）：
    /// 首字节两大小写变体定位 + 逐字节 ASCII 折叠比对（不拷贝折叠 haystack）。
    /// 该子集与 regex `(?i)` 逐字节恒等——ASCII 折叠 ≡ Unicode 简单折叠限于 ASCII 字母，
    /// 而 UTF-8 非 ASCII 字节永不折叠成 ASCII；s/k 特例：Unicode 简单折叠有 `ſ`(U+017F)
    /// →s、`K`(U+212A)→k 两条**非 ASCII→ASCII** 映射，文档含 ſ/K 时 ASCII 折叠 ≠
    /// Unicode 折叠（须回 regex）。`no_special_fold`（文档不含 ſ/K，[`materialize_contiguous`]
    /// 物化时顺带判定）成立 → 放行 s/k 走本快路径；不成立 → s/k 词退回 regex 保恒等。
    ByteFold {
        needle: Vec<u8>,
        /// 预折叠后的**小写** needle（逐字节比对用；避免每候选重算 needle 侧折叠）。
        needle_low: Vec<u8>,
        /// 首字节的小写/大写变体（字母时两者不同，其余相等 = 单变体）。
        lo: u8,
        hi: u8,
    },
    /// 正则路径：真正则，或含特殊大小写折叠（k/K/s/S 且文档有 ſ/K）/非 ASCII needle
    /// 的字面量兜底。
    Regex(regex::Regex),
}

impl LineMatcher {
    /// 按 query + 选项构建策略。`query` 已由调用方保证非空且不含换行。编译失败
    /// （非法正则）→ `None`（沿用旧语义：显式返回空、不 panic）。
    ///
    /// `no_special_fold` = 待扫文档不含 ſ/K（见 [`materialize_contiguous`]）——放行
    /// k/K/s/S 走 ByteFold 的前置；`false` 时该子集退回 regex（现状语义，字节恒等不破）。
    fn build(query: &str, options: FindOptions, no_special_fold: bool) -> Option<LineMatcher> {
        if !options.regex {
            // 字面量字节快路径（L1）：脱离逐行 regex。
            if options.case_sensitive {
                return Some(LineMatcher::ByteExact {
                    needle: query.as_bytes().to_vec(),
                });
            }
            let special_fold = query
                .bytes()
                .any(|b| b == b'k' || b == b'K' || b == b's' || b == b'S');
            if query.is_ascii() && (no_special_fold || !special_fold) {
                let needle = query.as_bytes().to_vec();
                let needle_low = needle.iter().map(|b| b.to_ascii_lowercase()).collect();
                return Some(LineMatcher::ByteFold {
                    lo: needle[0].to_ascii_lowercase(),
                    hi: needle[0].to_ascii_uppercase(),
                    needle,
                    needle_low,
                });
            }
        }
        // 正则模式 / 非 ASCII needle / 含特殊折叠字母且文档有 ſ/K 的忽略大小写字面量
        // → regex 兜底。
        let source = if options.regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let re = regex::RegexBuilder::new(&source)
            .case_insensitive(!options.case_sensitive)
            .build()
            .ok()?;
        Some(LineMatcher::Regex(re))
    }
}

/// ASCII 折叠字节比对：`hay[start..]` 前缀是否与 `needle_low`（预折叠小写 needle）
/// 逐字节大小写无关相等。hay 可以是任意 UTF-8 字节（非 ASCII 字节的
/// `to_ascii_lowercase` 不变且 >0x7F，永不等于 ASCII needle 字节 → 自然不误中）。
/// `#[inline(always)]`：debug 下高频候选比对也不留调用开销。
#[inline(always)]
fn fold_eq(hay: &[u8], start: usize, needle_low: &[u8]) -> bool {
    let end = start + needle_low.len();
    if end > hay.len() {
        return false;
    }
    for i in 0..needle_low.len() {
        if hay[start + i].to_ascii_lowercase() != needle_low[i] {
            return false;
        }
    }
    true
}

/// 单行内查找的迭代器内部状态。
enum MatchesInner<'r> {
    ByteExact {
        needle: &'r [u8],
        /// 下一搜索起点（字节；非重叠推进 = 匹配尾 / 被滤候选尾）。
        pos: usize,
    },
    ByteFold {
        needle: &'r [u8],
        needle_low: &'r [u8],
        lo: u8,
        hi: u8,
        pos: usize,
    },
    /// 正则在全行上迭代（`find_iter` 非重叠 + 零长过滤在 `next` 内做）。
    Regex(regex::Matches<'r, 'r>),
}

/// 行内命中迭代器：产出相对行首的字节区间（升序、非重叠、UTF-8 边界安全）。
/// 字面量/正则命中后 `whole_word` 过滤（对齐 Monaco `isValidMatch`）——被滤候选
/// 同样推进到「匹配尾」（与 regex `find_iter` 非重叠及 Monaco `Searcher::next` 的
/// `lastIndex = m.index + m[0].length` 逐字节一致）。
struct LineMatches<'l> {
    line: &'l str,
    whole_word: bool,
    inner: MatchesInner<'l>,
}

impl<'l> LineMatches<'l> {
    fn new(matcher: &'l LineMatcher, line: &'l str, whole_word: bool) -> Self {
        let inner = match matcher {
            LineMatcher::ByteExact { needle } => {
                debug_assert!(
                    !needle.is_empty(),
                    "空 needle 不会进字节快路径（query 非空已证）"
                );
                MatchesInner::ByteExact {
                    needle,
                    pos: 0usize,
                }
            }
            LineMatcher::ByteFold {
                needle,
                needle_low,
                lo,
                hi,
            } => MatchesInner::ByteFold {
                needle,
                needle_low,
                lo: *lo,
                hi: *hi,
                pos: 0usize,
            },
            LineMatcher::Regex(re) => MatchesInner::Regex(re.find_iter(line)),
        };
        LineMatches {
            line,
            whole_word,
            inner,
        }
    }
}

impl Iterator for LineMatches<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Range<usize>> {
        let hay = self.line.as_bytes();
        match &mut self.inner {
            MatchesInner::ByteExact { needle, pos } => {
                loop {
                    let rel = mem_find_needle(&hay[*pos..], needle)?;
                    let start = *pos + rel;
                    let end = start + needle.len();
                    *pos = end; // 无论通过与否，都推进到匹配尾（非重叠 + Monaco 同姿态）
                    if self.whole_word && !is_valid_word_match(self.line, start, end) {
                        continue;
                    }
                    return Some(start..end);
                }
            }
            MatchesInner::ByteFold {
                needle,
                needle_low,
                lo,
                hi,
                pos,
            } => loop {
                let rel = mem_find_byte2(&hay[*pos..], *lo, *hi)?;
                let start = *pos + rel;
                if start + needle.len() > hay.len() || !fold_eq(hay, start, needle_low) {
                    // 首字节变体命中 ≠ 真命中：只推进一字节继续找下一候选（未消费真匹配）。
                    *pos = start + 1;
                    continue;
                }
                let end = start + needle.len();
                *pos = end;
                if self.whole_word && !is_valid_word_match(self.line, start, end) {
                    continue;
                }
                return Some(start..end);
            },
            MatchesInner::Regex(iter) => {
                for m in iter {
                    // 跳过正则派生的零长匹配（如 `a*` 在字符间的空匹配；字面量路径不产生）。
                    if m.start() == m.end() {
                        continue;
                    }
                    let r = m.start()..m.end();
                    if self.whole_word && !is_valid_word_match(self.line, r.start, r.end) {
                        continue;
                    }
                    return Some(r);
                }
                None
            }
        }
    }
}

/// `line[..at]` 紧邻 `at` 左侧的字符（`at` 为字符边界；越界返回 None）。
#[inline]
fn char_before(line: &str, at: usize) -> Option<char> {
    if at == 0 {
        return None;
    }
    line[..at].chars().next_back()
}

/// `line[at..]` 首个字符（`at` 为字符边界；越界返回 None）。
#[inline]
fn char_after(line: &str, at: usize) -> Option<char> {
    if at >= line.len() {
        return None;
    }
    line[at..].chars().next()
}

/// 词边界校验（对齐 VSCode/Monaco `textModelSearch.ts` 的 `isValidMatch` =
/// `leftIsWordBounday && rightIsWordBounday`；**不是 `\b`**）。
///
/// 词字符 = 编辑器既有 [`crate::movement::is_word_char`]（字母/数字/_，与双击选词/
/// 词导航同定义）；其余（含空白、标点、`\r`、`\n`）均为分隔符。`start`/`end` 为命中
/// 相对行首的**字节**偏移（字符边界）。返回 false = 命中**延续了**两侧的单词 → 非整词。
///
/// 左侧边界（`leftIsWordBounday`）三选一即成立：
/// 1. 命中在行首；2. 前邻字符是分隔符（含 `\r`/`\n` 特判——分隔符分类天然覆盖）；
/// 3. 命中自体首字符是分隔符（匹配「前邻词字符 + 命中以分隔符起头」的边界）。
/// 右侧对称（行尾/后邻分隔符/命中自体末字符分隔符）。
fn is_valid_word_match(line: &str, start: usize, end: usize) -> bool {
    let left_ok = start == 0
        || char_before(line, start).is_none_or(|c| !crate::movement::is_word_char(c))
        || (start < end
            && char_after(line, start).is_none_or(|c| !crate::movement::is_word_char(c)));
    let right_ok = end == line.len()
        || char_after(line, end).is_none_or(|c| !crate::movement::is_word_char(c))
        || (start < end
            && char_before(line, end).is_none_or(|c| !crate::movement::is_word_char(c)));
    left_ok && right_ok
}

/// 纯函数：整篇查找匹配区间（升序、非重叠、上限截断）。
///
/// 行级扫描（find 输入框是单行，查询词不含换行，逐行匹配与整篇匹配等价）：
/// - 不物化全文（ropey `line_view` 逐行借用视图——单 chunk 行零拷贝，跨 chunk 才拼接）；
/// - 到上限**立即停止**（大文档「先收满/到限即刷新」：首 N 个匹配不因全文收集而等太久）；
/// - 每行内用 [`LineMatches`]（非重叠、UTF-8 字节边界安全、零长过滤）。
///
/// 匹配语义由 [`FindOptions`] 决定：字面量模式（`regex=false`）走 memchr 字节快路径
/// （`case_sensitive` 用 memmem；忽略大小写用首字节双变体 memchr2 + ASCII 折叠），
/// 正则/特殊折叠字面量走 `regex`（`case_insensitive(!case_sensitive)`，现状语义）；
/// `whole_word=true` 时对每个命中做词边界后滤（对齐 Monaco）。正则编译失败 → 0 命中
/// 不 panic（非法模式显式返回空，见 `invalid_regex_does_not_panic`）。
pub fn compute_matches_with(
    buffer: &Buffer,
    query: &str,
    options: FindOptions,
) -> (Vec<Range<usize>>, bool) {
    if query.is_empty() || query.contains(['\n', '\r']) {
        return (Vec::new(), false);
    }
    let Some(matcher) = LineMatcher::build(query, options, false) else {
        return (Vec::new(), false);
    };
    let cap = options.cap.unwrap_or(usize::MAX);
    let mut matches = Vec::with_capacity(64);
    let mut capped = false;
    'outer: for row in 0..buffer.line_count() {
        let ls = buffer.line_start(row);
        let line = buffer.line_view(row);
        for m in LineMatches::new(&matcher, line.as_ref(), options.whole_word) {
            matches.push(ls + m.start..ls + m.end);
            if matches.len() >= cap {
                capped = true;
                break 'outer;
            }
        }
    }
    (matches, capped)
}

/// 现状语义入口：字面量 + 忽略大小写 + 上限截断（等价 `FindOptions::default()` 换上限）。
/// 保持既有调用点（高亮路径）零改动；新语义一律走 [`compute_matches_with`]。
pub fn compute_matches(buffer: &Buffer, query: &str, cap: usize) -> (Vec<Range<usize>>, bool) {
    compute_matches_with(
        buffer,
        query,
        FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: Some(cap),
        },
    )
}

/// 顺序行源：[`scan_span`] 用它逐行前进，**行首字节偏移 O(1) 累计**（不逐行
/// `line_start_offset` 树下降——126MB/3.29M 行大档 debug 全扫的主要成本正来自逐行
/// 树下降，比行内匹配还贵）。`seek(row)` 一次下降定位到起点后，`line()` 每行只做一次
/// `slice_line` 下降（下行首 = 上行首 + 上行长 + 换行符）。
pub trait LineWalker {
    /// 定位下一次 `line()` 的行起点（O(log n) 一次下降；越界行 → 后续 `line()` 返回 None）。
    fn seek(&mut self, row: usize);
    /// 前进一行：返回 `(行首字节偏移, 行文本借用视图)`；已越过末尾返回 `None`。
    fn line(&mut self) -> Option<(usize, Cow<'_, str>)>;
}

/// Rope 顺序行游标（持 Rope COW 快照借用）：后台 find 全档/分块扫的行源。
pub struct RopeLineWalker<'a> {
    rope: &'a Rope,
    row: usize,
    ls: usize,
}

impl<'a> RopeLineWalker<'a> {
    pub fn new(rope: &'a Rope) -> Self {
        Self {
            rope,
            row: 0,
            ls: 0,
        }
    }
}

impl LineWalker for RopeLineWalker<'_> {
    fn seek(&mut self, row: usize) {
        use crate::rope_ext::RopeExt;
        self.row = row;
        self.ls = if row >= self.rope.lines_len() {
            self.rope.len()
        } else {
            self.rope.line_start_offset(row)
        };
    }

    fn line(&mut self) -> Option<(usize, Cow<'_, str>)> {
        use crate::rope_ext::RopeExt;
        if self.row >= self.rope.lines_len() {
            return None;
        }
        // 单次 `slice_line` 下降取行文本借用；行首偏移由 `ls` 累计（不重复树下降）。
        let t = crate::buffer::line_view(self.rope, self.row);
        let out = (self.ls, t);
        self.ls += out.1.len() + 1; // 下行首 = 上行首 + 上行长 + 换行符
        self.row += 1;
        Some(out)
    }
}

/// `Buffer` 顺序行游标（测试/小档）：随机访问成本在 ≤200k 行门内可忽略。
pub struct BufLineWalker<'a> {
    buf: &'a Buffer,
    row: usize,
}

impl<'a> BufLineWalker<'a> {
    pub fn new(buf: &'a Buffer) -> Self {
        Self { buf, row: 0 }
    }
}

impl LineWalker for BufLineWalker<'_> {
    fn seek(&mut self, row: usize) {
        self.row = row;
    }

    fn line(&mut self) -> Option<(usize, Cow<'_, str>)> {
        if self.row >= self.buf.line_count() {
            return None;
        }
        let ls = self.buf.line_start(self.row);
        let t = self.buf.line_view(self.row);
        self.row += 1;
        Some((ls, t))
    }
}

/// `scan_span`（两阶段后台共用；见 [`scan_matches_full`]）的产物。
#[derive(Debug, Clone)]
pub struct ScanSpan {
    /// 本段收集的匹配区间（`collect_matches` 时前 ≤cap 个，升序非重叠）。
    pub matches: Vec<Range<usize>>,
    /// 本段已扫行范围 `[start_row, next_row)` 的**精确**命中数（含超 cap 部分）。
    pub total: usize,
    /// 本段已扫行范围的桶命中（长度 = `bucket_count`；与全档桶划分一致，可跨段累加）。
    pub buckets: Vec<u32>,
    /// `collect_matches` 且收满 cap、未扫到 `end_row` → true（常见词命中超 cap 早停，
    /// 需要阶段 B 从 [`Self::next_row`] 续扫以补齐精确 total/桶画像）。
    pub early_stopped: bool,
    /// 本段实际消费到的**下一行**（`early_stopped` = 命中 cap 的那行 + 1；
    /// 否则 = `end_row`）。阶段 B 据此续扫。
    pub next_row: usize,
}

/// **行范围扫描**：对 `[start_row, end_row)` 逐行 [`LineMatches`]（同理 [`compute_matches_with`]：
/// 非重叠、UTF-8 字节边界、滤零长、`whole_word` 后滤），恒**精确计数**命中数并累计
/// 全档桶画像（桶划分按 `doc_lines` 全局分桶，跨段累加可覆盖全档）。
///
/// 两阶段的两种调用姿势：
/// - **阶段 A**（`collect_matches=true, stop_at_cap=true`，`[0, doc_lines)`）：收集前
///   ≤cap 命中并**早停**（常见词毫秒级，等效旧同步 `compute_matches_with` 语义）——
///   `early_stopped=true` 表示命中超 cap，调用方应先落地「i/200+」再走阶段 B；
///   未早停（`next_row == end_row`）= 稀有词/命中少，本段产物即全量答案（total/桶完整）。
/// - **阶段 B**（`collect_matches=false, stop_at_cap=false`，`[A.next_row, doc_lines)`）：
///   续扫到 EOF，只补精确 total/桶，不再收集匹配。
///
/// `walker` = 顺序行源（见 [`LineWalker`]/[`RopeLineWalker`]）：seek 到 `start_row` 后
/// 逐行前进，单 chunk 行零拷贝（`Cow::Borrowed`）、跨 chunk 才 `Cow::Owned`，行首偏移
/// O(1) 累计。`bucket_count` ≤ 1 时退化为单桶。
pub fn scan_span<S: LineWalker + ?Sized>(
    walker: &mut S,
    start_row: usize,
    end_row: usize,
    doc_lines: usize,
    query: &str,
    options: FindOptions,
    cap: usize,
    collect_matches: bool,
    stop_at_cap: bool,
    bucket_count: usize,
) -> ScanSpan {
    let bucket_count = bucket_count.max(1);
    let empty = || ScanSpan {
        matches: Vec::new(),
        total: 0,
        buckets: vec![0; bucket_count],
        early_stopped: false,
        next_row: start_row,
    };
    if query.is_empty() || query.contains(['\n', '\r']) {
        return empty();
    }
    let Some(matcher) = LineMatcher::build(query, options, false) else {
        return empty();
    };
    let div = doc_lines.max(1);
    let mut matches = Vec::with_capacity(if collect_matches { 64 } else { 0 });
    let mut total = 0usize;
    let mut buckets = vec![0u32; bucket_count];
    walker.seek(start_row);
    let mut row = start_row;
    // 命中 cap 所在行会被**完整**计数（total/桶含其全部命中），早停只发生在整行扫完后。
    while row < end_row {
        let Some((ls, text)) = walker.line() else {
            break; // walker 越过文档末尾
        };
        let tb = (row.saturating_mul(bucket_count) / div).min(bucket_count - 1);
        for m in LineMatches::new(&matcher, text.as_ref(), options.whole_word) {
            if collect_matches && matches.len() < cap {
                matches.push(ls + m.start..ls + m.end);
            }
            total += 1;
            buckets[tb] += 1;
        }
        row += 1;
        if stop_at_cap && collect_matches && matches.len() >= cap {
            break;
        }
    }
    let early_stopped = stop_at_cap && collect_matches && matches.len() >= cap && row < end_row;
    ScanSpan {
        matches,
        total,
        buckets,
        early_stopped,
        next_row: row,
    }
}

/// **大档全档扫描**（后台路径专用）：一次性产前 ≤cap 匹配（供高亮/导航/status）+
/// 全文**精确**命中总数 + 全文桶密度画像（供概览标尺密度标记）。
///
/// 与 [`compute_matches_with`]（小档同步、到 cap 立即早停）的区别：
/// - **扫到 EOF**（不早停）：稀有词也能给出「全文无更多命中」的精确 [`FindScanResult::total`]；
/// - 高频词（命中超 cap）时同步把「文档行范围」按 [`FIND_BUCKETS`] 分桶、逐行累计命中数，
///   产出**跨全档的稠密/稀疏画像**——高频词分布得以展现在整条标尺轨道（治标尺聚顶不可见）；
/// - 匹配/总数/桶口径与本模块其余入口同源（逐行 [`LineMatches`]、非重叠、滤零长、
///   `whole_word` 后滤）。
///
/// 实现：委托 [`scan_span`]（全档扫描、收集前 cap、不早停）。`bucket_count` ≤ 1 退化单桶。
pub fn scan_matches_full<S: LineWalker + ?Sized>(
    line_count: usize,
    walker: &mut S,
    query: &str,
    options: FindOptions,
    bucket_count: usize,
) -> FindScanResult {
    let cap = options.cap.unwrap_or(usize::MAX);
    let span = scan_span(
        walker,
        0,
        line_count,
        line_count,
        query,
        options,
        cap,
        true,  // collect_matches
        false, // stop_at_cap：全扫到 EOF
        bucket_count,
    );
    FindScanResult {
        matches: span.matches,
        capped: span.total > cap,
        total: span.total,
        buckets: span.buckets,
        bucket_lines: line_count,
    }
}

// ---------------------------------------------------------------------------
// 整档**连续文本**扫描（大档后台主路径，2026-12-05）：消「逐行 ropey B-tree 下降」税。
//
// 现状根因：旧后台路径（[`scan_span`]/[`RopeLineWalker`]）每行仍做一次 `slice_line`
// 树下降（debug ≈8µs/行），3.29M 行 ≈26s。新路径先物化整档单个连续 [`String`]
// （`rope.to_string()`，按 buffer `(id, version)` 缓存复用），直接在其上单遍扫描——
// 匹配不再按行触发 B-tree，行号/桶由内置的换行簿记器（[`LineMeter`]）随字节前进累计
// （O(1) 摊还/字节，优于「每命中一次 ropey offset→line O(log)」）。
//
// 两种匹配模式（与旧逐行路径**逐字节恒等**的决定性设计）：
// - **字面量快路径**（[`LineMatcher::ByteExact`]/[`ByteFold`]）：整档连续 `memmem`/
//   `memchr2`+ASCII 折叠单遍扫。needle 不含 `\n`（query 已拒换行）→ 匹配永不自跨行
//   边界，与逐行匹配逐字节一致；词边界（[`is_valid_word_match`]）在全文上判也与逐行
//   一致（`\n`/`\r` 均非词字符，行首/行尾边界自然成立）。
// - **正则路径**（[`LineMatcher::Regex`]）：按 `\n` 切段、逐段 [`LineMatches`]（段含
//   `\r`、不含 `\n`，与 ropey `slice_line` 逐字节一致）。**不给 regex 做整档单遍**：
//   整档单遍会让 `^`/`$` 失去逐行锚语义、`[^…]` 否定类命中 `\n` 造成跨行假匹配——
//   逐段才能与旧逐行逐字节恒等；段自物化 `text` 切出、行首偏移 O(1) 累计，仍无 B-tree。
//
// 分块/续扫：本扫描器在 `[start_byte, end_byte)` 段内推进，**停止点统一对齐到行边界**
// （`end_byte` 向上取到「下一个 `\n` 之后」），保证续扫起点不会落到某命中中间——
// 字面量/正则任何模式下命中都不跨 `\n`（字面量 needle 无 `\n`；正则逐段天然不跨）。
// 两阶段观感由调用方组合：阶段 1 `(collect_matches, stop_at_cap) = (true, true)` 集满
// cap 先落地「i/200+」；阶段 2 `(false, false)` 分块续扫补精确 total/桶 → `land_detailed`。
//
// debug 内层扫描核心（P8 debug 冲刺，2026-12-05）：debug 下 memchr2/memmem 全栈调用链
// 未经优化——常见首字节词 = 数十万~百万次短窗库调用（每次重新分派/构造 searcher），
// 128MB 0 命中也要 ~2s（探针实证见 crates/editor/src/tests/big_doc_freeze_probe.rs P8c）。
// 对策：word-at-a-time（u64 SWAR）原语全 `#[inline(always)]` 强制内联进扫描循环（debug
// 也内联），免逐候选调用开销；release 走既有 memchr SIMD 路径（`#[cfg(not(debug_assertions))]`
// 分支原样调用 memchr，不劣化）。探针数字（debug，128MB）：单次全扫 memchr2=316ms →
// wa=224ms；每 40B 一个 `\n` 的换行计数 memchr 循环=1032ms → wa 循环=269ms。
// ---------------------------------------------------------------------------

/// debug 专用：word-at-a-time（u64 SWAR）字节扫描原语。全部 `#[inline(always)]`
/// 强制内联（debug 也内联），把「找下一候选」融进扫描循环，免 memchr 每候选调用的
/// 未优化分派开销。release 不编译本模块（走 memchr SIMD）。
#[cfg(debug_assertions)]
mod debug_core {
    /// u64 SWAR 判零：8 字节块中是否含某个目标字节。
    #[inline(always)]
    fn has_zero(w: u64) -> bool {
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        (w.wrapping_sub(LO) & !w & HI) != 0
    }

    /// word-at-a-time 单字节查找（内联进调用方循环）。
    #[inline(always)]
    pub(super) fn find_byte(hay: &[u8], b: u8) -> Option<usize> {
        let splat = (b as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            // SAFETY: i+8 <= len，[i..i+8) 均在界内；x86 未对齐读原生支持。
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if has_zero(w ^ splat) {
                while i < len {
                    if hay[i] == b {
                        return Some(i);
                    }
                    i += 1;
                }
            } else {
                i += 8;
            }
        }
        while i < len {
            if hay[i] == b {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// word-at-a-time 双字节查找（ByteFold 首字节两大小写变体定位）。
    #[inline(always)]
    pub(super) fn find_byte2(hay: &[u8], a: u8, c: u8) -> Option<usize> {
        let splat_a = (a as u64).wrapping_mul(0x0101_0101_0101_0101);
        let splat_c = (c as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            // SAFETY: 同 find_byte。
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if has_zero(w ^ splat_a) || has_zero(w ^ splat_c) {
                while i < len {
                    let b = hay[i];
                    if b == a || b == c {
                        return Some(i);
                    }
                    i += 1;
                }
            } else {
                i += 8;
            }
        }
        while i < len {
            let b = hay[i];
            if b == a || b == c {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// word-at-a-time 子串精确查找：首字节候选 + 逐字节比对（比 memmem 少了每次
    /// 构造 Two-Way searcher 的未优化调用开销）。
    #[inline(always)]
    pub(super) fn find_needle(hay: &[u8], needle: &[u8]) -> Option<usize> {
        debug_assert!(!needle.is_empty(), "空 needle 不会进原子串查找");
        let first = needle[0];
        let n = needle.len();
        if n == 1 {
            return find_byte(hay, first);
        }
        let len = hay.len();
        if len < n {
            return None;
        }
        let mut from = 0usize;
        // 候选搜索只到 `len - n`（留足 needle 尾空间）。
        while from + n <= len {
            let r = find_byte(&hay[from..len - n + 1], first)?;
            let s = from + r;
            if &hay[s..s + n] == needle {
                return Some(s);
            }
            from = s + 1;
        }
        None
    }
}

/// 单字节查找：debug = 内联 word-at-a-time；release = memchr SIMD（不劣化）。
#[inline(always)]
fn mem_find_byte(hay: &[u8], b: u8) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_byte(hay, b)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memchr(b, hay)
    }
}

/// 双字节查找：debug = 内联 word-at-a-time；release = memchr2 SIMD（不劣化）。
#[inline(always)]
fn mem_find_byte2(hay: &[u8], a: u8, c: u8) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_byte2(hay, a, c)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memchr2(a, c, hay)
    }
}

/// 子串精确查找：debug = 首字节候选 + 逐字节比对（内联核）；release = memmem Two-Way。
#[inline(always)]
fn mem_find_needle(hay: &[u8], needle: &[u8]) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_needle(hay, needle)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memmem::find(hay, needle)
    }
}

/// 物化整档连续文本 + 预扫（LF 行数、可放开特殊折叠的标记）**一次遍历合一**
/// （P8 debug 冲刺，2026-12-05）：`rope.to_string()` 等价字节流（逐 chunk `push_str`，
/// 与 `to_string` 完全一致），同时顺带统计 `\n` 数与「是否含 ſ/K」——省一次 128MB
/// 二次遍历（debug 下 `iter().filter().count()` 迭代器链 ≈700ms）。
///
/// 返回 `(Arc<String>, lf_lines, no_special_fold)`：
/// - `lf_lines` = `\n` 数 + 1（与 ropey `LineType::LF` 的 `lines_len` 一致）；
/// - `no_special_fold` = 文本不含 ſ(U+017F，UTF-8 `C5 BF`)/K(U+212A，UTF-8 `E2 84 AA`)
///   ——这是「ASCII 折叠 ≡ Unicode 简单折叠」对 **s/k** 成立的必要充分条件（非 ASCII→ASCII
///   的简单折叠只有 ſ→s、K→k 两条），比「全 ASCII」更强的解禁判据：混合中文档也解禁。
pub fn materialize_contiguous(rope: &ropey::Rope) -> (std::sync::Arc<String>, usize, bool) {
    let mut text = String::with_capacity(rope.len());
    let mut newlines = 0usize;
    let mut no_special_fold = true;
    // 逐 chunk 构建 + 同一趟字节遍历顺带统计（LF 行数 + 无 ſ/K；摊薄物化成本）。
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        // 单趟融合预扫：数 `\n` + 检测 ſ(0xC5BF)/K(0xE284AA)。`no_special_fold`
        // 一旦假即跳过检测（只留计数）；ſ/K 极罕见 → 多数文档检测全程真跑满。
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\n' {
                newlines += 1;
                i += 1;
            } else if no_special_fold {
                if b == 0xC5 && bytes.get(i + 1) == Some(&0xBF) {
                    no_special_fold = false;
                    i += 2;
                } else if b == 0xE2
                    && bytes.get(i + 1) == Some(&0x84)
                    && bytes.get(i + 2) == Some(&0xAA)
                {
                    no_special_fold = false;
                    i += 3;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        text.push_str(chunk);
    }
    (std::sync::Arc::new(text), newlines + 1, no_special_fold)
}

/// 整档连续文本扫描的单段产物（大档后台新路径；供两阶段组合）。
///
/// 与 [`FindScanResult`] 的区别：匹配直接产自**物化连续文本**（`rope.to_string()` 的
/// 字节串，与 rope 字节一一对位），`matches` 为**绝对**字节区间（升序非重叠）。
/// 行号/桶由扫描内置行号簿记器得出，**不做每行/每命中 ropey O(log) 下降**。
#[derive(Debug, Clone, PartialEq)]
pub struct ContiguousScanResult {
    /// 本段收集的匹配字节区间（升序非重叠；`at_cap` 时只含前 cap 个）。
    pub matches: Vec<Range<usize>>,
    /// 本段已扫范围内的**精确**命中总数（含超 cap 部分）。
    pub total: usize,
    /// 本段已扫范围内的桶命中（长度 = `bucket_count`；与全档桶划分一致，可跨段累加）。
    pub buckets: Vec<u32>,
    /// `collect_matches && stop_at_cap` 时集满 cap → true——`matches` 未含全部命中，
    /// 调用方需先从 [`Self::next_byte`] 续扫补精确 total/桶，`matches` 已含全部命中。
    pub at_cap: bool,
    /// 本段停止时的**下一条待扫字节偏移**（行对齐：`at_cap` = cap 触发行的下一行行首；
    /// 否则 = 本段 `end_byte` 向上对齐的行边界；扫到 EOF = `text.len()`）。
    pub next_byte: usize,
    /// 与 `next_byte` 对应的行号（续扫起点行，绝对行号）。
    pub next_row: usize,
}

/// 整档连续文本上的**行号簿记器**：监视一段单调前进的字节扫描位置，统计已越过的 `\n`
/// 得到当前位置行号（`memchr` 计数，O(1) 摊还/字节；不做 ropey B-tree 下降）。语义与
/// ropey `LineType::LF` 一致：仅 `\n` 断行、`\r` 留在行内容、尾换行产生幻影空行。
struct LineMeter<'a> {
    text: &'a [u8],
    /// `[0..scan_to)` 的 `\n` 已全部计入 `row`（即 `row` = `scan_to` 所在行号）。
    scan_to: usize,
    row: usize,
    /// 当前 `row` 所在行的**行首字节偏移**（cap 触发行的行尾定位用）。
    line_start: usize,
}

impl<'a> LineMeter<'a> {
    fn new(text: &'a [u8], start_byte: usize, start_row: usize) -> Self {
        Self {
            text,
            scan_to: start_byte,
            row: start_row,
            line_start: start_byte,
        }
    }

    /// 把行号簿记前推到 `to`（单调递增）：越过 `[scan_to, to)` 的全部 `\n`。
    /// `to` 须为不落在 `\n` 上的合法扫描位（命中起点；本模块命中永不在 `\n`）。
    fn advance(&mut self, to: usize) {
        let mut p = self.scan_to;
        while p < to {
            match mem_find_byte(&self.text[p..to], b'\n') {
                Some(r) => {
                    self.row += 1;
                    p += r + 1;
                    self.line_start = p;
                }
                None => break,
            }
        }
        self.scan_to = to;
    }
}

/// `line_start` 所在行的**行尾字节偏移**（该行 `\n` 的位置；无 `\n` → `len`）。
/// 命中均在该偏移之前（命中不含 `\n`）——供「cap 触发行完整计数后停到下一行」。
#[inline]
fn line_end_of(line_start: usize, hay: &[u8], len: usize) -> usize {
    mem_find_byte(&hay[line_start..], b'\n')
        .map(|r| line_start + r)
        .unwrap_or(len)
}

/// `end_byte` 向上对齐到**行边界**（下一个 `\n` 之后的字节偏移；无 → `len`）。
/// 保证 `[start, 返回位置)` 内任何命中都不越出该边界（字面量 needle 无 `\n`、正则逐段
/// 天然不跨）→ 续扫可从返回位置直接开始，不会切到某命中中间。
#[inline]
fn line_round_up_end(hay: &[u8], end_byte: usize, len: usize) -> usize {
    let end_byte = end_byte.min(len);
    match mem_find_byte(&hay[end_byte..], b'\n') {
        Some(r) => (end_byte + r + 1).min(len),
        None => len,
    }
}

/// 字面量整档**连续单遍**扫描（ByteExact/ByteFold）：在 `[start_byte, probe_end)` 上
/// `memmem`/`memchr2`+折叠推进，行号/桶由 [`LineMeter`] 累计，无逐行 B-tree 下降。
/// `stop_at_cap` 集满 cap 时把「cap 触发行」完整计数后停到其下一行行首（与旧逐行
/// [`scan_span`] 的「命中 cap 所在行被整行完整计数、早停在下一行」语义一致）。
#[allow(clippy::too_many_arguments)]
fn scan_contiguous_bytes(
    text: &str,
    needle: &[u8],
    needle_low: &[u8],
    fold: Option<(u8, u8)>,
    whole_word: bool,
    cap: usize,
    start_byte: usize,
    start_row: usize,
    probe_end: usize,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let div = doc_lines.max(1);
    let hay = text.as_bytes();
    let len = hay.len();
    let mut matches = Vec::with_capacity(if collect_matches { 64 } else { 0 });
    let mut total = 0usize;
    let mut buckets = vec![0u32; bucket_count];
    let mut meter = LineMeter::new(hay, start_byte, start_row);
    // 找下一候选命中（从 `from` 起，非重叠推进；边界截在 `probe_end`）。
    let find_next = |mut from: usize| -> Option<(usize, usize)> {
        match fold {
            None => {
                let rel = mem_find_needle(&hay[from..probe_end], needle)?;
                let s = from + rel;
                Some((s, s + needle.len()))
            }
            Some((lo, hi)) => {
                loop {
                    if from >= probe_end {
                        return None;
                    }
                    let rel = mem_find_byte2(&hay[from..probe_end], lo, hi)?;
                    let s = from + rel;
                    if s + needle.len() > probe_end || !fold_eq(hay, s, needle_low) {
                        from = s + 1; // 首字节变体命中 ≠ 真命中：只推进一字节（不消费真匹配）
                        continue;
                    }
                    return Some((s, s + needle.len()));
                }
            }
        }
    };
    let mut pos = start_byte;
    let mut cap_line_end: Option<usize> = None;
    loop {
        let Some((s, e)) = find_next(pos) else { break };
        if let Some(cle) = cap_line_end {
            if s >= cle {
                break; // 已越过 cap 触发行 → 停止（该行已被完整计数）
            }
        }
        if whole_word && !is_valid_word_match(text, s, e) {
            pos = e; // 被滤候选同样推进到匹配尾（非重叠 + 与逐行 Monaco 同姿态）
            continue;
        }
        meter.advance(s);
        let tb = (meter.row.saturating_mul(bucket_count) / div).min(bucket_count - 1);
        buckets[tb] += 1;
        total += 1;
        if collect_matches && matches.len() < cap {
            matches.push(s..e);
        }
        if stop_at_cap && collect_matches && matches.len() >= cap && cap_line_end.is_none() {
            cap_line_end = Some(line_end_of(meter.line_start, hay, len));
        }
        pos = e;
    }
    let at_cap = stop_at_cap && collect_matches && matches.len() >= cap;
    let (next_byte, next_row) = if at_cap {
        let cle = cap_line_end.unwrap_or(probe_end).min(probe_end);
        if cle < len {
            meter.advance(cle + 1);
            (cle + 1, meter.row)
        } else {
            (len, meter.row)
        }
    } else {
        meter.advance(probe_end);
        (probe_end, meter.row)
    };
    ContiguousScanResult {
        matches,
        total,
        buckets,
        at_cap,
        next_byte,
        next_row,
    }
}

/// 正则整档**逐段**扫描：按 `\n` 切段、逐段 [`LineMatches`]（段含 `\r` 不含 `\n`，
/// 与 ropey `slice_line` 逐字节一致）——保 `^`/`$`/`[^…]` 行语义与旧逐行完全一致，
/// 同时无逐行 B-tree 下降（段自物化 `text` 切出，行首/行号 O(1) 累计）。
#[allow(clippy::too_many_arguments)]
fn scan_contiguous_lines(
    text: &str,
    matcher: &LineMatcher,
    whole_word: bool,
    cap: usize,
    start_byte: usize,
    start_row: usize,
    probe_end: usize,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let div = doc_lines.max(1);
    let hay = text.as_bytes();
    let len = hay.len();
    let mut matches = Vec::with_capacity(if collect_matches { 64 } else { 0 });
    let mut total = 0usize;
    let mut buckets = vec![0u32; bucket_count];
    let mut seg = start_byte;
    let mut row = start_row;
    while seg < probe_end {
        // 本段行尾：行内 `\n`（可能越出 `probe_end`——一行起始于段内就整行处理，防跨段
        // 把命中/锚切碎；结果 `seg` 会越过 `probe_end`，续扫从该行尾对齐点继续）。
        let nl = match mem_find_byte(&hay[seg..], b'\n') {
            Some(r) => seg + r,
            None => len,
        };
        for m in LineMatches::new(matcher, &text[seg..nl], whole_word) {
            let s = seg + m.start;
            let e = seg + m.end;
            let tb = (row.saturating_mul(bucket_count) / div).min(bucket_count - 1);
            buckets[tb] += 1;
            total += 1;
            if collect_matches && matches.len() < cap {
                matches.push(s..e);
            }
        }
        seg = (nl + 1).min(len);
        row += 1;
        if stop_at_cap && collect_matches && matches.len() >= cap {
            break; // cap 触发行已整行计数完 → 停到其下一行行首（`seg` 已对齐）
        }
    }
    let at_cap = stop_at_cap && collect_matches && matches.len() >= cap;
    ContiguousScanResult {
        matches,
        total,
        buckets,
        at_cap,
        next_byte: seg,
        next_row: row,
    }
}

/// 在**整档连续文本** `text`（`rope.to_string()` 物化，与 rope 字节一一对位）上扫描
/// `[start_byte, end_byte)`：整档两阶段后台扫主入口。
///
/// 详见模块注释：字面量走整档单遍字节匹配、正则走逐 `\n` 段匹配——两者均免逐行
/// ropey B-tree 下降、且与旧逐行路径**逐字节恒等**。`stop_at_cap` 组合见
/// [`ContiguousScanResult`]；`start_byte` 须行对齐（调用方保证：首段 0；续扫取上一段
/// `next_byte`）。
#[allow(clippy::too_many_arguments)]
pub fn scan_contiguous(
    text: &str,
    query: &str,
    options: FindOptions,
    cap: usize,
    start_byte: usize,
    start_row: usize,
    end_byte: usize,
    doc_lines: usize,
    bucket_count: usize,
    no_special_fold: bool,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let bucket_count = bucket_count.max(1);
    let len = text.len();
    let empty_default = ContiguousScanResult {
        matches: Vec::new(),
        total: 0,
        buckets: vec![0; bucket_count],
        at_cap: false,
        next_byte: len,
        next_row: start_row,
    };
    if query.is_empty() || query.contains(['\n', '\r']) {
        return empty_default;
    }
    let Some(matcher) = LineMatcher::build(query, options, no_special_fold) else {
        return empty_default; // 非法正则 → 0 命中、不 panic（与 [`compute_matches_with`] 一致）
    };
    let probe_end = line_round_up_end(text.as_bytes(), end_byte, len);
    match &matcher {
        LineMatcher::ByteExact { needle } => scan_contiguous_bytes(
            text,
            needle,
            needle,
            None,
            options.whole_word,
            cap,
            start_byte,
            start_row,
            probe_end,
            doc_lines,
            bucket_count,
            collect_matches,
            stop_at_cap,
        ),
        LineMatcher::ByteFold {
            needle,
            needle_low,
            lo,
            hi,
        } => scan_contiguous_bytes(
            text,
            needle,
            needle_low,
            Some((*lo, *hi)),
            options.whole_word,
            cap,
            start_byte,
            start_row,
            probe_end,
            doc_lines,
            bucket_count,
            collect_matches,
            stop_at_cap,
        ),
        LineMatcher::Regex(_) => scan_contiguous_lines(
            text,
            &matcher,
            options.whole_word,
            cap,
            start_byte,
            start_row,
            probe_end,
            doc_lines,
            bucket_count,
            collect_matches,
            stop_at_cap,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(s: &str) -> Buffer {
        Buffer::new(s)
    }

    #[test]
    fn compute_basic_case_insensitive_non_overlap() {
        let b = buf("Hello hello HELLO\nfoo hello");
        let (m, cap) = compute_matches(&b, "hello", FIND_MATCH_CAP);
        assert!(!cap);
        let starts: Vec<usize> = m.iter().map(|r| r.start).collect();
        // "Hello"@0、"hello"@6、"HELLO"@12（行 0 各 5 字节）、下一行 "foo hello" 的
        // "hello"@22（行首 22 = "Hello hello HELLO\n" 18B + "foo " 4B）。
        assert_eq!(starts, vec![0, 6, 12, 22]);
        assert!(m.iter().all(|r| r.start < r.end), "非空匹配");
    }

    #[test]
    fn compute_literal_special_chars_escaped() {
        // 正则特殊字符按字面查找（regex::escape 转义），不误命中其他位置。
        let b = buf("a+b a b a+b c+d");
        let (m, _) = compute_matches(&b, "a+b", FIND_MATCH_CAP);
        assert_eq!(m, vec![0..3, 8..11]);
    }

    #[test]
    fn compute_cap_truncates() {
        // 300 个匹配 > cap 200 → 截断 + capped。
        let text = "x".repeat(600);
        let b = buf(&format!("{text}"));
        let (m, cap) = compute_matches(&b, "xx", 200);
        assert_eq!(m.len(), 200);
        assert!(cap, "达到上限应截断");
    }

    #[test]
    fn regex_toggle_discriminates() {
        // 判别式·正则开关：文本含 "abc"，query="a.c" 且 case_sensitive=false——切正则后命中、
        // 不切不命中。撤掉 regex 分支（恒按字面量）→ 第二个断言红。
        let b = buf("abc");
        let (m, _) = compute_matches_with(
            &b,
            "a.c",
            FindOptions {
                regex: false,
                case_sensitive: false,
                whole_word: false,
                cap: None,
            },
        );
        assert!(m.is_empty(), "字面量 a.c 不命中 abc");
        let (m, _) = compute_matches_with(
            &b,
            "a.c",
            FindOptions {
                regex: true,
                case_sensitive: false,
                whole_word: false,
                cap: None,
            },
        );
        assert_eq!(m, vec![0..3], "正则 a.c 命中 abc");
    }

    #[test]
    fn case_sensitive_toggle_discriminates() {
        // 判别式·大小写开关：query="Abc" 对文本 "abc"——case_sensitive=true 不命中、
        // false 命中（默认 false 下与既有行为一致）。撤掉 case_sensitive 分支（恒忽略大小写）
        // → 第一个断言红。
        let b = buf("abc");
        let (m, _) = compute_matches_with(
            &b,
            "Abc",
            FindOptions {
                regex: false,
                case_sensitive: true,
                whole_word: false,
                cap: None,
            },
        );
        assert!(m.is_empty(), "区分大小写 → 不命中");
        let (m, _) = compute_matches_with(
            &b,
            "Abc",
            FindOptions {
                regex: false,
                case_sensitive: false,
                whole_word: false,
                cap: None,
            },
        );
        assert_eq!(m, vec![0..3], "忽略大小写 → 命中（默认语义）");
    }

    #[test]
    fn invalid_regex_does_not_panic() {
        // 边界·非法正则：未闭合字符类 "[abc" 编译失败 → 0 命中、不 panic（显式返回空）。
        let b = buf("abc");
        let (m, capped) = compute_matches_with(
            &b,
            "[abc",
            FindOptions {
                regex: true,
                case_sensitive: false,
                whole_word: false,
                cap: None,
            },
        );
        assert!(m.is_empty(), "非法正则 → 0 命中");
        assert!(!capped);
        // 同上契约套在字面量路径（escape 后不可能非法，保语义一致）。
        let (m, _) = compute_matches(&b, "[abc", FIND_MATCH_CAP);
        assert!(m.is_empty());
    }

    #[test]
    fn cap_option_limits_hits() {
        // 边界·上限参数：cap=Some(2) 只回前 2 个非重叠命中；cap=None（不设限）全回。
        let b = buf("x x x x x");
        let (m, capped) = compute_matches_with(
            &b,
            "x",
            FindOptions {
                regex: false,
                case_sensitive: false,
                whole_word: false,
                cap: Some(2),
            },
        );
        assert_eq!(m, vec![0..1, 2..3], "cap=2 只回前 2 个非重叠命中");
        assert!(capped, "达到上限应截断");
        let (m, capped) = compute_matches_with(
            &b,
            "x",
            FindOptions {
                regex: false,
                case_sensitive: false,
                whole_word: false,
                cap: None,
            },
        );
        assert_eq!(m.len(), 5, "不设限 → 全回");
        assert!(!capped);
    }

    #[test]
    fn fresh_for_tracks_toggles() {
        // 开关变化应使匹配表失效（防「旧开关命中新表」）；land 后按新开关重快照 → 恢复新鲜。
        let mut f = FindOverlay::default();
        f.land(3, "ab".into(), vec![0..2], false, true);
        assert!(f.fresh_for(3, "ab"), "默认开关下 → 新鲜");
        f.regex = true;
        assert!(!f.fresh_for(3, "ab"), "正则开关变了 → 匹配表失效");
        f.regex = false;
        f.case_sensitive = true;
        assert!(!f.fresh_for(3, "ab"), "大小写开关变了 → 匹配表失效");
        f.land(3, "ab".into(), vec![0..2], false, true);
        assert!(f.fresh_for(3, "ab"), "新开关下重新落地 → 新鲜");
    }

    #[test]
    fn compute_empty_and_newline_query() {
        let b = buf("abc\nabc");
        assert_eq!(compute_matches(&b, "", FIND_MATCH_CAP), (Vec::new(), false));
        assert_eq!(
            compute_matches(&b, "a\nb", FIND_MATCH_CAP),
            (Vec::new(), false),
            "含换行查询不匹配"
        );
    }

    #[test]
    fn compute_cjk_and_emoji_byte_offsets() {
        // 中文/emoji 行内匹配的字节区间必须落在字符边界上（不串位）。
        let b = buf("中文查找查找🎉\n下一行查找");
        let (m, _) = compute_matches(&b, "查找", FIND_MATCH_CAP);
        // 行 0 "中文查找查找🎉"："中"3B+"文"3B=6，两次「查找」各 6B → 6..12、12..18；
        // 行 0 共 22B + "\n"=23 → 行 1 "下一行查找"（"下一行" 9B + 行首 23 = 32）→ 32..38。
        let expect = vec![6..12, 12..18, 32..38];
        assert_eq!(m, expect);
        for r in &m {
            let s = b.text_in_range(r.clone());
            assert_eq!(s.to_string(), "查找");
        }
    }

    #[test]
    fn step_wraps_around() {
        let mut f = FindOverlay {
            matches: vec![0..2, 5..7, 10..12],
            current: Some(0),
            ..Default::default()
        };
        assert_eq!(f.step(true), Some((1, 5)));
        assert_eq!(f.step(true), Some((2, 10)));
        assert_eq!(f.step(true), Some((0, 0)), "末尾回绕到开头");
        assert_eq!(f.step(false), Some((2, 10)), "开头回绕到末尾");
        assert_eq!(f.step(false), Some((1, 5)));
    }

    #[test]
    fn step_no_match_returns_none() {
        let mut f = FindOverlay::default();
        assert_eq!(f.step(true), None);
        assert_eq!(f.current, None);
    }

    #[test]
    fn row_highlights_local_and_current_flag() {
        let b = buf("aaa bbb aaa\nccc aaa");
        let mut f = FindOverlay {
            visible: true,
            matches: vec![0..3, 8..11, 16..19],
            current: Some(1),
            ..Default::default()
        };
        // 行 0："aaa bbb aaa"（行内本地区间 0..9）→ 命中 0..3、8..11-8=8..11 → 本地 8..11
        let r0 = f.row_highlights(&b, 0);
        assert_eq!(
            r0,
            vec![(0..3, false), (8..11, true)],
            "行 0 两命中、第 2 个为当前"
        );
        // 行 1（ls=12）："ccc aaa" → 命中 16..19 → 本地 4..7、非当前
        let r1 = f.row_highlights(&b, 1);
        assert_eq!(r1, vec![(4..7, false)]);
        // 空行 / 越界行 → 空
        assert!(f.row_highlights(&b, 3).is_empty(), "越界行无高亮");
        // 未可见 → 空
        f.visible = false;
        assert!(f.row_highlights(&b, 0).is_empty());
    }

    #[test]
    fn status_formats() {
        let mut f = FindOverlay::default();
        assert_eq!(f.status(0), "无匹配");
        f.matches = vec![0..1, 2..3, 4..5];
        f.current = Some(0);
        assert_eq!(f.status(0), "1/3");
        f.current = Some(2);
        assert_eq!(f.status(0), "3/3");
        f.matches = vec![0..1];
        f.capped = true;
        assert_eq!(f.status(0), format!("1/{}+", FIND_MATCH_CAP));
    }

    #[test]
    fn land_and_fresh_for() {
        let mut f = FindOverlay::default();
        f.land(3, "ab".into(), vec![0..2, 4..6], false, true);
        assert_eq!(f.last_query, "ab");
        assert_eq!(f.current, Some(0));
        assert!(f.fresh_for(3, "ab"), "同版本同词 → 新鲜");
        assert!(!f.fresh_for(4, "ab"), "版本变了 → 失效");
        assert!(!f.fresh_for(3, "ac"), "词变了 → 失效");
        f.invalidate();
        assert!(!f.fresh_for(3, "ab"), "置脏 → 失效");
        assert!(f.take_scan_request().is_some(), "脏标记可取走扫描请求");
        assert!(f.take_scan_request().is_none(), "取走即清");
    }

    #[test]
    fn close_bar_preserves_last_query_and_clears() {
        let mut f = FindOverlay {
            query: "ab".into(),
            last_query: "ab".into(),
            matches: vec![0..2],
            current: Some(0),
            visible: true,
            open: true,
            ..Default::default()
        };
        f.close_bar();
        assert!(!f.open && !f.visible);
        assert!(f.matches.is_empty());
        assert_eq!(f.last_query, "ab", "last_query 保留供 F3 复用");
        assert_eq!(f.query, "ab", "query 保留（F3 复用词源）");
        // 关条清空大档后台产物（total / 桶画像），防残留。
        let mut f2 = FindOverlay::default();
        f2.land_detailed(1, "ab".into(), vec![0..2], true, 500, vec![1, 2], 10, true);
        assert_eq!(f2.total, Some(500));
        f2.close_bar();
        assert_eq!(f2.total, None);
        assert!(f2.buckets.is_empty());
    }

    #[test]
    fn restore_cached_recovers_same_query_and_rejects_stale() {
        // 判别式：同词重开 = 零扫描恢复（fix #4）。`land` 写缓存 → `close_bar` 清展示
        // 字段但保留缓存 → `restore_cached` 恢复完整结果；改词/改版本/改开关任一变化
        // → 拒绝恢复（走正常重扫）。
        let mut f = FindOverlay::default();
        f.query = "ab".to_string();
        f.land(3, "ab".into(), vec![0..2, 5..7], false, true);
        assert_eq!(f.matches.len(), 2);
        assert_eq!(f.current, Some(0));
        f.close_bar();
        assert!(f.matches.is_empty(), "关条清空展示匹配表");
        assert_eq!(f.total, None, "关条清空展示 total");
        assert_eq!(
            f.current, None,
            "关条清空展示当前命中（F3/重开再用 restore_cached 定位）"
        );
        // 同词重开：恢复匹配表 + 精确 total，免重扫。
        assert!(f.restore_cached(3), "同 (版本,词,开关) → 恢复");
        assert_eq!(f.matches, vec![0..2, 5..7]);
        assert_eq!(f.current, Some(0), "恢复后定位首个");
        assert!(f.visible, "恢复后重新可见（F3 拉高亮）");

        // 各失效键变化 → 拒绝恢复：
        let mut g = FindOverlay::default();
        g.query = "ab".to_string();
        g.land(3, "ab".into(), vec![0..2], false, true);
        g.close_bar();
        g.query = "ac".to_string();
        assert!(!g.restore_cached(3), "改词 → 拒绝");

        let mut h = FindOverlay::default();
        h.query = "ab".to_string();
        h.land(3, "ab".into(), vec![0..2], false, true);
        h.close_bar();
        assert!(!h.restore_cached(4), "版本变（编辑）→ 拒绝");

        let mut i = FindOverlay::default();
        i.query = "ab".to_string();
        i.land(3, "ab".into(), vec![0..2], false, true);
        i.close_bar();
        i.regex = true;
        assert!(!i.restore_cached(3), "正则开关变 → 拒绝");

        // 空查询不缓存（清空重开 = 空态，无结果可恢复）。
        let mut j = FindOverlay::default();
        j.land(3, "".into(), vec![], false, false);
        j.close_bar();
        assert!(!j.restore_cached(3), "空查询无缓存");
    }

    // -----------------------------------------------------------------
    // `scan_matches_full`（大档后台全扫：匹配 + 精确 total + 桶密度画像）
    // -----------------------------------------------------------------

    /// 测试用顺序行游标：`BufLineWalker`（`line_view` 借用视图；与 view 层后台
    /// `RopeLineWalker` 同构，行首偏移累计）。
    fn buf_line(b: &Buffer) -> BufLineWalker<'_> {
        BufLineWalker::new(b)
    }

    #[test]
    fn scan_full_matches_total_and_buckets() {
        // 10 行、3 桶：行 0 命中 1、行 4 命中 1、行 9 命中 1。
        // 桶分段（b = row×3/10）：行 {0,1,2}→桶0，行 {3,4,5,6}→桶1，行 {7,8,9}→桶2。
        let b = buf("hit\nxxxx\nxxxx\nxxxx\nhit\nxxxx\nxxxx\nxxxx\nxxxx\nhit end");
        let opts = FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: Some(FIND_MATCH_CAP),
        };
        let mut line = buf_line(&b);
        let r = scan_matches_full(b.line_count(), &mut line, "hit", opts, 3);
        // 匹配字节偏移（演算）：行 0 "hit\n" 4B → "hit"@0..3；行 4 首 = 4+3×5=19（hit=3+1、
        // xxxx+↳=5）→ "hit"@19..22；行 9 首 = 19+4×5=43（末行 "hit end" 无尾换行）→ "hit"@43..46。
        assert_eq!(
            r.matches,
            vec![0..3, 19..22, 43..46],
            "升序非重叠匹配（行内字节偏移）"
        );
        assert_eq!(r.total, 3, "精确总数 = 3");
        assert!(!r.capped);
        assert_eq!(r.buckets, vec![1, 1, 1], "三桶各一枚命中");
        assert_eq!(r.bucket_lines, 10);
    }

    #[test]
    fn scan_full_cap_truncates_matches_but_total_exact() {
        // 300 个命中超 cap=200：matches 只含前 200、capped=true，但 total 精确 = 300。
        let b = buf(&"xx".repeat(300));
        let opts = FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: Some(200),
        };
        let mut line = buf_line(&b);
        let r = scan_matches_full(b.line_count(), &mut line, "xx", opts, 2);
        assert_eq!(r.matches.len(), 200);
        assert!(r.capped, "命中总数超 cap 应截断");
        assert_eq!(r.total, 300, "即使截断，全扫仍给精确总数");
        // 桶计数合 = 精确总数（桶画像不因截断丢失）。
        let sum: u32 = r.buckets.iter().sum();
        assert_eq!(sum as usize, r.total, "桶命中合计 = 精确总数");
    }

    #[test]
    fn scan_full_zero_length_filtered() {
        // 正则 `a*` 在字符间产零长匹配：统一滤掉（与 `compute_matches_with` 同口径）。
        let b = buf("abc");
        let opts = FindOptions {
            regex: true,
            case_sensitive: false,
            whole_word: false,
            cap: None,
        };
        let mut line = buf_line(&b);
        let r = scan_matches_full(b.line_count(), &mut line, "a*", opts, 1);
        assert_eq!(r.total, 1, "只计非零长命中（'a'@0..1）");
        assert_eq!(r.matches, vec![0..1]);
    }

    #[test]
    fn scan_full_empty_and_invalid_query() {
        let b = buf("abc\nabc");
        let opts = FindOptions::default();
        let mut line = buf_line(&b);
        let r0 = scan_matches_full(b.line_count(), &mut line, "", opts, 3);
        assert_eq!(r0.total, 0);
        assert!(r0.buckets.iter().all(|&x| x == 0));
        let mut line1 = buf_line(&b);
        let r1 = scan_matches_full(b.line_count(), &mut line1, "a\nb", opts, 3);
        assert_eq!(r1.total, 0, "含换行查询不匹配");
        // 非法正则 → 0 命中、不 panic。
        let roi = FindOptions {
            regex: true,
            ..Default::default()
        };
        let mut line2 = buf_line(&b);
        let r2 = scan_matches_full(b.line_count(), &mut line2, "[abc", roi, 3);
        assert_eq!(r2.total, 0);
    }

    #[test]
    fn scan_full_empty_doc_safe() {
        let b = buf("");
        let opts = FindOptions::default();
        let mut line = buf_line(&b);
        let r = scan_matches_full(b.line_count(), &mut line, "x", opts, 4);
        assert_eq!(r.matches, Vec::<Range<usize>>::new());
        assert_eq!(r.total, 0);
        assert_eq!(r.buckets, vec![0; 4], "空文档桶画像有界（全 0）");
    }

    #[test]
    fn scan_full_first_and_last_line_bucket_edges() {
        // 首行/末行命中落进首/末桶（边界：row×B/N 取整不越界）。
        let mut lines: Vec<String> = (0..10).map(|i| format!("line{i}")).collect();
        lines[0].push_str(" needle");
        lines[9].push_str(" needle");
        let text = lines.join("\n");
        let b = buf(&text);
        let opts = FindOptions::default();
        let mut line = buf_line(&b);
        let r = scan_matches_full(b.line_count(), &mut line, "needle", opts, 3);
        assert!(r.buckets[0] >= 1, "首行命中落首桶");
        assert!(r.buckets[2] >= 1, "末行命中落末桶");
        assert_eq!(r.total, 2);
    }

    #[test]
    fn land_detailed_sets_precise_fields_and_status() {
        let mut f = FindOverlay::default();
        f.query = "ab".to_string(); // 守卫：query 需与落地词一致（生产路径恒一致）
        f.land_detailed(
            3,
            "ab".into(),
            vec![0..2],
            true,
            42,
            vec![1u32, 2],
            100,
            true,
        );
        assert_eq!(f.total, Some(42));
        assert_eq!(f.buckets, vec![1, 2]);
        assert_eq!(f.bucket_lines, 100);
        assert!(f.capped, "命中超上限仍截断");
        // 大档全扫精确：status 显示 i/精确N（需求「status 精确」），不再 "i/N+"。
        assert_eq!(f.status(3), "1/42");
        // `land`（小档同步路径）一律清空大档产物 → 复原既有「i/N+」语义。
        f.land(3, "ab".into(), vec![0..2], true, true);
        assert_eq!(f.total, None);
        assert!(f.buckets.is_empty());
        assert_eq!(f.status(3), format!("1/{}+", FIND_MATCH_CAP));
    }

    // -----------------------------------------------------------------
    // `scan_span`（两阶段：A 早停收集前 cap + B 续扫补精确 total/桶）
    // -----------------------------------------------------------------

    /// 300 行、行 {0, 20, 60, 100, 200, 299} 各含一次 "needle"（共 6 命中）的文档。
    fn span_fixture() -> Buffer {
        let mut lines: Vec<String> = (0..300).map(|i| format!("x{i}")).collect();
        for ln in [0usize, 20, 60, 100, 200, 299] {
            lines[ln].push_str(" needle");
        }
        Buffer::new(&lines.join("\n"))
    }

    #[test]
    fn scan_span_a_early_stop_then_b_continues() {
        let b = span_fixture();
        let mut line = buf_line(&b);
        let opts = FindOptions::default();
        // 阶段 A：cap=3 → 扫到第 3 个命中（行 60）后早停；命中 cap 行整行计数。
        let a = scan_span(
            &mut line,
            0,
            b.line_count(),
            b.line_count(),
            "needle",
            opts,
            3,
            true,
            true,
            8,
        );
        assert!(a.early_stopped, "cap=3 → 第 3 命中（行 60）触顶早停");
        assert_eq!(a.matches.len(), 3);
        // 前 3 命中 = 行 {0, 20, 60} 的 "needle"（字节区间落在字符边界）。
        for r in &a.matches {
            assert_eq!(
                b.text_in_range(r.clone()).to_string(),
                "needle",
                "A 命中区间取回 'needle'"
            );
        }
        assert_eq!(a.total, 3, "A 段精确命中 = 3（含触发 cap 行的整行计数）");
        // 阶段 B：从 A 停行续扫到 EOF → 补剩余 3 命中。
        let b_span = scan_span(
            &mut line,
            a.next_row,
            b.line_count(),
            b.line_count(),
            "needle",
            opts,
            3,
            false,
            false,
            8,
        );
        assert!(!b_span.early_stopped);
        assert_eq!(b_span.total, 3, "B 段续扫补尾 3 命中（行 100/200/299）");
        assert_eq!(a.total + b_span.total, 6, "A+B 精确总数 = 全档 6 命中");
        // 桶合并后合计 = 全档命中（桶以 doc_lines 全局分桶，跨段可累加）。
        let mut merged = vec![0u32; 8];
        for (i, &v) in a.buckets.iter().enumerate() {
            merged[i] += v;
        }
        for (i, &v) in b_span.buckets.iter().enumerate() {
            merged[i] += v;
        }
        assert_eq!(merged.iter().sum::<u32>(), 6, "A+B 桶合计 = 精确总数");
        assert!(merged[0] >= 1, "首行命中落首桶");
        assert!(merged[7] >= 1, "末行命中落末桶");
    }

    #[test]
    fn scan_span_rare_reaches_eof_no_early_stop() {
        // 稀有词/命中少（< cap）：阶段 A 扫到 EOF 未早停，产物即全量答案。
        let b = span_fixture();
        let mut line = buf_line(&b);
        let opts = FindOptions::default();
        let a = scan_span(
            &mut line,
            0,
            b.line_count(),
            b.line_count(),
            "needle",
            opts,
            200,
            true,
            true,
            8,
        );
        assert!(!a.early_stopped, "6 命中 < cap=200 → 不早停");
        assert_eq!(a.next_row, b.line_count(), "扫满整个文档");
        assert_eq!(a.matches.len(), 6, "全部命中都收集");
        assert_eq!(a.total, 6);
        assert_eq!(a.buckets.iter().sum::<u32>(), 6, "桶画像完整");
    }

    #[test]
    fn scan_span_a_only_collects_up_to_cap_counting_full_rows() {
        // 行 0 有 3 个命中、cap=2：cap 在第 0 行进第 2 命中触顶 → 早停、仅收集前 2，
        // 但行 0 的 3 个命中全部计入 total（整行完整计数）。
        let b = buf("aaa aaa aaa\nzzz");
        let mut line = buf_line(&b);
        let opts = FindOptions::default();
        let a = scan_span(
            &mut line,
            0,
            b.line_count(),
            b.line_count(),
            "aaa",
            opts,
            2,
            true,
            true,
            4,
        );
        assert!(a.early_stopped);
        assert_eq!(a.matches.len(), 2, "只收集前 2 命中");
        assert_eq!(a.total, 3, "触顶行（行 0）的 3 个命中全部计入精确计数");
        assert_eq!(a.next_row, 1, "从行 1 续扫");
    }

    #[test]
    fn scan_span_empty_and_invalid_query() {
        let b = buf("abc\nabc");
        let mut line = buf_line(&b);
        let opts = FindOptions::default();
        let e = scan_span(
            &mut line,
            0,
            b.line_count(),
            b.line_count(),
            "",
            opts,
            10,
            true,
            true,
            4,
        );
        assert_eq!(e.total, 0);
        assert!(!e.early_stopped);
        assert_eq!(e.buckets, vec![0; 4]);
    }

    #[test]
    fn status_shows_scanning_while_inflight_without_matches() {
        let mut f = FindOverlay::default();
        assert_eq!(f.status(0), "无匹配", "未开启扫描：空态维持现状");
        f.scanning = true;
        assert_eq!(
            f.status(0),
            "扫描中…",
            "在途且 matches 空 → 不得报「无匹配」"
        );
        // A 落地（matches 非空）→ 即使 scanning 仍 true（B 在途）也显示命中计数。
        f.query = "ab".to_string(); // 守卫：query 需与落地词一致（生产路径恒一致）
        f.matches = vec![0..2];
        f.current = Some(0);
        f.land(1, "ab".into(), vec![0..2], true, true); // land 清 scanning
        assert_eq!(f.status(1), format!("1/{}+", FIND_MATCH_CAP));
        // 守卫：query 与落地词不一致（在途/已失效）→ 旧结果不让冒充，统一「扫描中…」。
        f.query = "ac".to_string();
        assert_eq!(
            f.status(1),
            "扫描中…",
            "旧结果（词不一致）不得显示为当前计数"
        );
        // 稀有词完成精确 0 命中 → 「无匹配」（扫描结束）。
        let mut g = FindOverlay::default();
        g.scanning = true;
        g.land_detailed(1, "ab".into(), vec![], false, 0, vec![0], 1, true);
        assert_eq!(g.status(1), "无匹配", "扫描完成精确 0 命中才显示「无匹配」");
    }

    // -----------------------------------------------------------------
    // L1/L2/L3：字面量字节快路径 + 零拷贝行视图 + whole_word 词边界
    // -----------------------------------------------------------------

    /// 旧 regex 路径参照（`regex::escape(query)` + `case_insensitive(!)`，逐行 `find_iter`、
    /// 滤零长）——L1 字节快路径的字节恒等 oracle。`whole_word` 不参与参照（默认关）。
    fn regex_reference(buffer: &Buffer, query: &str, options: FindOptions) -> Vec<Range<usize>> {
        let source = if options.regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let re = regex::RegexBuilder::new(&source)
            .case_insensitive(!options.case_sensitive)
            .build()
            .expect("参照正则应可编译");
        let mut out = Vec::new();
        for row in 0..buffer.line_count() {
            let ls = buffer.line_start(row);
            let line = buffer.line_view(row);
            for m in re.find_iter(line.as_ref()) {
                if m.start() == m.end() {
                    continue;
                }
                out.push(ls + m.start()..ls + m.end());
            }
        }
        out
    }

    /// 判别式·L1/L2 字节恒等护栏：literal 快路径与旧 regex 路径在混合语料上逐字节同结果
    /// （case_sensitive / case_insensitive × ASCII / 非 ASCII needle × 行边界 / `\r\n` /
    /// 标点 / CJK / emoji）。撤掉快路径（恒走 regex）→ 断言仍绿但性能回退——本断言锁的是
    /// 「快路径结果 === 旧路径」的恒等，任一路径偏离 = 红。
    #[test]
    fn literal_fast_path_byte_identical_to_regex_reference() {
        // 语料覆盖：行首/行尾命中、CRLF（`\r`）、CJK、emoji、标点邻接、非 ASCII 不误折叠。
        let text = "test needle TEST TESTED\nxneeded-needle\nHello測試needle🎉\r\nwide needle end";
        let b = buf(text);
        let probes: &[(&str, bool)] = &[
            ("needle", false), // ASCII 忽略大小写 → ByteFold 快路径
            ("NEEDLE", false), // 大写 needle 同样折叠
            ("needle", true),  // 区分大小写 → ByteExact 快路径
            ("neEDLE", true),  // 区分大小写不折叠
            ("测试", false),   // 非 ASCII needle → regex 兜底
            ("🎉", false),     // emoji 单码位 → regex 兜底
            ("Test", true),    // 大小写敏感 + 行边界
        ];
        for (q, cs) in probes {
            let opts = FindOptions {
                regex: false,
                case_sensitive: *cs,
                whole_word: false,
                cap: None,
            };
            let fast = compute_matches_with(&b, q, opts);
            let reference = regex_reference(&b, q, opts);
            assert_eq!(
                fast.0, reference,
                "literal 快路径与 regex 恒等（q={q:?} case_sensitive={cs}）"
            );
        }
    }

    /// L1 字节快路径的真实选取断言：无 k/K/s/S 的 ASCII 忽略大小写 needle 必须走
    /// `ByteFold`（memchr2），区分大小写走 `ByteExact`（memmem），含 s 的走正则兜底。
    /// 撤掉快路径（build 恒回 Regex）→ 后两个 match 断言红。
    #[test]
    fn line_matcher_selects_fast_paths() {
        let opts = |cs: bool| FindOptions {
            regex: false,
            case_sensitive: cs,
            cap: None,
            ..Default::default()
        };
        assert!(
            matches!(
                LineMatcher::build("needle", opts(false), false),
                Some(LineMatcher::ByteFold { .. })
            ),
            "无特殊折叠字母的 ASCII 忽略大小写 → ByteFold 快路径"
        );
        assert!(
            matches!(
                LineMatcher::build("needle", opts(true), false),
                Some(LineMatcher::ByteExact { .. })
            ),
            "区分大小写 → ByteExact 快路径"
        );
        assert!(
            matches!(
                LineMatcher::build("test", opts(false), false),
                Some(LineMatcher::Regex(_))
            ),
            "含 s 且文档未证无 ſ/K → 正则兜底保字节恒等"
        );
        assert!(
            matches!(
                LineMatcher::build("test", opts(false), true),
                Some(LineMatcher::ByteFold { .. })
            ),
            "含 s 但文档无 ſ/K（no_special_fold）→ 放行 ByteFold 快路径"
        );
        assert!(
            matches!(
                LineMatcher::build("测试", opts(false), false),
                Some(LineMatcher::Regex(_))
            ),
            "非 ASCII needle 忽略大小写 → 正则兜底"
        );
        assert!(
            LineMatcher::build(
                "[abc",
                FindOptions {
                    regex: true,
                    ..Default::default()
                },
                false
            )
            .is_none(),
            "非法正则 → None"
        );
    }

    /// 判别式·L3 whole_word 词边界（对齐 Monaco isValidMatch）：撤掉词边界后滤 →
    /// `concat` 内的 "cat" 被误中红。
    #[test]
    fn whole_word_boundary_discriminants() {
        // 默认关（子串匹配）："cat" 命中 "concat" 内的子串（既有序述保持）。
        let b = buf("concat");
        let opts_off = FindOptions {
            whole_word: false,
            cap: None,
            ..Default::default()
        };
        let (m, _) = compute_matches_with(&b, "cat", opts_off);
        assert_eq!(
            m,
            vec![3..6],
            "whole_word 默认关 → 子串命中 'concat'（cat@3..6）"
        );

        // 开 → 前邻/后邻词字符延续单词 → 非整词不命中。
        let opts_on = FindOptions {
            whole_word: true,
            cap: None,
            ..Default::default()
        };
        let (m, _) = compute_matches_with(&b, "at", opts_on);
        assert!(
            m.is_empty(),
            "whole_word 开 → 'at' 在 'concat' 内不命中（左邻 'n' 词字符）"
        );
        let (m, _) = compute_matches_with(&b, "cat", opts_on);
        assert!(
            m.is_empty(),
            "whole_word 开 → 'cat' 在 'concat' 内不命中（左邻 'n' 词字符）"
        );

        // 词后接分隔符（句点）→ 命中（`test.` 含）。
        let b = buf("test.");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert_eq!(m, vec![0..4], "整词 + 后邻 '.' 分隔符 → 命中");

        // CRLF 行尾 → 命中（`test\r\n` 含：`\r` 在行文本内、是分隔符）。
        let b = buf("test\r");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert_eq!(m, vec![0..4], "整词 + CRLF 行尾 → 命中");

        // 词被词字符夹住 → 不命中（左侧 + 右侧都是词字符）。
        let b = buf("xtesty");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert!(m.is_empty(), "前后都是词字符 → 非整词");

        // 两侧空格包围的独立词 → 命中；一侧 `_`（词字符）→ 不命中。
        let b = buf("x test y");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert_eq!(m, vec![2..6], "两侧空格 → 真整词命中");
        let b = buf("x test_y");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert!(m.is_empty(), "后邻 '_'（词字符）→ 'test' 非整词");

        // 行首整词命中（左边界 = 行首）。
        let b = buf("test x");
        let (m, _) = compute_matches_with(&b, "test", opts_on);
        assert_eq!(m, vec![0..4], "行首整词 → 命中");
    }

    /// L3 与 regex 路径协同：whole_word 对正则命中同样后滤（含空格正则）。
    #[test]
    fn whole_word_applies_to_regex_path() {
        let b = buf("cat at scatter");
        let opts = FindOptions {
            regex: true,
            whole_word: true,
            case_sensitive: true,
            cap: None,
        };
        let (m, _) = compute_matches_with(&b, "at", opts);
        assert_eq!(
            m,
            vec![4..6],
            "正则 + whole_word：'at' 只命中独立出现的（'cat'/'scatter' 内不中）"
        );
    }

    /// L3 后台路径（scan_span / scan_matches_full）同源后滤：整词开关对后台全档扫
    /// 的 total / 桶计数同样生效——撤掉 scan_span 里的 `whole_word` 后滤 → B 段 total
    /// 回退为子串计数（'at' 在 'cat'/'scatter' 内被误计）→ 红。
    #[test]
    fn whole_word_applies_to_scan_span_backend() {
        let b = buf("cat at scatter\nat end\nbat");
        let opts_on = FindOptions {
            whole_word: true,
            cap: None,
            ..Default::default()
        };
        let mut w_on = BufLineWalker::new(&b);
        let r_on = scan_matches_full(b.line_count(), &mut w_on, "at", opts_on, 2);
        assert_eq!(
            r_on.matches,
            vec![
                b.line_start(0) + 4..b.line_start(0) + 6,
                b.line_start(1)..b.line_start(1) + 2
            ],
            "后台整词：'at' 只命中独立词（行 0 空格包围 + 行 1 行首）"
        );
        assert_eq!(r_on.total, 2, "后台整词精确总数 = 2");

        let opts_off = FindOptions {
            whole_word: false,
            cap: None,
            ..Default::default()
        };
        let mut w_off = BufLineWalker::new(&b);
        let r_off = scan_matches_full(b.line_count(), &mut w_off, "at", opts_off, 2);
        assert_eq!(r_off.total, 5, "子串对照：'cat'/'scatter'/'bat' 内嵌也命中");
    }

    /// L3·开关快照失效：whole_word 开关翻转 → `fresh_for` 判匹配表失效（防旧开关命中新表）。
    #[test]
    fn whole_word_toggle_invalidates_fresh() {
        let mut f = FindOverlay::default();
        f.land(3, "test".into(), vec![0..4], false, true);
        assert!(f.fresh_for(3, "test"), "默认 whole_word=false → 新鲜");
        f.whole_word = true;
        assert!(!f.fresh_for(3, "test"), "整词开关变了 → 匹配表失效");
        f.land(3, "test".into(), vec![0..4], false, true);
        assert!(f.fresh_for(3, "test"), "新开关下重新落地 → 新鲜");
    }

    /// L2·零拷贝行视图与跨 chunk 行正确性：小行 Borrowed 零拷贝；>1024 字符超长单行
    /// 跨多个 rope 叶 → `Cow::Owned` 拼接，匹配/字节偏移仍正确（边界测试）。
    #[test]
    fn line_view_zero_copy_and_cross_chunk_line_correct() {
        use std::borrow::Cow;
        // 小行：单叶 → Borrowed 零拷贝。
        let b = buf("hello\nworld");
        assert!(
            matches!(b.line_view(0), Cow::Borrowed(_)),
            "小行应为 Borrowed 零拷贝"
        );
        assert_eq!(b.line_view(0).as_ref(), "hello");

        // 超长单行（rope 默认叶 1024 字符 → 3000 字符跨多叶）→ Owned 拼接仍正确。
        let long = format!("{}needle{}", "x".repeat(1500), "y".repeat(1500));
        let b2 = buf(&long);
        assert!(
            matches!(b2.line_view(0), Cow::Owned(_)),
            ">1024 字符跨叶单行应走 Owned 拼接（非零拷贝兜底）"
        );
        let (m, _) = compute_matches_with(&b2, "needle", FindOptions::default());
        assert_eq!(m, vec![1500..1506], "跨 chunk 行字面量命中字节偏移正确");

        // 后台扫描路径（scan_span/scan_matches_full）在含跨 chunk 行的文档上同样正确。
        let text = format!("{}\n{}\nneedle", long, "abc");
        let b3 = buf(&text);
        let opts = FindOptions::default();
        let mut line3 = buf_line(&b3);
        let r = scan_matches_full(b3.line_count(), &mut line3, "needle", opts, 2);
        assert_eq!(r.total, 2, "跨 chunk 行 + 普通行各 1 命中");
        assert_eq!(
            r.matches,
            vec![0 + 1500..0 + 1506, b3.line_start(2)..b3.line_start(2) + 6]
        );
    }

    /// L1·fast path 对非重叠 + 上限截断语义与旧路径一致（含 `\r` 邻接不误折叠）。
    #[test]
    fn literal_fast_path_non_overlap_and_cap() {
        let b = buf("aaaa\nbbbb");
        let opts_none = FindOptions {
            case_sensitive: false,
            whole_word: false,
            cap: None,
            ..Default::default()
        };
        let (m, capped_none) = compute_matches_with(&b, "aa", opts_none);
        assert_eq!(m, vec![0..2, 2..4], "非重叠：'aaaa' 内两处 'aa'");
        assert!(!capped_none);
        // 字节恒等：与旧 regex 参照逐字节同结果。
        assert_eq!(m, regex_reference(&b, "aa", opts_none));
        // 上限截断：cap=2 且全档恰 2 命中 → 达上限截断（matches.len() >= cap）。
        let opts_cap = FindOptions {
            case_sensitive: false,
            whole_word: false,
            cap: Some(2),
            ..Default::default()
        };
        let (m2, capped2) = compute_matches_with(&b, "aa", opts_cap);
        assert_eq!(m2, vec![0..2, 2..4]);
        assert!(capped2, "cap=2 恰等于命中数 → 达上限截断");
        // 跨行 + 换行边界不误折叠（ByteFold 对行尾 `\n` 不属于本行文本，天然不跨界）。
        let b2 = buf("aaX\nCaa");
        let opts_ci = FindOptions {
            case_sensitive: false,
            whole_word: false,
            cap: None,
            ..Default::default()
        };
        let (m3, _) = compute_matches_with(&b2, "aa", opts_ci);
        assert_eq!(
            m3,
            vec![0..2, 5..7],
            "行 0 'aa' + 行 1 'Caa'（忽略大小写）的 'aa'@5..7"
        );
    }

    /// L2·`RopeLineWalker` 行首偏移累计逐字节 == `line_start_offset(row)`（判别式：
    /// 把 `ls += 行len+1` 的步长改错——CRLF 按 2 字节换行计、或行内容丢 `\r`——
    /// 断言红）。覆盖：CRLF 行、行内含 `\r`、CJK/emoji 多字节、尾换行幻影空行、
    /// 非 0 起始 `seek`、空文档。ropey `metric_lines_lf` 下仅 `\n` 是换行、`\r` 留在
    /// 行内容里（`slice_line` 含 `\r`、剥尾 `\n`）→ 行首累计 `+1` 与真实树下降逐字节一致。
    #[test]
    fn rope_line_walker_offsets_exactly_match_line_starts() {
        use crate::rope_ext::RopeExt;
        for text in [
            "",
            "a\n",
            "a\r\nb",
            "a\r\nb\nc",
            "x\r",
            "行中\n中文🎉测试\r\n尾行",
            "aa\rb\n\nlast",
        ] {
            let rope = ropey::Rope::from(text);
            let n = rope.lines_len();
            let mut w = RopeLineWalker::new(&rope);
            w.seek(0);
            let mut row = 0;
            while let Some((ls, t)) = w.line() {
                assert_eq!(ls, rope.line_start_offset(row), "row={row} text={text:?}");
                assert_eq!(t.as_ref(), rope.slice_line(row).to_string());
                row += 1;
            }
            assert_eq!(row, n, "walker 应覆盖全部行（text={text:?}）");
        }
        // 非 0 起始 seek：累计自 seek 点起正确。
        let mid = ropey::Rope::from("a\r\nb\n中文c");
        let mut w = RopeLineWalker::new(&mid);
        w.seek(1);
        let (ls1, t1) = w.line().unwrap();
        assert_eq!(ls1, mid.line_start_offset(1));
        assert_eq!(t1.as_ref(), mid.slice_line(1).to_string());
        let (ls2, _) = w.line().unwrap();
        assert_eq!(ls2, mid.line_start_offset(2));
    }

    // -----------------------------------------------------------------
    // 整档连续扫描（`scan_contiguous`）：字节恒等护栏 + 两阶段 + 行语义
    // -----------------------------------------------------------------

    /// 整档连续扫描的一次**全量**收集（cap 不触发 → `at_cap=false`、匹配/总数/桶即全量），
    /// 供与旧逐行路径 [`scan_matches_full`] 同口径对比。
    fn full_contiguous(
        text: &str,
        query: &str,
        options: FindOptions,
        buckets: usize,
    ) -> ContiguousScanResult {
        let doc_lines = count_lf_lines(text);
        scan_contiguous(
            text,
            query,
            options,
            usize::MAX,
            0,
            0,
            text.len(),
            doc_lines,
            buckets,
            test_no_special_fold(text),
            true,
            false,
        )
    }

    /// 文本是否不含 ſ(U+017F, C5BF)/K(U+212A, E284AA)（测试侧 `materialize_contiguous`
    /// 的 `no_special_fold` 判据的等价实现）。
    fn test_no_special_fold(s: &str) -> bool {
        let b = s.as_bytes();
        let mut i = 0usize;
        while i + 1 < b.len() {
            match b[i] {
                0xC5 if b[i + 1] == 0xBF => return false,
                0xE2 if i + 2 < b.len() && b[i + 1] == 0x84 && b[i + 2] == 0xAA => return false,
                _ => i += 1,
            }
        }
        true
    }

    /// LF 行数（= `\n` 数 + 1，与 ropey `LineType::LF` 的 `lines_len` 一致；空文本 = 1）。
    fn count_lf_lines(s: &str) -> usize {
        s.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1
    }

    /// 判别式·**整档连续扫 ≡ 旧逐行扫**（字节恒等护栏，核心）：语料覆盖 CRLF/`\r`/
    /// CJK/emoji/行首行尾/跨字节换行、字面量（ByteExact/ByteFold）+ 正则（含 `^`/`$`/
    /// `.`/否定类 `[^…]`/零长 `a*`）、whole_word 开关、大小写开关。撤掉连续路径（走回
    /// 逐行 B-tree）→ 断言仍绿但性能回退——本测试锁的是「连续路径结果 === 旧逐行路径」，
    /// 任一路径偏离 = 红。
    #[test]
    fn contiguous_byte_identical_to_line_scan() {
        let corpus = [
            "hit\nxxxx\nhit end",                 // 行首/行尾/多行
            "test\r\nTEST TESTED\r\nxntest",      // CRLF，`\r` 在行内容里
            "中文查找查找🎉\n下一行查找",         // CJK/emoji 多字节
            "cat at scatter\nat end\nbat",        // 整词
            "a\rb\n\nlast",                       // 行内 `\r` + 空行 + CR 行尾
            "prefix ^notcaret $dollar . dot end", // 正则锚/点/字面 `$`/`.` 邻接
            "line0\nline1\nline2\nline3",         // 均匀多行（桶分布）
            "",                                   // 空文档
            "single",                             // 无尾换行单行
        ];
        // (query, FindOptions) 探针集：每 (语料 × 探针) 一组全量对比。
        let probe = |_q: &str, regex: bool, cs: bool, ww: bool| FindOptions {
            regex,
            case_sensitive: cs,
            whole_word: ww,
            cap: None,
        };
        // 字面量探针
        let lit_probes: &[(&str, bool, bool, bool)] = &[
            ("hit", false, false, false),
            ("hit", false, false, true),   // whole_word
            ("HIT", false, false, false),  // 忽略大小写折叠大写→ByteFold
            ("hit", false, true, false),   // 区分大小写→ByteExact
            ("测试", false, false, false), // 非 ASCII 忽略大小写→regex 兜底
            ("a", false, false, false),    // 短 needle
            ("na", false, false, true),    // 整词：准确命中
            ("t", false, false, false),    // 高频单字节
        ];
        let regex_probes: &[(&str, bool, bool, bool)] = &[
            ("^hit", true, false, false), // 行锚：逐行判定（连续路径走逐段）
            ("hit$", true, false, false), // 行尾锚
            (".t", true, false, false),   // `.` 不匹配 `\n`（逐段=逐行）
            ("[^a]", true, false, false), // 否定类：不得命中 `\n`（逐段语义关键）
            ("a*", true, false, false),   // 零长匹配统一滤
            ("^", true, false, false),    // 纯行首锚→逐行空行也匹配？逐段语义比照
            ("ne", true, true, false),    // 正则 + 大小写敏感
            ("at", true, false, true),    // 正则 + whole_word
        ];
        for text in corpus {
            let doc_lines = count_lf_lines(text);
            let line_count = doc_lines;
            for (q, regex, cs, ww) in lit_probes {
                let opts = probe(q, *regex, *cs, *ww);
                // 旧逐行参照（BufLineWalker 全档扫，= 旧 `scan_matches_full` 语义）。
                let b = buf(text);
                let mut w = BufLineWalker::new(&b);
                let old = scan_matches_full(line_count, &mut w, q, opts, FIND_BUCKETS);
                let new = full_contiguous(text, q, opts, FIND_BUCKETS);
                assert_eq!(
                    new.matches, old.matches,
                    "字面量连续 vs 逐行恒等（text={text:?} q={q:?} cs={cs} ww={ww}）"
                );
                assert_eq!(
                    new.total, old.total,
                    "字面量连续 vs 逐行 total 恒等（text={text:?} q={q:?}）"
                );
                assert_eq!(
                    new.buckets, old.buckets,
                    "字面量连续 vs 逐行桶恒等（text={text:?} q={q:?}）"
                );
                assert!(!new.at_cap, "cap 不设限 → 不截断");
            }
            for (q, regex, cs, ww) in regex_probes {
                let opts = probe(q, *regex, *cs, *ww);
                let b = buf(text);
                let mut w = BufLineWalker::new(&b);
                let old = scan_matches_full(line_count, &mut w, q, opts, FIND_BUCKETS);
                let new = full_contiguous(text, q, opts, FIND_BUCKETS);
                assert_eq!(
                    new.matches, old.matches,
                    "正则连续(逐段) vs 逐行恒等（text={text:?} q={q:?}）"
                );
                assert_eq!(new.total, old.total, "正则 total 恒等");
                assert_eq!(new.buckets, old.buckets, "正则桶恒等");
                assert!(!new.at_cap);
            }
        }
    }

    // -----------------------------------------------------------------
    // P8 debug 冲刺·special-fold 解禁（无 ſ/K 档放开 k/K/s/S 走 ByteFold 快路径）
    // -----------------------------------------------------------------

    /// 判别式·`no_special_fold` 解禁 s/k 折叠快路径（2026-12-05）：
    /// - 文档无 ſ(U+017F)/K(U+212A)（**含混合中文档**）→ `test`(含 s) 放行 ByteFold，
    ///   且与旧 regex 路径逐字节恒等（旧逐行 `scan_matches_full` 为 oracle）；
    /// - 文档含 ſ → 守卫保留（走 regex），保住 `(?i)test` 命中 "teſt" 的 Unicode 折叠语义；
    /// - 判别红：把 `no_special_fold` 误放行（对含 ſ 档强制 ByteFold）→ 漏掉 ſ 命中、total 少 1。
    #[test]
    fn special_fold_unlock_byte_identity_and_guard() {
        let opts = FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: None,
        };
        // 解禁判定：档含 ſ/K → 守卫。
        assert!(test_no_special_fold("plain test x"), "全 ASCII → 无 ſ/K");
        assert!(!test_no_special_fold("teſt"), "含 ſ → 有特殊折叠");
        assert!(!test_no_special_fold("Kelvin"), "含 K → 有特殊折叠");

        // (1) 无 ſ/K 档（混合中文）→ ByteFold 快路径与旧 regex 逐字节恒等。
        let mixed = "中文 test 测试 TEST\nline Test end\n测试test尾巴";
        assert!(test_no_special_fold(mixed), "混合中文档无 ſ/K → 可放行");
        let fast = full_contiguous(mixed, "test", opts, 4);
        let b = buf(mixed);
        let mut w = buf_line(&b);
        let old = scan_matches_full(b.line_count(), &mut w, "test", opts, 4);
        assert_eq!(fast.matches, old.matches, "无 ſ/K 档: 连续快路径恒等旧逐行");
        assert_eq!(fast.total, old.total, "无 ſ/K 档: total 恒等");
        assert_eq!(fast.buckets, old.buckets, "无 ſ/K 档: 桶恒等");

        // (2) 含 ſ 档 → 守卫走 regex，Unicode 折叠命中 "teſt"（ByteFold 会漏 → 判别）。
        let with_long_s = "a teſt b\nplain test\n";
        assert!(!test_no_special_fold(with_long_s));
        let r = full_contiguous(with_long_s, "test", opts, 2);
        let b2 = buf(with_long_s);
        let mut w2 = buf_line(&b2);
        let old2 = scan_matches_full(b2.line_count(), &mut w2, "test", opts, 2);
        assert_eq!(r.matches, old2.matches, "含 ſ 档: 连续(regex 兜底) 恒等旧逐行");
        assert_eq!(r.total, old2.total);
        assert_eq!(r.total, 2, "`(?i)test` 命中 teſt + test（Unicode 折叠）→ total=2");

        // 判别红：误放行（强制 no_special_fold=true）→ ByteFold 漏掉 ſ 命中。
        let forced = scan_contiguous(
            with_long_s,
            "test",
            opts,
            usize::MAX,
            0,
            0,
            with_long_s.len(),
            count_lf_lines(with_long_s),
            2,
            true, // 误放行
            true,
            false,
        );
        assert_eq!(
            forced.total,
            r.total - 1,
            "误放行 ByteFold 会漏 ſ 命中（撤 no_special_fold 守卫 = 红）"
        );
    }

    /// 判别式·两阶段拆分 ≡ 一次全扫：阶段 1 小 cap 触发 `at_cap` 后，阶段 2 从
    /// `next_byte` 分块续扫（只计 total/桶）合并 == 全量；拆掉续扫 → total/桶少。
    #[test]
    fn contiguous_two_stage_matches_full() {
        // 文档：300 行，行 {0, 20, 60, 100, 200, 299} 各一次 "needle"（6 命中），
        // cap=3 → 阶段 1 收 3 个（行 0/20/60），阶段 2 补尾 3 个。
        let text = span_text();
        let doc_lines = count_lf_lines(&text);
        let opts = FindOptions::default();
        // 全量参照（cap 无限）。
        let full = full_contiguous(&text, "needle", opts, 8);
        assert_eq!(full.total, 6);
        assert!(!full.at_cap);
        // 两阶段：cap=3。
        let s1 = scan_contiguous(
            &text,
            "needle",
            opts,
            3,
            0,
            0,
            text.len(),
            doc_lines,
            8,
            test_no_special_fold(&text),
            true,
            true,
        );
        assert!(s1.at_cap, "cap=3 → 阶段 1 触顶");
        assert_eq!(s1.matches.len(), 3);
        assert_eq!(s1.matches, full.matches[..3].to_vec(), "前 3 命中一致");
        // 阶段 2：从 s1.next_byte 分块续扫到 EOF，合计 = 全量。
        let mut total = s1.total;
        let mut buckets = s1.buckets.clone();
        let mut next_byte = s1.next_byte;
        let mut next_row = s1.next_row;
        loop {
            if next_byte >= text.len() {
                break;
            }
            let to = (next_byte + 1024).min(text.len());
            let seg = scan_contiguous(
                &text,
                "needle",
                opts,
                3,
                next_byte,
                next_row,
                to,
                doc_lines,
                8,
                test_no_special_fold(&text),
                false,
                false,
            );
            total += seg.total;
            for (i, &v) in seg.buckets.iter().enumerate() {
                buckets[i] += v;
            }
            next_byte = seg.next_byte;
            next_row = seg.next_row;
        }
        assert_eq!(total, full.total, "两阶段精确 total = 全量");
        assert_eq!(buckets, full.buckets, "两阶段桶合并 = 全量桶");
    }

    /// `span_fixture` 的文本化（供两阶段测试独立构造，不依赖 Buffer）。
    fn span_text() -> String {
        let mut lines: Vec<String> = (0..300).map(|i| format!("x{i}")).collect();
        for ln in [0usize, 20, 60, 100, 200, 299] {
            lines[ln].push_str(" needle");
        }
        lines.join("\n")
    }

    /// 判别式·cap 触发行**整行完整计数** + 两阶段续扫不重不漏：行 0 有 4 个命中、
    /// cap=2 → 阶段 1 把行 0 的 4 个全部计入 total/桶，阶段 2 从行 1 续扫补尾。
    /// 拆掉「cap 行整行计数」→ 阶段 1 total 只 =2（红）。
    #[test]
    fn contiguous_cap_line_full_counted_and_continuation() {
        let text = "aaa aaa aaa aaa\nzzz aaa\n";
        let doc_lines = count_lf_lines(&text);
        let opts = FindOptions::default();
        let full = full_contiguous(&text, "aaa", opts, 4);
        assert_eq!(full.total, 5, "行 0 四 + 行 1 一");
        let s1 = scan_contiguous(
            &text,
            "aaa",
            opts,
            2,
            0,
            0,
            text.len(),
            doc_lines,
            4,
            test_no_special_fold(&text),
            true,
            true,
        );
        assert!(s1.at_cap);
        assert_eq!(s1.matches.len(), 2, "只收前 2");
        // cap 行（行 0）4 个命中全计入阶段 1 total（整行完整计数，与旧 scan_span 同语义）。
        assert_eq!(s1.total, 4, "阶段 1 已含 cap 行全部 4 命中");
        assert_eq!(s1.next_byte, "aaa aaa aaa aaa\n".len(), "续扫从行 1 行首");
        // 阶段 2 从行 1 补 1 命中。
        let s2 = scan_contiguous(
            &text,
            "aaa",
            opts,
            2,
            s1.next_byte,
            s1.next_row,
            text.len(),
            doc_lines,
            4,
            test_no_special_fold(&text),
            false,
            false,
        );
        assert_eq!(s2.total, 1, "阶段 2 补尾 1 命中");
        assert_eq!(s1.total + s2.total, full.total, "两阶段合计 = 全量 5");
        // 桶合并 = 全量（行 0→桶 0、行 1→桶 1）。
        let mut merged = s1.buckets.clone();
        for (i, &v) in s2.buckets.iter().enumerate() {
            merged[i] += v;
        }
        assert_eq!(merged, full.buckets);
    }

    /// 判别式·正则行语义（`^`/`$`/否定类）在连续路径与旧逐行完全一致：整档单遍正则会红。
    /// 断言以旧逐行 [`scan_matches_full`] 为 oracle（结果取全量对比，不手算字节偏移——
    /// K143）；另加 `[^x]` 不命中 `\n` 的语义点断言（total == 非 x 字符数）。
    #[test]
    fn contiguous_regex_line_semantics_match_per_line() {
        let text = "hit\nxhit\nhitx\nhit hit";
        for (q, regex) in [
            ("^hit", true),
            ("hit$", true),
            ("hit", true),
            ("^", true),
            ("[^x]", true),
        ] {
            let opts = probe_regex_opts(regex, false, false);
            let full = full_contiguous(text, q, opts, 2);
            let b = buf(text);
            let mut w = BufLineWalker::new(&b);
            let old = scan_matches_full(b.line_count(), &mut w, q, opts, 2);
            assert_eq!(
                full.matches, old.matches,
                "连续(逐段) vs 逐行 matches 恒等（q={q:?}）"
            );
            assert_eq!(full.total, old.total, "total 恒等（q={q:?}）");
            assert_eq!(full.buckets, old.buckets, "桶恒等（q={q:?}）");
        }
        // 否定类不命中换行（逐段语义）：以旧逐行为 oracle，且 total 不含任何 `\n` 命中
        // （整档单遍正则会中 `\n`）。text2 = 3 行，行内非 x 字符各 3 → total 精确 9。
        let text2 = "hit\nxhit\nhitx";
        let opts2 = probe_regex_opts(true, false, false);
        let r = full_contiguous(text2, "[^x]", opts2, 1);
        let b2 = buf(text2);
        let mut w2 = BufLineWalker::new(&b2);
        let old2 = scan_matches_full(b2.line_count(), &mut w2, "[^x]", opts2, 1);
        assert_eq!(r.total, old2.total, "`[^x]` 与旧逐行 total 一致");
        assert_eq!(r.total, 9, "`[^x]` 不得命中 `\\n`（3 行各 3 个非 x 字符）");
    }

    fn probe_regex_opts(regex: bool, cs: bool, ww: bool) -> FindOptions {
        FindOptions {
            regex,
            case_sensitive: cs,
            whole_word: ww,
            cap: None,
        }
    }

    /// 边界·空文档 / 空查询 / 含换行查询 / 非法正则 → 空结果、不 panic。
    #[test]
    fn contiguous_empty_invalid_and_newline_query() {
        let text = "abc\nabc";
        let opts = FindOptions::default();
        let r = full_contiguous(&text, "", opts, 3);
        assert_eq!(r.total, 0);
        assert!(r.matches.is_empty());
        let r = full_contiguous(&text, "a\nb", opts, 3);
        assert_eq!(r.total, 0, "含换行查询不匹配");
        let roi = probe_regex_opts(true, false, false);
        let r = full_contiguous(&text, "[abc", roi, 3);
        assert_eq!(r.total, 0, "非法正则 → 0 命中、不 panic");
        let r = full_contiguous("", "x", opts, 4);
        assert_eq!(r.total, 0);
        assert_eq!(r.buckets, vec![0; 4], "空文档桶有界（全 0）");
        assert!(!r.at_cap);
    }

    /// 判别式·合成长档分块续扫 row 连续（行号簿记防跨块漏数/重数）：400k 行每 4 行一次
    /// "test"，cap=200 → 阶段 1 触顶后分 16B 小块续扫到 EOF，全程桶合计 == 精确 total。
    #[test]
    fn contiguous_chunked_continuation_row_continuity() {
        let mut lines = Vec::with_capacity(20_000);
        for i in 0..20_000usize {
            lines.push(if i % 4 == 0 {
                "xxxx test".to_string()
            } else {
                "xxxxx".to_string()
            });
        }
        let text = lines.join("\n");
        let doc_lines = count_lf_lines(&text);
        let opts = FindOptions::default();
        let full = full_contiguous(&text, "test", opts, 16);
        assert!(full.total > 200);
        let s1 = scan_contiguous(
            &text,
            "test",
            opts,
            200,
            0,
            0,
            text.len(),
            doc_lines,
            16,
            test_no_special_fold(&text),
            true,
            true,
        );
        assert!(s1.at_cap);
        let mut total = s1.total;
        let mut buckets = s1.buckets.clone();
        let mut next_byte = s1.next_byte;
        let mut next_row = s1.next_row;
        loop {
            if next_byte >= text.len() {
                break;
            }
            let to = (next_byte + 64).min(text.len()); // 故意用极小块强化跨块簿记
            let seg = scan_contiguous(
                &text,
                "test",
                opts,
                200,
                next_byte,
                next_row,
                to,
                doc_lines,
                16,
                test_no_special_fold(&text),
                false,
                false,
            );
            total += seg.total;
            for (i, &v) in seg.buckets.iter().enumerate() {
                buckets[i] += v;
            }
            next_byte = seg.next_byte;
            next_row = seg.next_row;
        }
        assert_eq!(total, full.total, "分块续扫精确 total = 全量");
        assert_eq!(buckets, full.buckets, "分块续扫桶合并 = 全量桶");
        assert_eq!(
            buckets.iter().sum::<u32>() as usize,
            total,
            "桶合计 = total"
        );
    }
}
