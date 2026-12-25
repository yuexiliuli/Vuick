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
use crate::rope_ext::{mem_find_byte, mem_find_byte2, mem_find_needle, ChunkCursor};

/// 匹配收集上限：达到即停止收集（`capped=true`），导航只在上限内回绕。
/// 200 = 首屏高频查询的实用上限：再多匹配对「跳下一个」无增益且拖慢收集/内存/绘制。
pub const FIND_MATCH_CAP: usize = 200;

/// 全文桶密度画像的**固定桶数**（大档后台全扫时把「文档行范围」按此分桶，每桶记录
/// 命中数）：有界、与文档大小无关（126MB / 3.29M 行也仅 256 个标记，内存/绘制 O(1)）。
/// 取 256：桶足够粗，高频词「全部落档首」时桶分布仍能覆盖整条轨道（治概览标尺
/// 聚顶不可见）；再密（1024）只增加标记数、对轨道像素（~几百 px）无增益。
pub const FIND_BUCKETS: usize = 256;

/// 字面量块扫的 needle 长度上限（= rope 一整叶 MAX_TEXT_SIZE，ropey 默认 1024 字符）：
/// needle < 此值时跨块命中至多跨 1 块界、一个下一叶的 `head` 恒可覆盖 → 边界窗不漏；
/// ≥ 此值（可跨 ≥2 块界）在 [`scan_contiguous_rope`] 统一退逐行 regex（转义后等价）。
pub const LITERAL_MAX_NEEDLE: usize = 1024;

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

/// 匹配集合的**显式完成态**（与 `capped`/`total` 正交，避免调用方靠单一公式猜测）：
/// - `Idle`：无有效结果（默认 / `close_bar` / `invalidate` 之后）；
/// - `Partial`：阶段 A 部分结果已落地、等待阶段 B 续扫（非终态，`is_settled() == false`）；
/// - `Complete`：扫描已到终态且 `matches` 即本次查询的完整匹配表（小档同步 cap 截断
///   路径的 `land(capped=true)` 亦属此类：该路径自身即终态，后续后台升级会覆写）；
/// - `Degraded`：全档扫描已到 EOF、`total` 精确，但 `matches` 因收集护栏被截断为前
///   cap 个（稳定终态，**不得**当作等待 `Complete` 的 pending）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FindMatchState {
    #[default]
    Idle,
    Partial,
    Complete,
    Degraded,
}

/// 扫描落地时对当前命中/选区/滚动的意图（视图层每轮扫描前置，落地时消费）：
/// - `Keep`：保留当前命中/选区/滚动，只更新 matches/total（阶段 B、阶段 A 已选定后）；
/// - `Inspect`：只按当前选区重算 current，不选匹配、不滚动（打开回忆 / 编辑后重扫 / F3 预热）；
/// - `MoveAfter { anchor }`：按查找起点锚向后找匹配并选中整匹配（仅视口外滚动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FindLandIntent {
    #[default]
    Keep,
    Inspect,
    MoveAfter { anchor: usize },
}

/// 编辑区查找状态机（per-`CodeEditor` 一份；CodeEditor 本身 per-tab → find 状态随 tab
/// 实体独立释放，切换/关闭 tab 无残留高亮/句柄）。
#[derive(Default)]
pub struct FindOverlay {
    /// find 条是否打开（编辑区顶部浮层）。
    pub open: bool,
    /// 是否绘制高亮（Esc 关条 → false；F3 复用导航会重新拉起）。
    pub visible: bool,
    /// 替换行是否展开（Ctrl+H 强制展开 `true`；Ctrl+F 首次打开/关闭条复位折叠 `false`）。
    /// 仅表示展开态，不影响替换输入实体/全部替换能力（替换实体与 `Ctrl+Shift+H` 恒可用）。
    pub replace_revealed: bool,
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
    /// 查找起点（编辑器光标/选区的字节偏移锚；VSCode `_startPosition` 语义）。
    /// 由视图层在打开查找/选区变化时写入；`invalidate`/查询变化**不清除**，
    /// `close_bar` 清除（本模块只存值，不改 `current`）。
    pub start_position: Option<usize>,
    /// 是否因达到上限而截断（状态显示截断版「i/N+」）。
    pub capped: bool,
    /// 匹配集合完成态（显式状态；见 [`FindMatchState`]）。
    pub match_state: FindMatchState,
    /// 本轮扫描落地意图（见 [`FindLandIntent`]）；落地后消费为 `Keep`。
    pub land_intent: FindLandIntent,
    /// 阶段 A 未解决、待阶段 B 完整落地后补做的落地意图（仅 `MoveAfter`/`Inspect`）。
    pub pending_land: Option<FindLandIntent>,
    /// 阶段 A 前缀内无候选、待完整落地后补做的导航方向（`Some(true)` = 下一个）。
    /// 多次/多向按键只保留最后一次方向。
    pub pending_nav: Option<bool>,
    /// 输入框回显 guard：`open_find` 调 `input.replace(old_query)` 时记下期望文本，
    /// 对应 `Change` 回调被分类为 `Inspect` 而非用户输入（`MoveAfter`）。
    pub pending_echo: Option<String>,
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
    /// `(版本, 词, 开关, 文档 id)` 快照）。`close_bar` 清空展示字段但**保留本缓存**：同词重开/
    /// F3 时 `restore_cached` 零扫描恢复（免重扫、不出「扫描中」）；变词/编辑/开关变化
    /// 按快照不匹配自然失效（缓存键 = `CachedFindResult` 的 (doc_id, 版本, 词, 开关) 字段）。
    pub cached_result: Option<CachedFindResult>,
    /// 当前文档身份（`Buffer::id`；视图层在扫描/恢复前写入当前 buffer id）。缓存条目与
    /// 匹配表快照都记录所属文档 id，换文档后 version 归零也不会误恢复/误判新鲜。
    /// 核心单测默认 0（同一实例内 land/restore 同为 0，语义不变）。
    pub doc_id: u64,
    /// 当前 `matches*` 快照所属的文档 id（`land` 时写入）。
    pub matches_doc_id: u64,
}

/// [`FindOverlay::cached_result`] 的缓存条目：一次成功落地的完整结果 + 其对应的快照键。
/// `restore_cached` 仅在 `(doc_id, buffer_version, query, 开关)` 全部一致时才恢复——任何失效源
/// （换文档/编辑/改词/开关翻转）变化即拒绝，保证恢复结果与当前输入严格同源。
#[derive(Debug, Clone)]
pub struct CachedFindResult {
    /// 结果对应的文档身份（失效键之一：换文档后 version 归零也不恢复旧文档 matches）。
    pub doc_id: u64,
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
    /// 该缓存的完成态（`Partial` = 尚未扫完、重开后需续扫；`Degraded` = 终态截断）。
    pub match_state: FindMatchState,
}

impl FindOverlay {
    /// 是否处于「可绘制高亮」态（关条/无匹配/旧结果失效 → false，零绘制开销）。
    pub fn is_active(&self, buffer_version: u64) -> bool {
        self.visible && !self.matches.is_empty() && self.matches_current(buffer_version)
    }

    /// 替换行展开态 getter（`true` = 展开；`false` = 折叠）。
    pub fn replace_revealed(&self) -> bool {
        self.replace_revealed
    }

    /// 设置替换行展开态（视图层 Ctrl+H / 折叠动作调用；不改查询/匹配/锚点）。
    pub fn set_replace_revealed(&mut self, revealed: bool) {
        self.replace_revealed = revealed;
    }

    /// 翻转替换行展开态并返回新值（S3 箭头/隐藏入口用；不改查询/匹配/锚点）。
    pub fn toggle_replace_revealed(&mut self) -> bool {
        self.replace_revealed = !self.replace_revealed;
        self.replace_revealed
    }

    /// 查找起点 getter（字节偏移锚；`None` = 未设置）。
    pub fn start_position(&self) -> Option<usize> {
        self.start_position
    }

    /// 设置查找起点（视图层在打开查找 / 选区变化时调用）。
    pub fn set_start_position(&mut self, offset: usize) {
        self.start_position = Some(offset);
    }

    /// 清除查找起点（视图层复位用；`close_bar` 亦清）。
    pub fn clear_start_position(&mut self) {
        self.start_position = None;
    }

    /// 匹配集合是否已到达扫描终态（`Complete` 或 `Degraded`；两者均为最终结果，
    /// 降级截断不得被当成等待中的 pending）。
    pub fn is_complete(&self) -> bool {
        matches!(
            self.match_state,
            FindMatchState::Complete | FindMatchState::Degraded
        )
    }

    /// 是否已稳定落地（无在途/脏态且已完整或降级）。`Partial`/`Idle`/`dirty`/`scanning`
    /// 均返回 false。
    pub fn is_settled(&self) -> bool {
        !self.dirty && !self.scanning && self.is_complete()
    }

    /// 是否处于「全扫已完成但匹配表被收集护栏截断」的降级终态。
    pub fn is_degraded(&self) -> bool {
        self.match_state == FindMatchState::Degraded
    }

    /// 无匹配错误态谓词（计数区「无匹配」错误红）：仅当查询非空、匹配表为空、结果
    /// 对当前 `(文档, 版本, 查询词, 开关)` 新鲜且扫描已稳定完成（`Complete`）时成立。
    /// 扫描中 / 部分前缀（`Partial`）/ 降级截断（`Degraded`）/ 旧结果 / 空查询均不误报。
    pub fn is_no_match(&self, buffer_version: u64) -> bool {
        !self.query.is_empty()
            && self.matches.is_empty()
            && self.matches_current(buffer_version)
            && !self.dirty
            && !self.scanning
            && self.match_state == FindMatchState::Complete
    }

    /// 匹配表相对当前 `(版本, 查询词, 开关)` 是否已失效、需要重扫（只读判断；
    /// 不区分 pending——`Partial` 仍有新鲜前缀，可由 `is_settled()` 区分）。
    pub fn needs_rescan(&self, buffer_version: u64) -> bool {
        self.dirty || !self.matches_current(buffer_version)
    }

    /// 计数文案（紧凑卡片版）：`i/N` / `?/N`（有匹配但无有效当前命中） / `无匹配`
    /// / `i/N+`（`N+` = 达到 [`FIND_MATCH_CAP`] 上限截断，总数为 N 而实为更多）/
    /// `扫描中…`（大档后台扫描在途且尚无任何命中落地——防「搜什么都无匹配」的假象）。
    pub fn status(&self, buffer_version: u64) -> String {
        // 当前命中序（1 基）：`current` 缺失或越界（陈旧/人工构造）时显示 `?`，
        // 不再兜底显示 1（查找起点语义下可能尚未定位当前命中）。
        let i = match self.current {
            Some(c) if c < self.matches.len() => (c + 1).to_string(),
            _ => "?".to_string(),
        };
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
        self.replace_revealed = false;
        if self.query.is_empty() {
            self.query.clone_from(&self.last_query);
        }
        self.current = None;
        self.dirty = true;
        self.pending_land = None;
        self.pending_nav = None;
        self.land_intent = FindLandIntent::Keep;
        self.pending_echo = None;
    }

    /// 关闭 find 条：移除全部高亮、清空匹配表与查找起点，但**保留 `last_query`** 供
    /// F3/Shift+F3 复用。
    pub fn close_bar(&mut self) {
        self.open = false;
        self.visible = false;
        self.replace_revealed = false;
        self.matches.clear();
        self.current = None;
        self.start_position = None;
        self.capped = false;
        self.match_state = FindMatchState::Idle;
        self.dirty = false;
        self.land_intent = FindLandIntent::Keep;
        self.pending_land = None;
        self.pending_nav = None;
        self.pending_echo = None;
        // 大档后台产物一并清空（关条后不得残留 total/桶画像；后台扫描落地另有
        // open/visible 守卫拒落，见 find_goto `start_find_background`）。
        self.total = None;
        self.buckets.clear();
        self.bucket_lines = 0;
        self.scanning = false;
    }

    /// 输入词变化 / buffer 编辑失效：只置脏 + 起新代号（统一刷新路径重建匹配，
    /// 一处脏标记，不散点直调重算）。**不清 `start_position`**（查找起点由视图层
    /// 控制，输入/编辑不改变起点）。
    pub fn invalidate(&mut self) {
        self.dirty = true;
        self.current = None;
        self.match_state = FindMatchState::Idle;
        self.land_intent = FindLandIntent::Keep;
        self.pending_land = None;
        self.pending_nav = None;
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
        // 显式完成态：capped=true 为阶段 A 部分结果（等待阶段 B 升级）→ Partial；
        // 未截断即扫描到终态 → Complete。
        self.match_state = if capped {
            FindMatchState::Partial
        } else {
            FindMatchState::Complete
        };
        self.matches_version = buffer_version;
        self.matches_doc_id = self.doc_id;
        self.matches_query.clone_from(&query);
        // 快照落地时的开关状态：此后任一开关变化 → `fresh_for` 判失效重算，防「旧开关命中新表」。
        self.matches_regex = self.regex;
        self.matches_case_sensitive = self.case_sensitive;
        self.matches_whole_word = self.whole_word;
        self.last_query.clone_from(&query);
        self.visible = true;
        self.current = if focus_first && !self.matches.is_empty() {
            Some(0)
        } else if self.matches.is_empty() {
            None
        } else {
            // `focus_first=false`：保留既有 current（后台阶段 B 扩展/替换结果时不回跳），
            // 越界则安全 clamp 到末个有效命中，避免悬空下标。
            self.current.map(|c| c.min(self.matches.len() - 1))
        };
        // 快照进缓存（空查询不缓存）：同词重开/F3 可零扫描恢复。
        self.cache_current();
    }

    /// 后台落地是否应聚焦首个：首次/新查询（无 current 或当前展示结果已失效）→ true；
    /// 同一查询已有新鲜结果（用户可能已导航）→ false，保持 current/光标/滚动不回跳。
    pub fn should_focus_first(&self, buffer_version: u64, query: &str) -> bool {
        self.current.is_none() || !self.fresh_for(buffer_version, query)
    }

    /// 落地一批**大档后台全扫**产物（`[`FindScanResult`]`）：匹配表 + 精确总数 + 桶画像。
    /// `total`/`buckets` 由状态 → 精确 status / 概览标尺密度画像消费。
    ///
    /// **匹配表整体替换**：传入的 `matches` 列表**整体替换**当前匹配表（复用 `land` 语义），
    /// 故本入口同时承担两类落地——
    /// - **完整落地**（导航放开全部 N）：阶段 B 收集剩余全部匹配后，把「A 前 cap 命中 +
    ///   B 收集」的**全量列表**整体传入 → `matches.len()` = N、`step` 回绕上限自动 = N，
    ///   F3/Enter 可遍历到第 N 处（对齐 VS Code）；
    /// - **优雅降级**（count-only）：全量收集超 [`config::limits::FIND_FULL_COLLECT_MAX_MATCHES`]
    ///   护栏时只传阶段 A 前 cap（200）个 → 保持「前 200 导航 + 精确 total/桶」，不撑爆内存。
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
        // 显式终态：全扫到 EOF 后，若返回的匹配表短于精确 total（被收集护栏截断为前
        // cap 个）→ Degraded（稳定终态）；否则 Complete（完整匹配表）。降级结果不得被
        // 当作等待 Complete 的 pending。
        self.match_state = if self.matches.len() < total {
            FindMatchState::Degraded
        } else {
            FindMatchState::Complete
        };
        // 覆写 total/桶/状态后再快照缓存（否则缓存只含 `land` 的中间态）。
        self.cache_current();
    }

    /// 匹配表与当前 `(文档, query, 版本, 开关)` 是否一致（**不检查 dirty**：同词 A→B 后台
    /// 升级 / 重开恢复期间肉眼可见的结果应保持展示，不加闪烁）。失效键 = 文档 id / 版本 / 词 /
    /// 正则 / 大小写 / 整词开关任一变化——任一变化即「旧结果」，不冒充当前结果。
    pub fn matches_current(&self, buffer_version: u64) -> bool {
        self.matches_doc_id == self.doc_id
            && self.matches_version == buffer_version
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
            doc_id: self.doc_id,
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
            match_state: self.match_state,
        });
    }

    /// 同词重开/关条后 F3：若缓存仍对应当前 `(版本, 词, 开关)` 且当前 matches 为空，
    /// 从缓存**零扫描**恢复展示结果（匹配表 + 精确 total + 桶画像 + 完成态），
    /// 避免重开同词触发整档重扫（大档原子扫秒级、「重开直接可交互」）。返回是否恢复。
    ///
    /// **不再强制定位首匹配**：`current` 保持原样（通常为 `None`，状态显示 `?/N`），
    /// 由视图层按查找起点/选区（[`find_current_for_selection`] 等）决定当前命中。
    /// 缓存完成态原样恢复：`Degraded` 是稳定终态（不误判为 pending），`Partial`
    /// 仍标记为未稳定（调用方据 `is_settled()` 决定是否续扫）。
    pub fn restore_cached(&mut self, buffer_version: u64) -> bool {
        let Some(c) = self.cached_result.clone() else {
            return false;
        };
        // 缓存键与当前输入严格一致才恢复；任一失效源变化（编辑/改词/开关）→ 拒绝、
        // 走正常重扫。
        if c.doc_id != self.doc_id
            || c.buffer_version != buffer_version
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
        self.matches_doc_id = c.doc_id;
        self.matches_query = c.query;
        self.matches_regex = c.regex;
        self.matches_case_sensitive = c.case_sensitive;
        self.matches_whole_word = c.whole_word;
        self.match_state = c.match_state;
        self.scanning = false;
        self.dirty = false;
        self.visible = true;
        // 不设 current（不强制 Some(0)）：由调用方按查找起点/选区定位。
        true
    }

    /// 匹配表与给定 `(buffer 版本, 查询词)` 是否一致（失效判定）：文档 id / 版本 / 词 /
    /// 正则开关 / 大小写开关 / 整词开关任一变化（或置脏）都视为失效，需要重算。
    pub fn fresh_for(&self, buffer_version: u64, query: &str) -> bool {
        !self.dirty
            && self.matches_doc_id == self.doc_id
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

/// 把编辑器选区文本转为查找查询词（Ctrl+H seed）：
/// - 空文本或含换行（`\n`/`\r`）→ `None`（查找输入框是单行，多行选区不 seed）；
/// - `regex=true` → `regex::escape` 转义（选区按字面匹配，选区含 `(`/`[`/`*` 等
///   不会当正则编译失败或误命中）；
/// - `regex=false` → 原样返回（字面量引擎内部自行转义）。
pub fn seed_query_from_selection(text: &str, regex: bool) -> Option<String> {
    if text.is_empty() || text.contains(['\n', '\r']) {
        return None;
    }
    let seed = if regex {
        regex::escape(text)
    } else {
        text.to_string()
    };
    if seed.is_empty() { None } else { Some(seed) }
}

/// 给定有序匹配表与编辑器选区，求应作为当前命中的匹配下标（不回绕）：
/// 1. 与 selection **相交**的首个匹配（空选区时 = 匹配包含该偏移
///    `m.start <= p < m.end`；非空选区按半开区间 `m.start < sel.end && sel.start < m.end`）；
/// 2. 若无相交匹配 → 首个 `start >= selection.start` 的匹配；
/// 3. 仍无（selection 在末尾之后）→ `None`。
///
/// `matches` 需按 start 升序、非重叠（本模块匹配表恒满足）。纯函数，零视图依赖。
pub fn find_current_for_selection(
    matches: &[Range<usize>],
    selection: Range<usize>,
) -> Option<usize> {
    let (sel_start, sel_end) = if selection.start <= selection.end {
        (selection.start, selection.end)
    } else {
        (selection.end, selection.start)
    };
    let mut idx = matches.partition_point(|m| m.end <= sel_start);
    while idx < matches.len() {
        let m = &matches[idx];
        let intersects = if sel_start == sel_end {
            m.start <= sel_start && sel_start < m.end
        } else {
            m.start < sel_end && sel_start < m.end
        };
        if intersects || m.start >= sel_start {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

/// 从 `anchor` 起向后找首个 `start >= anchor` 的匹配下标（VSCode `_moveToNextMatch`
/// / `matchAfterPosition` 语义；**严格 `>=`**：光标落在匹配内部也跳到下一匹配，
/// 不做相交）。无后续时仅当 `wrap == true` 且存在匹配才回绕到 0（否则 `None`）。
pub fn move_after(matches: &[Range<usize>], anchor: usize, wrap: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let idx = matches.partition_point(|m| m.start < anchor);
    if idx < matches.len() {
        Some(idx)
    } else if wrap {
        Some(0)
    } else {
        None
    }
}

/// 从 `anchor` 起向前找最后一个 `end <= anchor` 的匹配下标（供 Shift+Enter / Prev；
/// 采用半开匹配区间口径：`anchor == m.end` 视为「已在该匹配之后」→ 命中该匹配；
/// `anchor` 落在匹配内部 → 取再前一个）。无则 `None`；回绕策略由调用方决定。
pub fn prev_before(matches: &[Range<usize>], anchor: usize) -> Option<usize> {
    let idx = matches.partition_point(|m| m.end <= anchor);
    idx.checked_sub(1)
}

/// 把**旧文本坐标**下的偏移映射到替换后的**新文本坐标**：`replacements` 为按旧区间
/// 升序、非重叠的 `(旧匹配区间, 新文本长度)` 列表（替换文本内容不影响偏移，只看长度）。
///
/// 语义：
/// - 在替换区间之前（`offset < range.start`）→ 加上此前所有替换的 delta；
/// - 在替换区间内（`range.start <= offset < range.end`）→ 映射到替换区间内相对位置
///   `offset - range.start`，并夹到 `new_len`（变长/变短/删除都安全）；
/// - 在替换区间之后（`offset >= range.end`）→ 累加该替换的 `new_len - old_len` 后继续；
///   恰在 `range.end`（尾）映射到新替换区间的末尾（与相邻下一匹配起点一致）。
pub fn map_offset_through_replacements(
    replacements: &[(Range<usize>, usize)],
    offset: usize,
) -> usize {
    let mut delta: isize = 0;
    for (range, new_len) in replacements {
        if offset < range.start {
            return (offset as isize + delta) as usize;
        }
        if offset < range.end {
            let rel = (offset - range.start).min(*new_len);
            return (range.start as isize + delta) as usize + rel;
        }
        delta += *new_len as isize - range.len() as isize;
    }
    (offset as isize + delta) as usize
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
    /// Unicode 折叠（须回 regex）。`no_special_fold`（文档不含 ſ/K，[`rope_no_special_fold`]
    /// 探针判定）成立 → 放行 s/k 走本快路径；不成立 → s/k 词退回 regex 保恒等。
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
///
/// 「含 s/k 的忽略大小写 ASCII 字面量」自动消费文档 memo（[`Buffer::find_no_special_fold`]）：
/// memo 未命中时只读探针 [`rope_no_special_fold`] 一次（调用方带守卫写回 memo 可跨查询复用）；
/// 文档无 ſ/K → ByteFold 快路径，文档含 ſ/K → regex 保 Unicode 折叠字节恒等。
pub fn compute_matches_with(
    buffer: &Buffer,
    query: &str,
    options: FindOptions,
) -> (Vec<Range<usize>>, bool) {
    if query.is_empty() || query.contains(['\n', '\r']) {
        return (Vec::new(), false);
    }
    let no_special_fold = if needs_no_special_fold_probe(query, options) {
        buffer
            .find_no_special_fold()
            .unwrap_or_else(|| rope_no_special_fold(buffer.text()))
    } else {
        false
    };
    compute_matches_with_no_special_fold(buffer, query, options, no_special_fold)
}

/// 带显式 `no_special_fold` 的同步扫描入口（供已解析并回写 memo 的生产调用方复用，
/// 避免重复消费/探测）；语义与 [`compute_matches_with`] 完全一致。
pub fn compute_matches_with_no_special_fold(
    buffer: &Buffer,
    query: &str,
    options: FindOptions,
    no_special_fold: bool,
) -> (Vec<Range<usize>>, bool) {
    if query.is_empty() || query.contains(['\n', '\r']) {
        return (Vec::new(), false);
    }
    let Some(matcher) = LineMatcher::build(query, options, no_special_fold) else {
        return (Vec::new(), false);
    };
    #[cfg(test)]
    note_sync_matcher(&matcher);
    let cap = options.cap.unwrap_or(usize::MAX);
    let mut matches = Vec::with_capacity(64);
    let mut capped = false;
    // 共享骨架顺序行源：一次 chunk 流逐行取（行首字节偏移, 行文本），替代逐行
    // `line_start` + `line_view` 的 B-tree 树下降税（行口径 = ropey：仅 `\n` 断行、
    // `\r` 留行内容、尾幻影空行、空文档 1 行空串）。cap 早停语义保持「第 cap 个
    // 命中即已收满」，仅行来源变化、命中集合与字节偏移逐位不变。
    for (_, ls, line) in ChunkCursor::new(buffer.text(), 0, 0) {
        for m in LineMatches::new(&matcher, line.as_str(), options.whole_word) {
            matches.push(ls + m.start..ls + m.end);
            if matches.len() >= cap {
                capped = true;
                break;
            }
        }
        if capped {
            break;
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
/// 树下降，比行内匹配还贵）。`seek(row)` 一次下降定位到起点；`line()` 的行文本
/// 由骨架 [`ChunkCursor`] 推进（memchr 找 `\n`、单块行零拷贝；[`BufLineWalker`]
/// 才是逐行 `slice_line` 下降的随机访问游标）。
pub trait LineWalker {
    /// 定位下一次 `line()` 的行起点（O(log n) 一次下降；越界行 → 后续 `line()` 返回 None）。
    fn seek(&mut self, row: usize);
    /// 前进一行：返回 `(行首字节偏移, 行文本借用视图)`；已越过末尾返回 `None`。
    fn line(&mut self) -> Option<(usize, Cow<'_, str>)>;
}

/// Rope 顺序行游标（持 Rope COW 快照借用）：后台 find 全档/分块扫的行源。
/// 行源 = 共享骨架 [`ChunkCursor`]：一次 chunk 流逐行取（行首字节偏移, 行文本），
/// 消除逐行 `slice_line`/`line_view` 的 B-tree 树下降税；`seek` 一次 `line_start_offset`
/// 下降重建游标定位起点，行号/行首偏移由游标推进携带（不再自累加）。
pub struct RopeLineWalker<'a> {
    rope: &'a Rope,
    /// 越界 seek 闩：由 `seek(row)` 写入、`line()` 只读判断「行号 ≥ 行数 → 恒 None」；
    /// 实际行号/行首偏移由 `cursor` 内部携带（`line()` 不再自增本字段）。
    row: usize,
    cursor: ChunkCursor<'a>,
}

impl<'a> RopeLineWalker<'a> {
    pub fn new(rope: &'a Rope) -> Self {
        Self {
            rope,
            row: 0,
            cursor: ChunkCursor::new(rope, 0, 0),
        }
    }
}

impl LineWalker for RopeLineWalker<'_> {
    fn seek(&mut self, row: usize) {
        use crate::rope_ext::RopeExt;
        self.row = row;
        self.cursor = if row >= self.rope.lines_len() {
            ChunkCursor::new(self.rope, self.rope.len(), row) // 越界：line() 恒 None
        } else {
            // 一次树下降定位起点（保留旧 seek 语义）；行号由游标携带。
            ChunkCursor::new(self.rope, self.rope.line_start_offset(row), row)
        };
    }

    fn line(&mut self) -> Option<(usize, Cow<'_, str>)> {
        use crate::rope_ext::RopeExt;
        if self.row >= self.rope.lines_len() {
            return None; // 越界 seek：与旧语义一致，后续 line() 恒 None
        }
        let (_, ls, text) = self.cursor.next()?;
        let cow = match text {
            crate::rope_ext::LineText::Borrowed(s) => Cow::Borrowed(s),
            crate::rope_ext::LineText::Owned(s) => Cow::Owned(s),
        };
        Some((ls, cow))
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
// 树下降（debug ≈8µs/行），3.29M 行 ≈26s。两条无 B-tree 下降的路径：
// - **[`scan_contiguous`]（&str 视图）**：物化整档单个连续 [`String`]（`rope.to_string()`）
//   后单遍扫——保留作测试/参照包装；
// - **[`scan_contiguous_rope`]（终态架构 P1，2026-12-05）**：直接扫 rope 既有 chunk
//   （零拷贝、不物化、`materialize_contiguous` 已退役），行号用 ropey 行度量
//   `byte_to_line_idx`（O(logN)、不扫字节），whole_word 用文档绝对坐标字符——134MB×N
//   全档拷贝与 194ms 物化一并消失。低层原文 [`scan_contiguous`] 的 bytes/lines 窗口参
//   （win_base/accept_from/at_doc_*）是 &str 视图的占位参数；本 rope 路径另有自己的
//   块间 seam 处理（块内扫 + 边界窗），长字面量（≥ [`LITERAL_MAX_NEEDLE`]）退逐行 regex。
//   at_doc_*）复用，oracle 三方恒等（chunk == line == contiguous）护字节恒等。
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

/// 探测 rope 是否含 ſ(U+017F，UTF-8 `C5 BF`)/K(U+212A，UTF-8 `E2 84 AA`)：
/// 这是「ASCII 折叠 ≡ Unicode 简单折叠」对 **s/k** 成立的必要充分条件（非 ASCII→ASCII
/// 的简单折叠只有 ſ→s、K→k 两条），比「全 ASCII」更强的解禁判据：混合中文档也解禁。
/// 逐 chunk 字节探针（发现即 false 早停；无则 true）；零拷贝、无分配。
///
/// 「必须先探针定夺 matcher 再开扫」：ByteFold 候选环只访问首字节 lo/hi 位，且融合
/// 检测在「先扫的后块已按 ByteFold 提交、后块才见 ſ」时会令前块匹配语义已错——故
/// 探测与扫描分离，只付给含 s/k 的忽略大小写 ASCII 字面量查询，每 `(buffer_id, version)`
/// 至多一次（memo，见调用侧）。
pub fn rope_no_special_fold(rope: &Rope) -> bool {
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == 0xC5 && bytes.get(i + 1) == Some(&0xBF) {
                return false;
            }
            if b == 0xE2
                && bytes.get(i + 1) == Some(&0x84)
                && bytes.get(i + 2) == Some(&0xAA)
            {
                return false;
            }
            i += 1;
        }
    }
    true
}

/// 该查询是否需要「文档无 ſ/K」判据：仅字面量 + 忽略大小写 + ASCII + 含 k/K/s/S
/// 才有非 ASCII→ASCII 折叠特例（其余 matcher 不消费 `no_special_fold`）。
pub fn needs_no_special_fold_probe(query: &str, options: FindOptions) -> bool {
    !options.regex
        && !options.case_sensitive
        && query.is_ascii()
        && query
            .bytes()
            .any(|b| matches!(b, b'k' | b'K' | b's' | b'S'))
}

/// 测试探针：最近一次同步扫描实际选中的 matcher 类别（判别「修回固定 false」=红）。
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncMatcherKind {
    ByteExact,
    ByteFold,
    Regex,
}

#[cfg(test)]
std::thread_local! {
    static LAST_SYNC_MATCHER_KIND: std::cell::Cell<Option<SyncMatcherKind>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn note_sync_matcher(matcher: &LineMatcher) {
    let kind = match matcher {
        LineMatcher::ByteExact { .. } => SyncMatcherKind::ByteExact,
        LineMatcher::ByteFold { .. } => SyncMatcherKind::ByteFold,
        LineMatcher::Regex(_) => SyncMatcherKind::Regex,
    };
    LAST_SYNC_MATCHER_KIND.with(|slot| slot.set(Some(kind)));
}

#[cfg(test)]
fn last_sync_matcher_kind() -> Option<SyncMatcherKind> {
    LAST_SYNC_MATCHER_KIND.with(|slot| slot.get())
}

/// 整档连续文本扫描的单段产物（大档后台新路径；供两阶段组合）。
///
/// 与 [`FindScanResult`] 的区别：匹配直接产自**整档扫描视图**（`[scan_contiguous]`
/// 的 &str 视图 / `[scan_contiguous_rope]` 的 rope chunk 零拷贝视图，均与 rope 字节
/// 一一对位），`matches` 为**绝对**字节区间（升序非重叠）。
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

// =====================================================================
// 终态架构跨块原语（P1 战役）：用于「rope 既有 chunk 零拷贝扫描」。
// chunk 边界 ≠ 行边界，跨块扫描需在**全局绝对字节坐标**上跨块簿记/滚动。
// 本组只**新增**原语 + 单测，未接入任何既有扫描路径；Rope 适配器（下一片
// 扫 `rope.chunks()`）与扫描器接通另行实现。
// =====================================================================

/// 跨块行号簿记器：监视一段单调前进的**全局绝对字节**扫描位置，统计已越过的 `\n`
/// 得到当前行号。与 [`LineMeter`]（绑定单个连续切片）的区别：以「chunk 起始绝对
/// 偏移 + chunk 字节」为入参，只对 `max(scan_to, chunk_start)..up_to_abs` 这一
/// 局部绝对区间计数——每绝对区间只计一次，跨块不重不漏。调用方须按绝对顺序
/// 连续覆盖整篇文本（每区间恰好喂到一次）。
/// 语义与 ropey `LineType::LF` 一致：仅 `\n` 断行、`\r` 留在行内容、尾换行产生幻影空行。
/// **终端扫描器未消费本器**（行号改走 ropey 行度量 `byte_to_line_idx`，O(logN) 不扫
/// 字节）；本器保留供跨块簿记单测与后续消费方复用。
#[cfg(test)]
struct ChunkMeter {
    /// 已计到的最新行号（= `scan_to` 所在行）。
    row: usize,
    /// 全局绝对字节；`[新建起点, scan_to)` 的 `\n` 已全部计入 `row`。
    scan_to: usize,
    /// 当前 `row` 所在行的**全局绝对行首字节偏移**。
    line_start: usize,
}

#[cfg(test)]
impl ChunkMeter {
    fn new(start_byte: usize, start_row: usize) -> Self {
        Self {
            row: start_row,
            scan_to: start_byte,
            line_start: start_byte,
        }
    }

    /// 只把 `[max(self.scan_to, chunk_start), up_to_abs)` 区间内的 `\n` 计入（绝对坐标）。
    /// `chunk_bytes` 覆盖 `[chunk_start, chunk_start + chunk_bytes.len())`；
    /// `up_to_abs` 须落在 chunk 范围内（含等于 chunk 末尾）。重喂已计区间 → 不重计。
    fn advance_chunk(&mut self, chunk_start: usize, chunk_bytes: &[u8], up_to_abs: usize) {
        let from = self.scan_to.max(chunk_start);
        if from >= up_to_abs {
            return; // 区间为空（重喂/已计过）→ 不重计
        }
        debug_assert!(
            up_to_abs <= chunk_start + chunk_bytes.len(),
            "up_to_abs 越出 chunk 范围"
        );
        let seg_end = up_to_abs - chunk_start;
        let mut abs = from;
        while abs < up_to_abs {
            let rel = abs - chunk_start;
            match mem_find_byte(&chunk_bytes[rel..seg_end], b'\n') {
                Some(r) => {
                    self.row += 1;
                    abs += r + 1;
                    self.line_start = abs;
                }
                None => break,
            }
        }
        self.scan_to = up_to_abs;
    }
}

/// 块源：按需产出「(全局起始字节偏移, 块内容)」。Rope 适配器（下一片扫
/// `rope.chunks()`）实现之；测试用 tiny chunk 手工构造。块须按绝对顺序连续覆盖。
trait ChunkSource {
    fn next_chunk(&mut self) -> Option<(usize, &[u8])>;
}

/// 从全局绝对字节 `pos` 起（`pos` 落在某块内/块间皆可），跨块找下一个 `\n` 的
/// **绝对位置**（不含 `\n`）。滚到整篇结尾都无 `\n` → `None`（= 真文档尾；与
/// 「当前窗口暂无」显式区分）。实现：按需从 `src` 拉块，直到覆盖 `pos` 所在块，
/// 再在其后（含跨块继续拉）找 `\n`。
fn rolling_line_end_abs<S: ChunkSource>(src: &mut S, pos: usize) -> Option<usize> {
    while let Some((start, bytes)) = src.next_chunk() {
        let end = start + bytes.len();
        if end <= pos {
            continue; // 整块在 pos 之前
        }
        // 本块覆盖 pos（或 pos 落在块间空档时从本块首开始扫）
        let rel = pos.saturating_sub(start);
        if let Some(r) = mem_find_byte(&bytes[rel..], b'\n') {
            return Some(start + rel + r);
        }
        // 本块无 \n → 下一块（下一页块 rel=0，跨块续找）
    }
    None
}

/// 把全局绝对字节 `end_abs` 上取到「该行行尾 `\n` 之后的字节偏移」（绝对、行对齐）：
/// 返回 = 下一个 `\n` 的绝对位置 +1；无 `\n` → `None`（= 文档尾，保持在 len 不前进
/// 则上取到 len）。承诺：续扫可从返回的偏移直接开始，绝不切到某命中中间。
fn rolling_round_up_line<S: ChunkSource>(src: &mut S, end_abs: usize) -> Option<usize> {
    rolling_line_end_abs(src, end_abs).map(|e| e + 1)
}

/// 绝对字节偏移 `at`（字符边界）**左侧紧邻**字符（文档绝对坐标，不受窗口切片/多字节
/// pad 影响）；`at == 0` → `None`。ropey 直读实现（`byte_to_char_idx` + `char`，
/// O(log N) 每次；先求对，优化晚做）。
fn rope_char_before(rope: &Rope, at: usize) -> Option<char> {
    if at == 0 {
        return None;
    }
    let ci = rope.byte_to_char_idx(at);
    Some(rope.char(rope.char_to_byte_idx(ci - 1)))
}

/// 绝对字节偏移 `at`（字符边界）**右侧首**字符；`at >= rope.len()` → `None`。
fn rope_char_after(rope: &Rope, at: usize) -> Option<char> {
    if at >= rope.len() {
        return None;
    }
    Some(rope.char(at))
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
    // 终态架构窗口切片参数（P1）：win_base = 本窗口 [0] 相对全局文档的字节偏移（字节恒等判定/行号簿记基址）；
    // accept_from = 只把 start >= accept_from（全局坐标）的命中计入 matches/统计；at_doc_start/at_doc_end
    // 供 whole_word 判定用（本窗口是否整篇文档首/尾，本片只传参占位、后续切片消费）。
    win_base: usize,
    accept_from: usize,
    at_doc_start: bool,
    at_doc_end: bool,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let _ = (win_base, at_doc_start, at_doc_end); // 本片占位：窗口切片换算/whole_word 消费留待后续切片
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
        if s < accept_from {
            // 命中 start 处于前序窗口已处理区（全局坐标 < accept_from）→ 跳过：不推进 LineMeter、
            // 不计入统计/桶、不触发 cap（不去重、不计）。
            pos = e;
            continue;
        }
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
    // 窗口切片参数（P1）：win_base = 本窗口 [0] 全局偏移（seg/row 全局坐标换算基址）；accept_from =
    // 只计入 start >= accept_from 的命中；at_doc_start/at_doc_end 供 whole_word 判定（本片占位、后续切片消费）。
    win_base: usize,
    accept_from: usize,
    at_doc_start: bool,
    at_doc_end: bool,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let _ = (win_base, at_doc_start, at_doc_end); // 本片占位：窗口切片换算/whole_word 消费留待后续切片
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
            if s >= accept_from {
                let tb = (row.saturating_mul(bucket_count) / div).min(bucket_count - 1);
                buckets[tb] += 1;
                total += 1;
                if collect_matches && matches.len() < cap {
                    matches.push(s..e);
                }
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
            start_byte, // win_base = 本窗口 [0] 相对全局文档偏移（本片：整档扫描起点）
            start_byte, // accept_from = 只计入 start >= 该值命中（本片：起点起全部计入，恒等转发）
            start_byte == 0, // at_doc_start = 本窗口是否整档起点
            end_byte == text.len(), // at_doc_end = 本窗口是否到达整档末尾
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
            start_byte, // win_base = 本窗口 [0] 相对全局文档偏移（本片：整档扫描起点）
            start_byte, // accept_from = 只计入 start >= 该值命中（本片：起点起全部计入，恒等转发）
            start_byte == 0, // at_doc_start = 本窗口是否整档起点
            end_byte == text.len(), // at_doc_end = 本窗口是否到达整档末尾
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
            start_byte, // win_base = 本窗口 [0] 相对全局文档偏移（本片：整档扫描起点）
            start_byte, // accept_from = 只计入 start >= 该值命中（本片：起点起全部计入，恒等转发）
            start_byte == 0, // at_doc_start = 本窗口是否整档起点
            end_byte == text.len(), // at_doc_end = 本窗口是否到达整档末尾
            doc_lines,
            bucket_count,
            collect_matches,
            stop_at_cap,
        ),
    }
}

// ---------------------------------------------------------------------------
// rope chunk 零拷贝整档扫描（终态架构 P1，2026-12-05）——替代「物化整档 Arc<String>
// 再扫」：直接在 rope 既有 chunk（连续 &str 段）上扫描，块内零拷贝；跨块接缝用
// 「块内扫（完全落块内命中）+ 边界小窗（块尾窄带 ++ 下一块头，≤2·needle_len）」处理；
// 行号用 ropey 行度量 `byte_to_line_idx`（O(logN)、不逐字节数 `\n`）；whole_word 边界
// 用文档绝对坐标字符（[`rope_char_before`]/[`rope_char_after`]）；长字面量
// （≥ [`LITERAL_MAX_NEEDLE`] = 一整叶）退逐行 regex（跨 ≥2 块界恒等不破）。与逐行 / 整档
// 连续扫描逐字节恒等（oracle 三方恒等 chunk == line == contiguous 护）。
// 连续扫描逐字节恒等（oracle 三方恒等 chunk == line == contiguous 护；本模块注释
// :965-997 的恒等论证在本路径同构成立）。
// ---------------------------------------------------------------------------

/// Rope 块源：把 `rope.chunks_at(start)` 块流适配成 [`ChunkSource`]
/// （[`rolling_line_end_abs`]/[`rolling_round_up_line`] 跨块滚动行尾用）。
struct RopeChunkSource<'a> {
    iter: ropey::iter::Chunks<'a>,
    next_start: usize,
}

impl<'a> RopeChunkSource<'a> {
    fn new(rope: &'a Rope, start: usize) -> Self {
        let (iter, start0) = rope.chunks_at(start);
        Self { iter, next_start: start0 }
    }
}

impl ChunkSource for RopeChunkSource<'_> {
    fn next_chunk(&mut self) -> Option<(usize, &[u8])> {
        let c = self.iter.next()?;
        let out = (self.next_start, c.as_bytes());
        self.next_start += c.len();
        Some(out)
    }
}

/// whole_word 词边界（rope 版）：与 [`is_valid_word_match`] 逐句一致，只是行首/行尾
/// 判断的「行界」换成文档绝对坐标（s==0 → `rope_char_before` 为 None；e==len → 右侧
/// 为 None）。命中不含 `\n`（query 已拒换行），命中所处行即其所在行，文档首/尾是行
/// 首/行尾的上界——语义逐字节不变。
fn rope_is_valid_word_match(rope: &Rope, s: usize, e: usize) -> bool {
    let left_ok = s == 0
        || rope_char_before(rope, s).is_none_or(|c| !crate::movement::is_word_char(c))
        || (s < e
            && rope_char_after(rope, s).is_none_or(|c| !crate::movement::is_word_char(c)));
    let right_ok = e == rope.len()
        || rope_char_after(rope, e).is_none_or(|c| !crate::movement::is_word_char(c))
        || (s < e
            && rope_char_before(rope, e).is_none_or(|c| !crate::movement::is_word_char(c)));
    left_ok && right_ok
}

/// 有效扫描上界：cap 已触发 → cap 行尾位置；否则 → `stop_abs`（本段行对齐硬停点）。
/// 纯函数（不捕获借用），供 rope 扫描器在 cap 触发后即时收窄上界用。
#[inline]
fn scan_bound(cap_line_end: &Option<usize>, stop_abs: usize) -> usize {
    cap_line_end.unwrap_or(usize::MAX).min(stop_abs)
}

/// 字面量 rope chunk 扫描（ByteExact/ByteFold）主循环：在 `[start_byte, stop_abs)` 上扫
/// （`stop_abs` 已行对齐）。每块「块内扫」收完全落块内的命中（零拷贝 memmem/memchr2），
/// 「边界小窗」收起点在块内、终点越过块缝的命中（含下一块头字节）；命中起点只从各块
/// 自己的接受区收一次，`pos`（下一候选起点）**跨块携带至命中尾**,绝不重置为块首 →
/// 前块跨缝命中占据的区间不被重扫重收（不重不漏,与整档单遍一致）。
#[allow(clippy::too_many_arguments)]
fn scan_rope_literal(
    rope: &Rope,
    needle: &[u8],
    needle_low: &[u8],
    fold: Option<(u8, u8)>,
    whole_word: bool,
    cap: usize,
    collect_limit: usize,
    start_byte: usize,
    start_row: usize,
    stop_abs: usize,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let n = needle.len();
    let len = rope.len();
    let div = doc_lines.max(1);
    let mut matches = Vec::with_capacity(if collect_matches { 64 } else { 0 });
    let mut total = 0usize;
    let mut buckets = vec![0u32; bucket_count.max(1)];
    // 行号直接查 ropey 行度量（`byte_to_line_idx`，O(logN) 树下行、不扫字节；workspace
    // 已启用 `metric_lines_lf`）——每命中一次、无逐字节计数，debug/release 都便宜。
    let line_row = |s: usize| rope.byte_to_line_idx(s, ropey::LineType::LF);
    let mut pos = start_byte;
    let mut next_byte = stop_abs.min(len);
    let mut at_cap = false;
    // cap 触发行**下一行行首**（= 触发行 `\n` 之后，行对齐、即 `next_byte`；无尾换行 →
    // len）。设后「整行完整计数后停」：此后只计命中、不收集，命中 `s ≥ 该界` 即停。
    let mut cap_line_end_abs: Option<usize> = None;

    if start_byte >= len {
        return ContiguousScanResult {
            matches,
            total,
            buckets,
            at_cap: false,
            next_byte: start_byte.min(len),
            next_row: start_row,
        };
    }

    let (mut iter, first_start) = rope.chunks_at(start_byte);
    let mut cs = first_start;
    let mut cur: Option<&str> = iter.next();
    let mut next: Option<&str> = iter.next();
    // 边界窗复用缓冲（跨块扫全程单次分配；131k 块不应各自堆分配）。
    let mut win: Vec<u8> = Vec::new();

    'outer: while let Some(chunk) = cur {
        let ce = cs + chunk.len();
        let bytes = chunk.as_bytes();
        // 本块真实扫描起点 = max(pos, cs)（pos 可能 < cs：前块尾已扫完且无命中）。
        pos = pos.max(cs);
        if pos >= scan_bound(&cap_line_end_abs, stop_abs) {
            break 'outer;
        }
        if pos >= ce {
            // 本块已被前块跨缝命中含括（pos 越过本块）→ 推进下一块
            cur = next;
            cs = ce;
            next = iter.next();
            continue 'outer;
        }
        // —— 块内扫：起点 ∈ [pos, ce)、命中完全落块内（start+n ≤ ce）——
        let chunk_len = bytes.len();
        let mut local = pos - cs;
        loop {
            if local + n > chunk_len {
                break; // 余下不足以「完全落块内」→ 交给边界窗
            }
            let candidate: Option<usize> = match fold {
                None => mem_find_needle(&bytes[local..], needle).map(|f| local + f),
                Some((lo, hi)) => {
                    let mut p = local;
                    let mut found = None;
                    while p + n <= chunk_len {
                        match mem_find_byte2(&bytes[p..], lo, hi) {
                            Some(f) => {
                                if fold_eq(&bytes[p..], f, needle_low) {
                                    found = Some(p + f);
                                    break;
                                }
                                p += f + 1;
                            }
                            None => break,
                        }
                    }
                    found
                }
            };
            let Some(rel) = candidate else {
                break;
            };
            let s = cs + rel;
            let e = s + n;
            if s >= scan_bound(&cap_line_end_abs, stop_abs) {
                break 'outer; // 已越出本段上界（cap 行尾 / stop_abs）
            }
            if whole_word && !rope_is_valid_word_match(rope, s, e) {
                local = rel + n; // 被滤候选同样推进到命中尾（非重叠）
                continue;
            }
            let r = line_row(s);
            let tb = (r.saturating_mul(bucket_count) / div).min(bucket_count - 1);
            buckets[tb] += 1;
            total += 1;
            // 收集：未触顶时收前 `cap` 内；**触顶（cap_line_end_abs 已设）后继续收该
            // 触顶行内全部**（`s < cap_line_end`）、上界 `collect_limit`（全量收集 =
            // 护栏，防单行巨量命中撑破）——保证「触顶行被整行计入 total」的同时其命中
            // 也可被全量收集（阶段 B 从触顶行之后续扫，不再缺触顶行尾部）。
            let collecting = collect_matches
                && matches.len() < collect_limit
                && (cap_line_end_abs.is_none() || s < cap_line_end_abs.unwrap_or(len));
            if collecting {
                matches.push(s..e);
            }
            pos = e;
            local = rel + n;
            if stop_at_cap && cap_line_end_abs.is_none() && matches.len() >= cap {
                // 集满 cap：触发行下一行行首 = `line_to_byte_idx(r+1)`（O(logN) 度量；无尾
                // 换行 → len）→ 此后整行剩余命中只计不收集、越过该界即停。
                cap_line_end_abs = Some(
                    rope.line_to_byte_idx(r + 1, ropey::LineType::LF).min(len),
                );
                at_cap = true;
            }
        }
        // —— 边界窗：只扫「起点在 [wstart, ce)、终点越过块缝」的命中（数量 ≤ n-1 字节
        // 的窄带 ++ 下一块头），不整块尾拷贝；整块内已扫起点 < ce 的完全落块命中。
        if pos < ce && pos < scan_bound(&cap_line_end_abs, stop_abs) {
            let head: &[u8] = next
                .map(|s| &s.as_bytes()[..s.as_bytes().len().min(n)])
                .unwrap_or(&[]);
            let wstart = pos.max(ce.saturating_sub(n.saturating_sub(1)));
            win.clear();
            win.extend_from_slice(&bytes[(wstart - cs)..]);
            win.extend_from_slice(head);
            let win_base = wstart;
            let mut lp = 0usize;
            loop {
                if win_base + lp + n > win_base + win.len() || win_base + lp >= scan_bound(&cap_line_end_abs, stop_abs) {
                    break;
                }
                let candidate: Option<usize> = match fold {
                    None => mem_find_needle(&win[lp..], needle).map(|f| lp + f),
                    Some((lo, hi)) => {
                        let mut p = lp;
                        let mut found = None;
                        loop {
                            match mem_find_byte2(&win[p..], lo, hi) {
                                Some(f) => {
                                    if fold_eq(&win[p..], f, needle_low) {
                                        found = Some(p + f);
                                        break;
                                    }
                                    p += f + 1;
                                }
                                None => break,
                            }
                        }
                        found
                    }
                };
                let Some(f) = candidate else {
                    break;
                };
                let s = win_base + f;
                let e = s + n;
                if s >= scan_bound(&cap_line_end_abs, stop_abs) {
                    break;
                }
                if s >= ce {
                    break; // 起点已入下一块 → 归下一块扫
                }
                if whole_word && !rope_is_valid_word_match(rope, s, e) {
                    lp = f + n;
                    continue;
                }
                let r = line_row(s);
                let tb = (r.saturating_mul(bucket_count) / div).min(bucket_count - 1);
                buckets[tb] += 1;
                total += 1;
                let collecting = collect_matches
                    && matches.len() < collect_limit
                    && (cap_line_end_abs.is_none() || s < cap_line_end_abs.unwrap_or(len));
                if collecting {
                    matches.push(s..e);
                }
                pos = e;
                lp = f + n;
                if stop_at_cap && cap_line_end_abs.is_none() && matches.len() >= cap {
                    cap_line_end_abs = Some(
                        rope.line_to_byte_idx(r + 1, ropey::LineType::LF).min(len),
                    );
                    at_cap = true;
                }
            }
        }
        cur = next;
        cs = ce;
        next = iter.next();
    }

    if let Some(cle) = cap_line_end_abs {
        next_byte = cle.min(len);
    }
    let next_row = line_row(next_byte);
    ContiguousScanResult {
        matches,
        total,
        buckets,
        at_cap,
        next_byte,
        next_row,
    }
}

/// 正则 rope chunk 扫描（LineMatcher::Regex）：逐 `\n` 行跨块装配（单块行零拷贝借用、
/// 跨块行 scratch 装配），每完整行跑 [`LineMatches`]（保 `^/$/[^…]` 行语义与 whole_word
/// 后滤、滤零长）。单趟遍历（无每行 B-tree 下降）；cap 行整行计数（逐行处理天然整行）。
#[allow(clippy::too_many_arguments)]
fn scan_rope_regex(
    rope: &Rope,
    matcher: &LineMatcher,
    whole_word: bool,
    cap: usize,
    collect_limit: usize,
    start_byte: usize,
    start_row: usize,
    stop_abs: usize,
    doc_lines: usize,
    bucket_count: usize,
    collect_matches: bool,
    stop_at_cap: bool,
) -> ContiguousScanResult {
    let len = rope.len();
    let div = doc_lines.max(1);
    let mut matches: Vec<Range<usize>> = Vec::with_capacity(if collect_matches { 64 } else { 0 });
    let mut total = 0usize;
    let mut buckets = vec![0u32; bucket_count.max(1)];
    let mut at_cap = false;
    let mut next_byte = stop_abs.min(len);
    let mut row = start_row;
    let mut line_start_abs = start_byte;
    let mut cap_line_end_abs: Option<usize> = None;

    if start_byte >= len {
        return ContiguousScanResult {
            matches,
            total,
            buckets,
            at_cap: false,
            next_byte: start_byte.min(len),
            next_row: start_row,
        };
    }

    let (mut iter, first_start) = rope.chunks_at(start_byte);
    let mut cs = first_start;
    let mut cur: Option<&str> = iter.next();
    // 跨块行装配缓冲（单块行零拷贝借用、不占缓冲）
    let mut line_buf: Vec<u8> = Vec::new();
    let mut seek = start_byte; // 下一 `\n` 搜索起点（绝对）

    // 逐行账务（宏展开避免闭包捕获借用冲突）：每完整行跑 LineMatches 后累计。
    macro_rules! regex_line {
        ($line:expr, $la:expr, $r:expr) => {{
            for m in LineMatches::new(matcher, $line, whole_word) {
                let s = $la + m.start;
                let e = $la + m.end;
                let tb = ($r.saturating_mul(bucket_count) / div).min(bucket_count - 1);
                buckets[tb] += 1;
                total += 1;
                // 收集：正则逐整行处理 → 触顶行（cap_line_end_abs 设于整行处理之后）的
                // 全部命中都在本行内被收（上界 `collect_limit` = 全量护栏），无行内尾部缺口。
                if collect_matches && matches.len() < collect_limit {
                    matches.push(s..e);
                }
            }
        }};
    }

    'outer: while let Some(chunk) = cur {
        let ce = cs + chunk.len();
        let bytes = chunk.as_bytes();
        if seek >= scan_bound(&cap_line_end_abs, stop_abs) {
            break 'outer;
        }
        if seek >= ce {
            cur = iter.next();
            cs = ce;
            continue 'outer;
        }
        let mut rel = seek - cs;
        loop {
            if cs + rel >= scan_bound(&cap_line_end_abs, stop_abs) {
                break 'outer;
            }
            match mem_find_byte(&bytes[rel..], b'\n') {
                Some(r) => {
                    let ln_abs = cs + rel + r;
                    if ln_abs >= scan_bound(&cap_line_end_abs, stop_abs) {
                        break 'outer; // 行尾已越出本段上界（bound 行对齐，恒小于即正常）
                    }
                    // 行文本 [line_start_abs, ln_abs)：单块行借用 / 跨块行装配
                    if line_buf.is_empty() && line_start_abs >= cs {
                        let line = &chunk[line_start_abs - cs..rel + r];
                        regex_line!(line, line_start_abs, row);
                    } else {
                        line_buf.extend_from_slice(&bytes[rel..rel + r]);
                        let line = String::from_utf8(std::mem::take(&mut line_buf))
                            .expect("rope 为合法 UTF-8");
                        regex_line!(&line, line_start_abs, row);
                    }
                    row += 1;
                    seek = ln_abs + 1;
                    line_start_abs = ln_abs + 1;
                    rel = rel + r + 1;
                    // cap：逐行整行处理完才判满 → 触发行整行已完整计数
                    if stop_at_cap && cap_line_end_abs.is_none() && matches.len() >= cap {
                        cap_line_end_abs = Some(ln_abs);
                        at_cap = true;
                        break 'outer;
                    }
                    if seek >= scan_bound(&cap_line_end_abs, stop_abs) || cs + rel >= ce {
                        break;
                    }
                }
                None => {
                    // 本块余段无 `\n` → 并入跨块行缓冲（行跨块续到下块）
                    line_buf.extend_from_slice(&bytes[rel..]);
                    seek = ce;
                    break;
                }
            }
        }
        cur = iter.next();
        cs = ce;
    }

    // 文档尾：最后一行无尾 `\n` → 处理 [line_start_abs, len)
    if line_start_abs < len && line_start_abs < scan_bound(&cap_line_end_abs, stop_abs) {
        if line_buf.is_empty() {
            // 借自最后一块（尾部仅一次 O(logN) 下降，不逐行）
            let owned = rope.slice(line_start_abs..len).to_string();
            regex_line!(&owned, line_start_abs, row);
        } else {
            let line = String::from_utf8(std::mem::take(&mut line_buf)).expect("rope 为合法 UTF-8");
            regex_line!(&line, line_start_abs, row);
        }
    }

    if let Some(cle) = cap_line_end_abs {
        next_byte = (cle + 1).min(len);
        // `row` 已逐 \n 递增到触发行行尾下一行（cap 行整行处理完才 break）→ 即 stop 行号
    }
    ContiguousScanResult {
        matches,
        total,
        buckets,
        at_cap,
        next_byte,
        next_row: row,
    }
}

/// **rope 既有 chunk 零拷贝整档扫描**（大档两阶段后台主入口；终态架构替代
/// [`scan_contiguous`] 的物化整档再扫）。
///
/// 与逐行 / 整档连续扫描逐字节恒等（oracle `contiguous_byte_identical_to_line_scan`
/// 演进三方恒等护）。字面量走 [`scan_rope_literal`]（块内零拷贝 + 边界小窗），正则走
/// [`scan_rope_regex`]（逐 `\n` 行跨块装配）。`start_byte/start_row` 行对齐（首段 0/0；
/// 续扫取上一段 `next_byte`）；`end_byte` = 本段上界（调用方 +16MiB 提示）；内部把
/// `end_byte` 跨块上取到真行尾+1 作硬停点（`stop_abs`）,与整档连续扫描分块续扫语义
/// 一致（停止点行对齐、绝不切到某命中中间）。
#[allow(clippy::too_many_arguments)]
pub fn scan_contiguous_rope(
    rope: &Rope,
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
    // 默认：收集上界 = cap（向后兼容既有语义）；全量收集调用方（find_goto 阶段 A/B）
    // 显式传更大的护栏/余量预算，见 [`FIND_FULL_COLLECT_MAX_MATCHES`]。
    scan_contiguous_rope_collect(
        rope,
        query,
        options,
        cap,
        cap,
        start_byte,
        start_row,
        end_byte,
        doc_lines,
        bucket_count,
        no_special_fold,
        collect_matches,
        stop_at_cap,
    )
}

/// [`scan_contiguous_rope`] 带 **独立收集上界** `collect_limit` 的版本：`cap` 只作
/// `stop_at_cap` 的**触顶阈值**（landing「i/200+」的判定），`collect_limit` 是本次扫描
/// **实际收集**的上界（全量收集 = 护栏 [`FIND_FULL_COLLECT_MAX_MATCHES`]；触顶后仍收
/// 触顶行内全部、直到 `collect_limit`——杜绝「触顶行被整行计数但其尾部未入 matches」）。
#[allow(clippy::too_many_arguments)]
pub fn scan_contiguous_rope_collect(
    rope: &Rope,
    query: &str,
    options: FindOptions,
    cap: usize,
    collect_limit: usize,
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
    let len = rope.len();
    let empty_default = || ContiguousScanResult {
        matches: Vec::new(),
        total: 0,
        buckets: vec![0; bucket_count],
        at_cap: false,
        next_byte: end_byte.min(len),
        next_row: start_row,
    };
    if query.is_empty() || query.contains(['\n', '\r']) {
        return empty_default();
    }
    // 长字面量（needle ≥ 一整 rope 叶）不走字面量块扫：其命中可跨 ≥2 块界，而字面量
    // 边界窗的 `head` 只取下一块前 n 字节（n ≤ 叶长时一个下一叶足够；n ≥ 叶长时不够）
    // → 漏扫。退回逐行 regex（`regex::escape` 后正则等级等价、逐行跨块装配等价，字节
    // 恒等不破；现实长 needle 只落单行内，逐行扫描亦等价）。
    let matcher = if !options.regex && query.len() >= LITERAL_MAX_NEEDLE {
        let source = regex::escape(query);
        regex::RegexBuilder::new(&source)
            .case_insensitive(!options.case_sensitive)
            .build()
            .ok()
            .map(LineMatcher::Regex)
    } else {
        LineMatcher::build(query, options, no_special_fold)
    };
    let Some(matcher) = matcher else {
        return empty_default(); // 非法正则 → 0 命中、不 panic
    };
    let end = end_byte.min(len);
    let mut src = RopeChunkSource::new(rope, end);
    let stop_abs = rolling_round_up_line(&mut src, end)
        .map(|e| e.min(len))
        .unwrap_or(len)
        .min(len)
        .max(start_byte);
    match &matcher {
        LineMatcher::ByteExact { needle } => scan_rope_literal(
            rope,
            needle,
            needle,
            None,
            options.whole_word,
            cap,
            collect_limit,
            start_byte,
            start_row,
            stop_abs,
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
        } => scan_rope_literal(
            rope,
            needle,
            needle_low,
            Some((*lo, *hi)),
            options.whole_word,
            cap,
            collect_limit,
            start_byte,
            start_row,
            stop_abs,
            doc_lines,
            bucket_count,
            collect_matches,
            stop_at_cap,
        ),
        LineMatcher::Regex(_) => scan_rope_regex(
            rope,
            &matcher,
            options.whole_word,
            cap,
            collect_limit,
            start_byte,
            start_row,
            stop_abs,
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
    use crate::rope_ext::{rope_line_texts, ChunkCursor, LineText, RopeExt};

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
    fn compute_chunk_cursor_cr_multibyte_phantom_and_cap_offsets() {
        // 改造 A 判别式：`compute_matches_with` 走 ChunkCursor 顺序行源后字节区间仍逐位
        // 等于手工推算值——覆盖 `\r` 留行内容（不按 \r\n 断行）、多字节偏移累计、尾幻影
        // 空行、跨行 cap 截断、空文档 1 行空串。改坏骨架行首偏移口径 → 本表红。
        let b = buf("abc\r行中🎉查找\n查找尾\nDEF");
        let (m, _) = compute_matches(&b, "查找", FIND_MATCH_CAP);
        // 行 0 "abc\r行中🎉查找"：abc 3B + \r 1B=4 + 行 3B=7 + 中 3B=10 + 🎉 4B=14 →
        // "查找"@14..20；行 0 共 20B + \n=21 → 行 1 "查找尾" 行首 21 → 21..27。
        assert_eq!(m, vec![14..20, 21..27]);
        // 尾 `\n`：幻影空行不产生命中，扫描正常终止、偏移不受影响（"X查找\n"：
        // 行 0 "X查找" = "X"1B + 查找6B = 7 → 查找@1..7；\n@7 后为幻影空行）。
        let (mp, cp) = compute_matches(&buf("X查找\n"), "查找", FIND_MATCH_CAP);
        assert_eq!(mp, vec![1..7]);
        assert!(!cp);
        let empty = buf("");
        assert_eq!(compute_matches(&empty, "a", FIND_MATCH_CAP), (Vec::new(), false));
        let many = buf("ab\nab\nab\nab\nab\nab");
        let (mc, capped) = compute_matches(&many, "ab", 4);
        assert_eq!(mc, vec![0..2, 3..5, 6..8, 9..11]);
        assert!(capped, "cap=4 时前 4 个命中即截断");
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
        assert_eq!(f.status(0), "?/3", "有匹配但 current=None → ?/N");
        f.current = Some(0);
        assert_eq!(f.status(0), "1/3");
        f.current = Some(2);
        assert_eq!(f.status(0), "3/3");
        f.matches = vec![0..1];
        f.capped = true;
        // 越界 current（陈旧下标）不再兜底显示 1 → `?`（旧契约的兜底 1 已改）。
        assert_eq!(f.status(0), format!("?/{}+", FIND_MATCH_CAP));
        f.current = Some(0);
        assert_eq!(f.status(0), format!("1/{}+", FIND_MATCH_CAP));
        // 精确 total 路径的 `?/total` 形式。
        f.total = Some(42);
        f.current = None;
        assert_eq!(f.status(0), "?/42", "有匹配无当前 + 精确 total → ?/total");
        f.current = Some(0);
        assert_eq!(f.status(0), "1/42", "current=Some(i) 仍显示 i+1/total");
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
        assert_eq!(f.start_position, None, "关条清查找起点");
        assert_eq!(f.match_state, FindMatchState::Idle, "关条回到 Idle");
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
        // 同词重开：恢复匹配表 + 精确 total，免重扫；不再强制定位首匹配。
        assert!(f.restore_cached(3), "同 (版本,词,开关) → 恢复");
        assert_eq!(f.matches, vec![0..2, 5..7]);
        assert_eq!(f.current, None, "恢复只还原结果，不再强制 current=Some(0)");
        assert!(f.visible, "恢复后重新可见（F3 拉高亮）");
        assert_eq!(f.match_state, FindMatchState::Complete, "缓存完成态一并恢复");
        assert!(f.is_complete() && f.is_settled() && !f.is_degraded());
        assert!(!f.needs_rescan(3), "恢复后对当前版本不需要重扫");
        assert!(f.needs_rescan(4), "版本变化即需要重扫");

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

    #[test]
    fn restore_cached_rejects_other_document_even_when_version_zero() {
        // 判别式：换文档（新 Buffer id）后 version 归零 + 同 query → 旧缓存不得恢复。
        // 撤 doc_id 校验 → restore_cached(0) 命中旧文档 matches（3..5 越界/错位）→ 红。
        let mut f = FindOverlay::default();
        f.doc_id = 1;
        f.query = "ab".to_string();
        f.land(0, "ab".into(), vec![0..2, 5..7], false, true);
        f.close_bar();
        assert!(f.restore_cached(0), "同文档同 version → 可恢复（前置）");
        f.close_bar();
        // 换文档：新 buffer id，version 归零、同 query/开关。
        f.doc_id = 2;
        assert!(
            !f.restore_cached(0),
            "换文档（doc_id 变）同 version/同词 → 必须拒绝旧文档缓存"
        );
        assert!(f.matches.is_empty(), "拒绝后不得回填旧 matches");
        assert!(!f.fresh_for(0, "ab"), "旧文档匹配表快照对新文档不新鲜");
        assert!(!f.matches_current(0), "旧文档匹配表不得冒充当前文档结果");
        // 新文档重新落地后恢复正常缓存/新鲜语义。
        f.land(0, "ab".into(), vec![3..5], false, true);
        assert_eq!(f.matches, vec![3..5]);
        f.close_bar();
        assert!(f.restore_cached(0), "新文档重新落地后的缓存可恢复");
        assert_eq!(f.matches, vec![3..5]);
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
        // 匹配表（1 个）短于精确 total（42）→ 降级终态（稳定，非 pending）。
        assert_eq!(f.match_state, FindMatchState::Degraded);
        assert!(f.is_settled(), "降级是稳定终态");
        // 大档全扫精确：status 显示 i/精确N（需求「status 精确」），不再 "i/N+"。
        assert_eq!(f.status(3), "1/42");
        // `land`（小档同步路径）一律清空大档产物 → 复原既有「i/N+」语义。
        f.land(3, "ab".into(), vec![0..2], true, true);
        assert_eq!(f.total, None);
        assert!(f.buckets.is_empty());
        assert_eq!(f.match_state, FindMatchState::Partial, "capped 前缀等待后台升级");
        assert!(!f.is_settled());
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

    /// 判别式·无匹配错误谓词 `is_no_match`：仅「非空查询 + 0 匹配 + 当前新鲜 +
    /// 稳定 Complete」成立；空查询/有匹配/扫描中/脏/部分前缀/降级/旧版本/旧词/换文档
    /// 均不得误报错误红（扫描中必须显示「扫描中…」而非错误）。
    #[test]
    fn is_no_match_predicate_conditions() {
        // 空查询（find_scan_land 清空态落的也是空查询 Complete）→ 不红。
        let mut f = FindOverlay::default();
        f.land(0, String::new(), vec![], false, false);
        assert!(!f.is_no_match(0), "空查询不算无匹配错误");
        assert_eq!(f.status(0), "无匹配");

        // 稳定完成 + 非空查询 + 0 匹配 → 红。
        f.query = "zzz".into();
        f.land(1, "zzz".into(), vec![], false, false);
        assert!(f.is_no_match(1), "稳定完整 0 匹配应判无匹配错误");
        assert_eq!(f.status(1), "无匹配", "文案仍为「无匹配」");

        // 有匹配 → 不红。
        f.matches = vec![0..1];
        assert!(!f.is_no_match(1), "有匹配不算无匹配错误");

        // 扫描中（空 matches + scanning）→ 不红（status = 扫描中…）。
        f.matches.clear();
        f.scanning = true;
        assert!(!f.is_no_match(1), "扫描在途不得误报无匹配红");
        assert_eq!(f.status(1), "扫描中…");
        f.scanning = false;

        // 脏标记（输入/编辑后待重算）→ 不红。
        f.dirty = true;
        assert!(!f.is_no_match(1), "脏表（待重扫）不得误报");
        f.dirty = false;
        assert!(f.is_no_match(1));

        // 旧版本 / 旧词 / 开关变化 / 换文档（旧结果）→ 不红。
        assert!(!f.is_no_match(2), "旧版本结果不得红");
        f.query = "other".into();
        assert!(!f.is_no_match(1), "旧查询词结果不得红");
        f.query = "zzz".into();
        f.regex = true;
        assert!(!f.is_no_match(1), "开关变化后的旧结果不得红");
        f.regex = false;
        f.doc_id = 1;
        f.land(1, "zzz".into(), vec![], false, false);
        f.doc_id = 2;
        assert!(!f.is_no_match(1), "旧文档结果不得红");

        // 部分前缀（capped → Partial）→ 不红（即使 matches 为空）。
        let mut p = FindOverlay::default();
        p.query = "zzz".into();
        p.land(1, "zzz".into(), vec![], true, false);
        assert_eq!(p.match_state, FindMatchState::Partial);
        assert!(!p.is_no_match(1), "Partial 前缀不得误报无匹配红");

        // 降级终态（Degraded，matches 被截断；即使 matches 为空）→ 不红。
        let mut d = FindOverlay::default();
        d.query = "zzz".into();
        d.land_detailed(1, "zzz".into(), vec![], true, 5, vec![0], 1, false);
        assert_eq!(d.match_state, FindMatchState::Degraded);
        assert!(!d.is_no_match(1), "Degraded 终态不得误报无匹配红");

        // 精确总数 0 的完整落地（大档稀有词）→ 红。
        let mut rare = FindOverlay::default();
        rare.query = "rare".into();
        rare.land_detailed(1, "rare".into(), vec![], false, 0, vec![0], 1, true);
        assert!(rare.is_no_match(1), "大档完整精确 0 命中应判无匹配错误");
    }

    // -----------------------------------------------------------------
    // L1/L2/L3：字面量字节快路径 + 零拷贝行视图 + whole_word 词边界
    // -----------------------------------------------------------------

    /// 旧 regex 路径参照（`regex::escape(query)` + `case_insensitive(!)`，逐行 `find_iter`、
    /// 滤零长）——L1 字节快路径的字节恒等 oracle；`whole_word` 按同一词边界后滤。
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
            let text = line.as_ref();
            for m in re.find_iter(text) {
                if m.start() == m.end() {
                    continue;
                }
                if options.whole_word && !is_valid_word_match(text, m.start(), m.end()) {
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

    // -----------------------------------------------------------------
    // 终态架构跨块原语（ChunkMeter / rolling_* / rope_char_*）
    // -----------------------------------------------------------------

    /// 测试用 tiny chunk 源：把文本按固定宽度切成若干块并记录起始绝对偏移。
    struct TinyChunkSource {
        chunks: Vec<(usize, Vec<u8>)>,
        idx: usize,
    }

    impl TinyChunkSource {
        fn new(text: &str, width: usize) -> Self {
            let bytes = text.as_bytes();
            let mut chunks = Vec::new();
            let mut start = 0;
            for c in bytes.chunks(width) {
                chunks.push((start, c.to_vec()));
                start += c.len();
            }
            Self { chunks, idx: 0 }
        }
    }

    impl ChunkSource for TinyChunkSource {
        fn next_chunk(&mut self) -> Option<(usize, &[u8])> {
            let (start, bytes) = self.chunks.get(self.idx)?;
            self.idx += 1;
            Some((*start, bytes))
        }
    }

    /// 用给定宽度把整篇文本按块喂给 [`ChunkMeter`]，直至扫完，返回 meter。
    fn meter_scan_all(text: &str, width: usize) -> ChunkMeter {
        let mut meter = ChunkMeter::new(0, 0);
        let bytes = text.as_bytes();
        let mut start = 0;
        for c in bytes.chunks(width) {
            meter.advance_chunk(start, c, start + c.len());
            start += c.len();
        }
        meter
    }

    #[test]
    fn meter_tiny_chunks_newline_on_boundary_and_multiblock_line() {
        // 文本："ab" "\n" "cd" "\n" "ef" "\n" "\n" "zzz"（字节索引：
        // 0a 1b 2\n 3c 4d 5\n 6e 7f 8\n 9\n 10z 11z 12z）
        // 宽度 2 的块：[\0,2)="ab"、[2,4)="\nc"、[4,6)="d\n"、[6,8)="ef"、
        // [8,10)="\n\n"、[10,12)="zz"、[12,13)="z"——两个 \n 恰在块边界（2、8）。
        let text = "ab\ncd\nef\n\nzzz";
        let mut meter = ChunkMeter::new(0, 0);
        let bytes = text.as_bytes();
        let starts = [0usize, 2, 4, 6, 8, 10, 12];
        let expect: [(usize, usize, usize); 7] = [
            // (扫描后 scan_to, row, line_start)
            (2, 0, 0),   // chunk0 "ab" 无 \n
            (4, 1, 3),   // chunk1 "\nc"：\n@2 → row1，行1（"cd"）行首 3
            (6, 2, 6),   // chunk2 "d\n"：\n@5 → row2，行2（"ef"）行首 6
            (8, 2, 6),   // chunk3 "ef" 无 \n
            (10, 4, 10), // chunk4 "\n\n"：\n@8、\n@9 → row4，行4（"zzz"）行首 10
            (12, 4, 10), // chunk5 "zz" 无 \n
            (13, 4, 10), // chunk6 "z" 无 \n
        ];
        for (i, c) in bytes.chunks(2).enumerate() {
            let s = starts[i];
            meter.advance_chunk(s, c, s + c.len());
            assert_eq!(
                (meter.scan_to, meter.row, meter.line_start),
                expect[i],
                "第 {} 块后状态",
                i
            );
        }
        // 全篇 5 行（末行 "zzz"）→ 末行行号 4、行首 10。
        assert_eq!(meter.row, 4);
        assert_eq!(meter.line_start, 10);

        // 与 ropey 逐行（LF）语义对齐。
        use crate::rope_ext::RopeExt;
        let rope = ropey::Rope::from(text);
        assert_eq!(meter.row, rope.lines_len() - 1);
        assert_eq!(meter.line_start, rope.line_start_offset(meter.row));
    }

    #[test]
    fn meter_reefing_same_interval_does_not_recount() {
        // 同一区间喂两次 → row 不变。
        let mut meter = ChunkMeter::new(0, 0);
        let c = b"ab\ncdxx\n"; // 0a 1b 2\n 3c 4d 5x 6x 7\n
        meter.advance_chunk(0, c, 6); // [0,6)："ab\ncd" → 仅 \n@2 → row1，scan_to=6
        assert_eq!(meter.row, 1);
        meter.advance_chunk(0, c, 6); // 重喂同区间 → 不重计
        assert_eq!(meter.row, 1);
        meter.advance_chunk(0, c, 8); // 扩展 [6,8)："x\n" → \n@7 → row2
        assert_eq!(meter.row, 2);

        // 两块视图连续覆盖同一段：第一块扫到 5，第二块 from=5 续扫 [5,6)。
        let mut m2 = ChunkMeter::new(0, 0);
        m2.advance_chunk(0, b"ab\ncd", 5); // \n@2 → row1，scan_to=5
        m2.advance_chunk(0, b"ab\ncd\n", 6); // [5,6)："\n" → row2
        assert_eq!(m2.row, 2);
        assert_eq!(m2.line_start, 6);
    }

    #[test]
    fn meter_crlf_and_phantom_tail_line_match_ropey() {
        // \r 留在行内容（LF 语义）、尾换行产生幻影空行；行文本跨多块。
        for (text, width) in ["行中中文🎉a\r\nb\n", "x\r", "a\r\nb\r\n", ""].into_iter().zip([3usize, 4, 4, 4]) {
            let meter = meter_scan_all(text, width);
            use crate::rope_ext::RopeExt;
            let rope = ropey::Rope::from(text);
            assert_eq!(
                meter.row,
                rope.lines_len() - 1,
                "row（text={text:?}）"
            );
            assert_eq!(
                meter.line_start,
                rope.line_start_offset(meter.row),
                "line_start（text={text:?}）"
            );
        }
        // 单行无换行 → row=0、行首 0。
        let m = meter_scan_all("中文", 2);
        assert_eq!((m.row, m.scan_to, m.line_start), (0, "中文".len(), 0));
    }

    #[test]
    fn rolling_finds_newline_across_chunks() {
        // "abc\ndef"：0a 1b 2c 3\n 4d 5e 6f；宽度 2 → chunk1 "c\n" 里才有 \n。
        let mk = || TinyChunkSource::new("abc\ndef", 2);
        // pos=1（块内）→ 跨块找到 \n@3。
        assert_eq!(rolling_line_end_abs(&mut mk(), 1), Some(3));
        // pos=2（恰为块首）→ 仍找 \n@3。
        assert_eq!(rolling_line_end_abs(&mut mk(), 2), Some(3));
        // pos=3（恰为 \n 位置本身）→ 找到的是它自己。
        assert_eq!(rolling_line_end_abs(&mut mk(), 3), Some(3));
        // pos=4（\n 之后、块尾）→ 无更多 \n → None。
        assert_eq!(rolling_line_end_abs(&mut mk(), 4), None);
        // 整篇无 \n → None。
        assert_eq!(rolling_line_end_abs(&mut TinyChunkSource::new("abcd", 2), 0), None);
    }

    #[test]
    fn rolling_blank_chunk_sequence_continues_to_next_block() {
        // 无 \n 的 chunk 序列跨块续找（每次用全新源，单遍源不回溯）。
        // "aaaa\naaaa\naaaa\n"（15B）：\n@4、\n@9、\n@14。
        // 块：[0,4)="aaaa"(无)、[4,8)="\naaa"(\n@4)、[8,12)="a\naa"(\n@9)、[12,15)="aa\n"(\n@14)。
        assert_eq!(
            rolling_line_end_abs(&mut TinyChunkSource::new("aaaa\naaaa\naaaa\n", 4), 0),
            Some(4)
        );
        assert_eq!(
            rolling_line_end_abs(&mut TinyChunkSource::new("aaaa\naaaa\naaaa\n", 4), 5),
            Some(9)
        );
        assert_eq!(
            rolling_line_end_abs(&mut TinyChunkSource::new("aaaa\naaaa\naaaa\n", 4), 10),
            Some(14)
        );
        assert_eq!(
            rolling_line_end_abs(&mut TinyChunkSource::new("aaaa\naaaa\naaaa\n", 4), 14),
            Some(14) // 恰为 \n 本身
        );
        assert_eq!(
            rolling_line_end_abs(&mut TinyChunkSource::new("aaaa\naaaa\naaaa\n", 4), 15),
            None // 整篇结尾之后
        );
    }

    #[test]
    fn rolling_round_up_line_returns_next_line_start() {
        // "ab\ncd\nef"：\n@2、\n@5。
        let mk = || TinyChunkSource::new("ab\ncd\nef", 3);
        assert_eq!(rolling_round_up_line(&mut mk(), 0), Some(3));
        assert_eq!(rolling_round_up_line(&mut mk(), 3), Some(6));
        assert_eq!(rolling_round_up_line(&mut mk(), 6), None); // 尾部无 \n
        // 无 \n 文本 → None（文档尾）。
        assert_eq!(
            rolling_round_up_line(&mut TinyChunkSource::new("abcd", 2), 0),
            None
        );
        // round_up 与 line_end_abs 一致：round_up = line_end + 1。
        let text = "ab\ncd\nef";
        for pos in (0..text.len()).step_by(2) {
            let mut s1 = TinyChunkSource::new(text, 2);
            let mut s2 = TinyChunkSource::new(text, 2);
            assert_eq!(
                rolling_round_up_line(&mut s1, pos),
                rolling_line_end_abs(&mut s2, pos).map(|e| e + 1)
            );
        }
    }

    #[test]
    fn rolling_pos_at_block_start_mid_end() {
        // 块 [0,3)="abc"、[3,6)="def"、[6,9)="g\ni"；逐个 pos 位置核对。
        let text = "abcdefg\ni";
        for pos in 0..=text.len() {
            let mut src = TinyChunkSource::new(text, 3);
            // 期望 = 从 pos 起的第一个 \n（无 → None），用 ropey 兜底手算。
            let expected = text.as_bytes()[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|r| pos + r);
            assert_eq!(rolling_line_end_abs(&mut src, pos), expected, "pos={pos}");
        }
    }

    #[test]
    fn rope_char_before_after_multibyte_boundaries() {
        // "中文a"：中=0..3、文=3..6、a=6..7。
        let rope = ropey::Rope::from("中文a");
        assert_eq!(rope_char_before(&rope, 0), None); // 文档首字前
        assert_eq!(rope_char_before(&rope, 3), Some('中'));
        assert_eq!(rope_char_before(&rope, 6), Some('文'));
        assert_eq!(rope_char_before(&rope, 7), Some('a'));
        assert_eq!(rope_char_after(&rope, 0), Some('中'));
        assert_eq!(rope_char_after(&rope, 3), Some('文'));
        assert_eq!(rope_char_after(&rope, 6), Some('a'));
        assert_eq!(rope_char_after(&rope, 7), None); // 文档尾字后

        // emoji 4 字节：🎉=0..4、x=4..5。
        let emoji = ropey::Rope::from("🎉x");
        assert_eq!(rope_char_before(&emoji, 4), Some('🎉'));
        assert_eq!(rope_char_before(&emoji, 5), Some('x'));
        assert_eq!(rope_char_after(&emoji, 0), Some('🎉'));
        assert_eq!(rope_char_after(&emoji, 4), Some('x'));
    }

    #[test]
    fn rope_char_ascii_and_cr() {
        // "ab\rc\n"：0a 1b 2\r 3c 4\n。
        let rope = ropey::Rope::from("ab\rc\n");
        assert_eq!(rope_char_after(&rope, 0), Some('a'));
        assert_eq!(rope_char_after(&rope, 1), Some('b'));
        assert_eq!(rope_char_after(&rope, 2), Some('\r'));
        assert_eq!(rope_char_after(&rope, 3), Some('c'));
        assert_eq!(rope_char_after(&rope, 4), Some('\n'));
        assert_eq!(rope_char_after(&rope, 5), None);
        assert_eq!(rope_char_before(&rope, 5), Some('\n'));
        assert_eq!(rope_char_before(&rope, 0), None);

        // 空 rope。
        let empty = ropey::Rope::new();
        assert_eq!(rope_char_before(&empty, 0), None);
        assert_eq!(rope_char_after(&empty, 0), None);
    }

    // -----------------------------------------------------------------
    // 终态架构：`scan_contiguous_rope`（rope chunk 零拷贝）与逐行 / 整档连续三方恒等
    // -----------------------------------------------------------------

    /// 三方恒等断言：rope chunk 扫描 == 逐行 `scan_matches_full` == 整档连续
    /// `scan_contiguous`（matches / total / buckets 全等）。全档扫、collect=true。
    fn assert_rope_identity(corpus: &str, query: &str, options: FindOptions, bucket_count: usize) {
        let rope = ropey::Rope::from_str(corpus);
        let doc_lines = corpus.bytes().filter(|&b| b == b'\n').count() + 1;
        let len = corpus.len();
        let cap = options.cap.unwrap_or(FIND_MATCH_CAP);
        let mut walker = RopeLineWalker::new(&rope);
        let line_res = scan_matches_full(doc_lines, &mut walker, query, options, bucket_count);
        let contig_res = scan_contiguous(
            corpus, query, options, cap, 0, 0, len, doc_lines, bucket_count, false, true, false,
        );
        let rope_res = scan_contiguous_rope(
            &rope, query, options, cap, 0, 0, len, doc_lines, bucket_count, false, true, false,
        );
        assert_eq!(
            rope_res.matches, line_res.matches,
            "匹配集恒等（rope-chunk vs 逐行；q={query:?} opts={options:?}）"
        );
        assert_eq!(rope_res.total, line_res.total, "total 恒等（vs 逐行）");
        assert_eq!(rope_res.buckets, line_res.buckets, "桶画像恒等（vs 逐行）");
        assert_eq!(
            rope_res.matches, contig_res.matches,
            "匹配集恒等（rope-chunk vs 整档连续；q={query:?} opts={options:?}）"
        );
        assert_eq!(rope_res.total, contig_res.total, "total 恒等（vs 整档连续）");
        assert_eq!(rope_res.buckets, contig_res.buckets, "桶画像恒等（vs 整档连续）");
    }

    #[test]
    fn rope_three_way_identity_multiblock() {
        // >大数据 → 多块（1024 字符叶）→ 天然跨块根；覆盖中英/emoji/CRLF/行首行尾。
        let mut parts = String::new();
        for i in 0..80 {
            parts.push_str(&format!("fn f{i}() {{ let x = \"needle test\"; g({i}); }}\n"));
        }
        let corpus = format!(
            "{parts}\n中文查找 needle 测试🎉\r\nanother needle line\nNEEDLE needle end",
        );
        let queries: &[(&str, bool, bool, bool)] = &[
            ("needle", false, false, false), // ByteFold（无 s/k/ſ/K）
            ("NEEDLE", false, false, false), // 大写同样折叠
            ("needle", false, false, true),  // whole_word
            ("needle", false, true, false),  // ByteExact 区分大小写
            ("test", false, false, false),   // 含 s → no_special_fold=false → 正则兜底
            ("test", true, false, false),    // 显式正则
            ("中", false, false, false),     // 非 ASCII → 正则兜底
        ];
        for (q, re, cs, ww) in queries {
            assert_rope_identity(
                &corpus,
                q,
                FindOptions {
                    regex: *re,
                    case_sensitive: *cs,
                    whole_word: *ww,
                    cap: Some(FIND_MATCH_CAP),
                },
                4,
            );
        }
    }

    #[test]
    fn rope_identity_crlf_and_tail_no_newline() {
        // CRLF + 末行无尾换行（文档尾尾行处理）+ whole_word。
        let corpus = "needle\r\nx needle y\nneedle test\nzz needle";
        for ww in [false, true] {
            assert_rope_identity(
                corpus,
                "needle",
                FindOptions {
                    whole_word: ww,
                    cap: Some(50),
                    ..Default::default()
                },
                3,
            );
        }
        // 空文档 / 单行
        assert_rope_identity("", "needle", FindOptions::default(), 2);
        assert_rope_identity("needle", "needle", FindOptions::default(), 2);
    }

    #[test]
    fn rope_identity_long_line_cross_chunks() {
        // 超长单行跨 ≥2 块（千字符叶）+ 行内多处 needle → 单行内接缝覆盖。
        let mut corpus = String::new();
        corpus.push_str("head needle ");
        for _ in 0..400 {
            corpus.push_str("abcdefghijklmnopqrstuvwxyz0123456789needle ");
        }
        corpus.push_str("needle tail");
        assert_rope_identity(&corpus, "needle", FindOptions::default(), 2);
        assert_rope_identity(
            &corpus,
            "needle",
            FindOptions {
                whole_word: true,
                ..Default::default()
            },
            2,
        );
        // 长行 + 正则锚（`$` 只在每行末尾命中 = 文档末尾一次）
        assert_rope_identity(
            &corpus,
            "tail$",
            FindOptions {
                regex: true,
                case_sensitive: false,
                ..Default::default()
            },
            2,
        );
    }

    #[test]
    fn rope_two_phase_continuation_equals_full() {
        // 阶段 1（stop_at_cap）+ 阶段 2（分块续扫补 total/桶）累计 = 一次性全档：
        // 验证 next_byte/next_row 行对齐、跨块 carry、cap 触发行整行完整计数。
        let mut corpus = String::new();
        for i in 0..100 {
            corpus.push_str(&format!("line{i:03} needle body needle xyz needle {i}\n"));
        }
        let rope = ropey::Rope::from_str(&corpus);
        let doc_lines = corpus.bytes().filter(|&b| b == b'\n').count() + 1;
        let len = corpus.len();
        let opts = FindOptions::default();
        let full = scan_contiguous_rope(
            &rope, "needle", opts, FIND_MATCH_CAP, 0, 0, len, doc_lines, 8, false, true, false,
        );
        let a = scan_contiguous_rope(
            &rope, "needle", opts, FIND_MATCH_CAP, 0, 0, len, doc_lines, 8, false, true, true,
        );
        assert!(a.at_cap, "300 命中 > cap=200 → 阶段 1 早停截断");
        assert_eq!(a.matches.len(), FIND_MATCH_CAP);
        let mut total = a.total;
        let mut buckets = a.buckets.clone();
        let mut sb = a.next_byte;
        let mut sr = a.next_row;
        const BLOCK: usize = 333;
        while sb < len {
            let to = (sb + BLOCK).min(len);
            let seg = scan_contiguous_rope(
                &rope, "needle", opts, FIND_MATCH_CAP, sb, sr, to, doc_lines, 8, false, false,
                false,
            );
            sb = seg.next_byte;
            sr = seg.next_row;
            total += seg.total;
            for (i, &v) in seg.buckets.iter().enumerate() {
                buckets[i] += v;
            }
        }
        assert_eq!(a.matches, full.matches, "阶段 1 前 cap 命中与全档一致");
        assert_eq!(total, full.total, "两阶段累计命中数 = 一次性全档");
        assert_eq!(buckets, full.buckets, "两阶段累计桶 = 一次性全档");
        assert_eq!(sb, len);
    }

    #[test]
    fn rope_cap_last_line_no_newline() {
        // cap 恰好在末行命中触发（末行无尾 `\n`）→ cap_line_end=len、next_byte=len。
        let mut corpus = String::new();
        for _ in 0..39 {
            corpus.push_str("needle line\n");
        }
        corpus.push_str("needle"); // 第 40 个命中,末行无尾换行
        let rope = ropey::Rope::from_str(&corpus);
        let doc_lines = 40;
        let len = corpus.len();
        let r = scan_contiguous_rope(
            &rope, "needle", FindOptions::default(), 40, 0, 0, len, doc_lines, 2, false, true, true,
        );
        assert!(r.at_cap, "恰好集满 cap=40 → 截断标记");
        assert_eq!(r.matches.len(), 40, "收集全部 40 命中");
        assert_eq!(r.total, 40, "触发行（末行）整行完整计数");
        assert_eq!(r.next_byte, len, "末行无 `\\n` → next_byte=文档尾");
        // 与逐行参照 total 对齐
        let mut walker = RopeLineWalker::new(&rope);
        let line_res = scan_matches_full(doc_lines, &mut walker, "needle", FindOptions::default(), 2);
        assert_eq!(line_res.total, 40);
    }

    #[test]
    fn rope_seam_sweep_needle_all_offsets() {
        // 在一条超长行上以多个不同偏移放置 needle（标记密集）→ 任一真实块边把 needle
        // 切开时三方恒等仍须成立（多偏移同时跨缝 = 天然覆盖接缝 win_base/accept/carry）。
        let base = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut corpus = base.repeat(120); // ≈7440B → ~8 个 1024 字符叶
        let mut offset = 7usize;
        let marker = "AAANEEDLEZZ";
        while offset + marker.len() < corpus.len() {
            corpus.replace_range(offset..offset, marker);
            offset += 257;
        }
        assert_rope_identity(&corpus, "NEEDLE", FindOptions::default(), 8);
        assert_rope_identity(
            &corpus,
            "NEEDLE",
            FindOptions {
                whole_word: true,
                ..Default::default()
            },
            8,
        );
    }

    #[test]
    fn rope_literal_long_needle_cross_leaves() {
        // R1 判别式：needle ≥ [`LITERAL_MAX_NEEDLE`]（一整叶；此处 2024 > 1024 且起点距叶
        // 界 < 1000 → 命中跨 ≥2 块界）——`scan_contiguous_rope` 必须退逐行 regex 保恒等
        // （撤「长字面量退 regex」路由 → rope 侧漏 0 命中 → 红）。
        let needle = "K".repeat(LITERAL_MAX_NEEDLE + 1000);
        let corpus = format!("{}0123456789\n{}tail\n", "x".repeat(500), needle);
        assert_rope_identity(&corpus, &needle, FindOptions::default(), 3);
        assert_rope_identity(
            &corpus,
            &needle,
            FindOptions {
                case_sensitive: true,
                ..Default::default()
            },
            3,
        );
    }

    #[test]
    fn chunk_cursor_yields_ropey_lines_with_offsets() {
        // 骨架与 ropey `lines_len`/`slice_line` 逐行一致（fold/stats 消费方的行口径）：
        // 行号 / 行首字节偏移 / 行文本三项对齐；空文档 1 行空串；尾 `\n` → 幻影空行。
        let cases: &[&str] = &[
            "",
            "a",
            "a\n",
            "a\nb",
            "a\nb\n",
            "\n",
            "\n\n",
            "a\n\nb\n\n",
            "hello world\nsecond line\nlast",
            "中文内容\n跨行测试\n尾部",
            "abc\r\nxyz\r\nend",
        ];
        for text in cases {
            let rope = ropey::Rope::from_str(text);
            let got: Vec<(usize, usize, String)> = ChunkCursor::new(&rope, 0, 0)
                .map(|(r, s, t)| (r, s, t.as_str().to_owned()))
                .collect();
            let expect_len = rope.lines_len();
            assert_eq!(got.len(), expect_len, "行数 vs ropes lines_len: {text:?}");
            let mut off = 0usize;
            for (i, (row, start, text)) in got.iter().enumerate() {
                let exp: String = rope.slice_line(i).to_string();
                assert_eq!(*row, i, "行号: {text:?}");
                assert_eq!(*start, off, "行首字节偏移: {text:?}");
                assert_eq!(text, &exp, "行文本: {text:?}");
                off += exp.len() + 1;
            }
            // 重建恒等：所有行按 `\n` 连接 == 原文（含尾幻影空行）。
            let rebuilt: String = got
                .iter()
                .map(|(_, _, t)| t.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(rebuilt, *text, "重建恒等: {text:?}");
        }
    }

    #[test]
    fn chunk_cursor_single_block_borrowed_cross_chunk_owned() {
        // 短行（含中文）完全落在一叶内 → Borrowed 零拷贝；超长单行跨多叶 → Owned。
        {
            let rope = ropey::Rope::from_str("hello\n中文\nworld");
            let mut c = ChunkCursor::new(&rope, 0, 0);
            for expect_borrowed in [true, true, true] {
                let (_, _, t) = c.next().expect("行");
                assert_eq!(matches!(t, LineText::Borrowed(_)), expect_borrowed, "{t:?}");
            }
            assert!(c.next().is_none(), "无多余行");
        }
        // 6000 中文字符单行 → 跨多叶必 Owned；后续短行 Borrowed。
        let long = "长".repeat(6000);
        let text = format!("{long}\n尾行");
        let rope = ropey::Rope::from_str(&text);
        let mut c = ChunkCursor::new(&rope, 0, 0);
        let (r0, s0, t0) = c.next().expect("行0");
        assert_eq!((r0, s0), (0, 0));
        assert!(matches!(t0, LineText::Owned(_)), "跨叶长行必须 Owned: {t0:?}");
        assert_eq!(t0.as_str(), long);
        let (r1, s1, t1) = c.next().expect("行1");
        assert_eq!((r1, s1), (1, long.len() + 1));
        assert_eq!(t1.as_str(), "尾行");
        assert!(c.next().is_none(), "无多余行");
    }

    #[test]
    fn chunk_cursor_from_mid_document() {
        // 分块续扫姿势：从任意字节偏移（含行中途）起扫，首行 = [start, 下一个 `\n`)。
        let text = "alpha\nbravo\ncharlie\ndelta";
        let rope = ropey::Rope::from_str(text);
        let mut c = ChunkCursor::new(&rope, 6, 1);
        let (r, s, t) = c.next().expect("行");
        assert_eq!((r, s), (1, 6));
        assert_eq!(t.as_str(), "bravo");
        let (r, s, t) = c.next().expect("行");
        assert_eq!((r, s), (2, 12));
        assert_eq!(t.as_str(), "charlie");
        let (r, s, t) = c.next().expect("行");
        assert_eq!((r, s), (3, 20));
        assert_eq!(t.as_str(), "delta");
        assert!(c.next().is_none(), "无多余行");
    }

    #[test]
    fn chunk_cursor_cross_chunk_tail_line_owned_no_phantom() {
        // 跨叶长行即文档末行（无尾 `\n`）→ 收尾 Owned 拼接、无幻影空行（覆盖
        // 评审 F4：跨块行 + 无尾换行的唯一收尾分支）。
        let long = "长".repeat(6000);
        let rope = ropey::Rope::from_str(&long);
        let mut c = ChunkCursor::new(&rope, 0, 0);
        let (r, s, t) = c.next().expect("仅 1 行");
        assert_eq!((r, s), (0, 0));
        assert!(matches!(t, LineText::Owned(_)), "跨叶末行必须 Owned: {t:?}");
        assert_eq!(t.as_str(), long);
        assert!(c.next().is_none(), "无幻影空行");
    }

    #[test]
    fn rope_line_texts_match_line_shared_semantics() {
        // 物化序列逐行 == line_shared（`\r` 留行内容、尾幻影/空文档口径、越界空串），
        // 即「共享骨架访问器喂搜索引擎时文本逐位一致」。
        let cases = [
            "",
            "a\n",
            "中文\r\n尾行",
            "b\nc",
            "hello world\nsecond\nlast\n",
        ];
        for text in cases {
            let rope = ropey::Rope::from_str(text);
            let lines = rope_line_texts(&rope);
            assert_eq!(lines.len(), rope.lines_len(), "行数: {text:?}");
            for r in 0..rope.lines_len() {
                let exp = crate::buffer::line_shared(&rope, r);
                assert_eq!(lines[r].as_str(), exp.as_ref(), "文本 {text:?} 行 {r}");
            }
        }
    }

    #[test]
    fn chunk_cursor_chunk_boundary_seams() {
        // 深度评审 F1 护栏：把 `\n`/`\r` 精确压到 rope 叶（默认 1024 字符/叶）边界上——
        // 块尾 `\n`、块首 `\n`、`\r` 块尾+`\n` 块首跨块、块尾 `\n`+幻影、首字节 `\n`——
        // 逐位对拍 ropey `slice_line`/`lines_len` 与行首偏移（锁定接缝，防未来回归）。
        let cases = [
            format!("{}\n{}", "x".repeat(1023), "y".repeat(1023)),   // 1024 淬叶界：\n=叶末
            format!("{}\n尾", "x".repeat(1024)),                       // \n=次叶首字节
            format!("{}\r\n{}", "x".repeat(1023), "y".repeat(1023)),  // \r 叶末 + \n 首字节跨缝
            format!("{}\n", "x".repeat(1023)),                        // \n 叶末 + 尾幻影
            format!("{}{}", "\n", "x".repeat(1023)),                  // 首字节 \n（首行空行）
        ];
        for text in cases {
            let rope = ropey::Rope::from_str(&text);
            let got: Vec<(usize, usize, String)> = ChunkCursor::new(&rope, 0, 0)
                .map(|(r, s, t)| (r, s, t.as_str().to_owned()))
                .collect();
            assert_eq!(got.len(), rope.lines_len(), "行数: {text:.40}");
            let mut off = 0usize;
            for (i, (row, start, txt)) in got.iter().enumerate() {
                let exp = rope.slice_line(i).to_string();
                assert_eq!(*row, i, "行号: {text:.40}");
                assert_eq!(*start, off, "行首偏移: {text:.40}");
                assert_eq!(txt, &exp, "行文本: {text:.40}");
                off += exp.len() + 1;
            }
        }
    }

    // -----------------------------------------------------------------
    // 同步 matcher 特殊折叠判据 + 三方恒等（sync / async rope / regex）
    // -----------------------------------------------------------------

    /// 判别式·同步路径消费文档 memo：无 ſ/K 文档的 s/k 忽略大小写字面量必须走
    /// ByteFold（撤修复=回固定 false → kind 变 Regex → 红）；含 ſ/K 文档仍走 regex
    /// 且命中 teſt/Kelvin（ByteFold 会漏 → 红）；预写 memo 后必须真实读取（含反向
    /// 写值判别：删 `find_no_special_fold()` 读取分支会红）；显式
    /// `no_special_fold=false` 入口保持 regex 兜底。另断言 memo 写回后编辑推进版本即失效。
    #[test]
    fn sync_compute_uses_bytefold_when_no_special_fold_and_regex_guard() {
        let ci = FindOptions {
            regex: false,
            case_sensitive: false,
            whole_word: false,
            cap: None,
        };
        let plain = buf("test TEST tested\nkeyboard K");
        let (m, _) = compute_matches_with(&plain, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::ByteFold),
            "无 ſ/K 文档的含 s 字面量应走 ByteFold（非 regex）"
        );
        assert_eq!(m, regex_reference(&plain, "test", ci));
        let (k, _) = compute_matches_with(&plain, "k", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::ByteFold),
            "无 ſ/K 文档的含 k 字面量应走 ByteFold"
        );
        assert_eq!(k, regex_reference(&plain, "k", ci));

        let special = buf("a teſt b\nplain test\nKelvin key");
        let (ms, _) = compute_matches_with(&special, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::Regex),
            "含 ſ 文档必须保留 regex 兜底"
        );
        assert_eq!(ms, regex_reference(&special, "test", ci));
        assert_eq!(ms.len(), 2, "regex 命中 teſt + test（ByteFold 会漏 teſt）");
        let (mk, _) = compute_matches_with(&special, "k", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::Regex),
            "含 K 文档必须保留 regex 兜底"
        );
        assert_eq!(mk, regex_reference(&special, "k", ci));
        assert!(mk.len() >= 2, "regex 命中 Kelvin + key");

        // 预写 memo 正例：无 ſ/K 预写 true → 读 memo 走 ByteFold；含 ſ/K 预写 false →
        // 读 memo 走 Regex 且含 teſt 命中（不重新探针覆盖）。
        let mut plain_memo = buf("test TEST tested\nkeyboard K");
        plain_memo.set_find_no_special_fold(true);
        let (plain_memo_hits, _) = compute_matches_with(&plain_memo, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::ByteFold),
            "预写 memo=true → compute_matches_with 必须读 memo 走 ByteFold"
        );
        assert_eq!(plain_memo_hits, regex_reference(&plain_memo, "test", ci));

        let special_text = "a teſt b\nplain test\nKelvin key";
        let mut special_memo = buf(special_text);
        special_memo.set_find_no_special_fold(false);
        let (special_memo_hits, _) = compute_matches_with(&special_memo, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::Regex),
            "预写 memo=false → compute_matches_with 必须读 memo 走 Regex"
        );
        assert_eq!(special_memo_hits, regex_reference(&special_memo, "test", ci));
        assert!(
            special_memo_hits
                .iter()
                .any(|r| &special_text[r.clone()] == "teſt"),
            "含 ſ 文档预写 memo=false 时必须保留 regex 的 teſt 命中"
        );

        // 反向写值判别（仅测试合成）：memo 与文档真值相反时仍须按 memo 选路，
        // 删 `find_no_special_fold()` 读取分支 → 回落 rope 探针 → kind 翻转为红。
        let mut plain_forced = buf("plain test");
        plain_forced.set_find_no_special_fold(false);
        let (plain_forced_hits, _) = compute_matches_with(&plain_forced, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::Regex),
            "memo=false 必须被读取（删读取分支会重探针成 ByteFold 红）"
        );
        assert_eq!(plain_forced_hits, regex_reference(&plain_forced, "test", ci));

        let mut special_forced = buf(special_text);
        special_forced.set_find_no_special_fold(true);
        let (special_forced_hits, _) = compute_matches_with(&special_forced, "test", ci);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::ByteFold),
            "memo=true 必须被读取（删读取分支会重探针成 Regex 红）"
        );
        assert_eq!(
            special_forced_hits.len(),
            1,
            "memo=true 强制 ByteFold 只命中 ASCII test（漏 teſt）"
        );
        assert_eq!(&special_text[special_forced_hits[0].clone()], "test");

        let _ = compute_matches_with_no_special_fold(&plain, "test", ci, false);
        assert_eq!(
            last_sync_matcher_kind(),
            Some(SyncMatcherKind::Regex),
            "显式 no_special_fold=false 入口仍退 regex（保字节恒等兜底）"
        );

        let mut mb = buf("plain test");
        assert_eq!(mb.find_no_special_fold(), None, "初始无 memo");
        mb.set_find_no_special_fold(true);
        assert_eq!(mb.find_no_special_fold(), Some(true), "写回后可复用");
        mb.apply_edit(0..1, "P");
        assert_eq!(
            mb.find_no_special_fold(),
            None,
            "编辑推进版本 → memo 自动失效（不拿旧内容占新版本）"
        );
    }

    /// 判别式·三方逐区间一致：同步 `compute_matches_with`（自动 memo→ByteFold）、异步
    /// `scan_contiguous_rope`（生产同款 no_special_fold 判定）、旧 regex 兜底参照在
    /// 普通 ASCII / s·k / 含 ſ·K / whole_word / 大小写敏感与不敏感 / 正则 / 跨 chunk
    /// 语料上 matches/total/桶全等。撤 ByteFold 修复或误放行含 ſ/K 文档 → 红。
    #[test]
    fn sync_async_regex_three_way_identity_with_special_fold_and_cross_chunk() {
        let mut cross_plain = String::new();
        for i in 0..90 {
            cross_plain.push_str(&format!(
                "fn f{i}() {{ let key = \"test {i}\"; g({i}); }}\n"
            ));
        }
        cross_plain.push_str(&format!("{}test TEST tested\n", "a".repeat(1022)));
        cross_plain.push_str("key kelvin K test_end\n");
        let cross_special = format!(
            "{}{}test\nKelvin teſt key\n{}",
            "b".repeat(1022),
            "x".repeat(1500),
            "y".repeat(1500)
        );
        let corpora: [(&str, String); 4] = [
            (
                "ascii",
                "needle TEST test tested\nkey kelvin K\ncat at scatter\nprefix ^test test$ . x"
                    .to_string(),
            ),
            (
                "special",
                "teſt TEſT test TEST\nKelvin key K k\nneedle test_end".to_string(),
            ),
            ("cross_chunk_plain", cross_plain),
            ("cross_chunk_special", cross_special),
        ];
        let probes: &[(&str, bool, bool, bool)] = &[
            ("needle", false, false, false),
            ("needle", false, true, false),
            ("needle", false, false, true),
            ("test", false, false, false),
            ("test", false, false, true),
            ("TEST", false, false, false),
            ("test", false, true, false),
            ("k", false, false, false),
            ("kelvin", false, false, true),
            ("Key", false, false, true),
            ("te.t", true, false, false),
            ("^test|k$", true, true, false),
            ("t.st", true, false, true),
        ];
        for (label, corpus) in &corpora {
            let b = buf(corpus);
            let rope = b.text().clone();
            let doc_lines = count_lf_lines(corpus);
            let no_special = rope_no_special_fold(&rope);
            assert_eq!(
                no_special,
                test_no_special_fold(corpus),
                "[{label}] 生产/测试 no_special_fold 判据一致"
            );
            for (q, regex, cs, ww) in probes {
                let opts = FindOptions {
                    regex: *regex,
                    case_sensitive: *cs,
                    whole_word: *ww,
                    cap: None,
                };
                let sync = compute_matches_with(&b, q, opts).0;
                let async_res = scan_contiguous_rope(
                    &rope,
                    q,
                    opts,
                    usize::MAX,
                    0,
                    0,
                    corpus.len(),
                    doc_lines,
                    8,
                    no_special,
                    true,
                    false,
                );
                let fallback = regex_reference(&b, q, opts);
                assert_eq!(
                    sync, fallback,
                    "[{label}] sync vs regex 兜底恒等（q={q:?} cs={cs} ww={ww} re={regex}）"
                );
                assert_eq!(
                    async_res.matches, sync,
                    "[{label}] async rope vs sync 恒等（q={q:?} cs={cs} ww={ww} re={regex}）"
                );
                assert_eq!(
                    async_res.total,
                    sync.len(),
                    "[{label}] async total=匹配数（q={q:?}）"
                );
                assert_eq!(
                    async_res.buckets.iter().map(|&n| n as usize).sum::<usize>(),
                    sync.len(),
                    "[{label}] async 桶合计=匹配数（q={q:?}）"
                );
            }
        }
    }

    /// 判别式·后台落地聚焦/保持语义：`should_focus_first` 仅首查/失效结果聚焦首个；
    /// `land(focus_first=false)` 保留已导航 current，越界安全 clamp 到末个有效命中。
    #[test]
    fn land_preserves_current_and_clamps_out_of_range() {
        let mut f = FindOverlay::default();
        f.query = "ab".into();
        f.land(3, "ab".into(), vec![0..2, 4..6, 8..10], false, true);
        f.current = Some(2);
        assert!(!f.should_focus_first(3, "ab"), "同查询已有新鲜结果 → 不回跳");
        f.land(3, "ab".into(), vec![0..2, 4..6], false, false);
        assert_eq!(f.current, Some(1), "越界 current 安全 clamp 到末个有效命中");
        f.current = Some(1);
        f.land(3, "ab".into(), vec![0..2, 4..6, 8..10], false, false);
        assert_eq!(f.current, Some(1), "同查询落地保留用户已导航的 current");
        f.current = None;
        assert!(f.should_focus_first(3, "ab"), "无 current → 聚焦首个");
        f.land(3, "ab".into(), vec![0..2], false, true);
        assert_eq!(f.current, Some(0));
        f.current = Some(0);
        assert!(
            f.should_focus_first(4, "ab"),
            "版本变（旧 matches 失效）→ 聚焦首个"
        );
    }

    // -----------------------------------------------------------------
    // F1a：查找起点 / 显式完成态 / 纯 helper（selection·next·prev·replace 映射）
    // -----------------------------------------------------------------

    #[test]
    fn start_position_set_get_clear_and_lifecycle() {
        let mut f = FindOverlay::default();
        assert_eq!(f.start_position(), None, "初始为 None");
        f.set_start_position(123);
        assert_eq!(f.start_position(), Some(123));
        f.query = "ab".into();
        f.invalidate();
        assert_eq!(f.start_position, Some(123), "invalidate 不清查找起点");
        f.query = "abc".into();
        assert_eq!(f.start_position, Some(123), "查询变化不清查找起点");
        f.open_bar();
        assert_eq!(f.start_position, Some(123), "open_bar 不清（视图可写入）");
        f.land(1, "abc".into(), vec![0..3], false, true);
        assert_eq!(f.start_position, Some(123), "land 不清查找起点");
        f.close_bar();
        assert_eq!(f.start_position, None, "close_bar 清查找起点");
        f.set_start_position(9);
        f.clear_start_position();
        assert_eq!(f.start_position, None, "显式 clear");
    }

    #[test]
    fn replace_revealed_lifecycle_and_open_close_reset() {
        let mut f = FindOverlay::default();
        assert!(!f.replace_revealed(), "默认折叠");
        f.set_replace_revealed(true);
        assert!(f.replace_revealed());
        assert!(!f.toggle_replace_revealed(), "toggle true → false");
        assert!(f.toggle_replace_revealed(), "toggle false → true");

        // 展开态读写不改查询/锚点/匹配/当前命中。
        f.query = "ab".into();
        f.set_start_position(42);
        f.land(1, "ab".into(), vec![0..2, 4..6], false, true);
        f.set_replace_revealed(true);
        assert_eq!(f.start_position(), Some(42), "展开态不改查找起点");
        assert_eq!(f.matches, vec![0..2, 4..6], "展开态不改匹配表");
        assert_eq!(f.current, Some(0), "展开态不改当前命中");
        assert_eq!(f.query, "ab", "展开态不改查询词");

        // open_bar 复位折叠，但不清查找起点（视图层在 open_bar 前写入锚点）。
        f.open_bar();
        assert!(!f.replace_revealed(), "open_bar 复位折叠");
        assert_eq!(f.start_position(), Some(42), "open_bar 不动 start_position");

        // close_bar 复位折叠并保留 last_query。
        f.set_replace_revealed(true);
        f.close_bar();
        assert!(!f.replace_revealed(), "close_bar 复位折叠");
        assert_eq!(f.last_query, "ab", "close_bar 保留 last_query");
        assert_eq!(f.start_position(), None, "close_bar 清查找起点");

        // 关闭后再 open_bar：回显 last_query 但保持折叠。
        f.open_bar();
        assert!(!f.replace_revealed(), "重开仍折叠");
        assert_eq!(f.query, "ab", "open_bar 回顾 last_query");
    }

    #[test]
    fn seed_query_from_selection_handles_multiline_and_regex_escape() {
        assert_eq!(seed_query_from_selection("", false), None);
        assert_eq!(
            seed_query_from_selection("a\nb", false),
            None,
            "多行不 seed"
        );
        assert_eq!(
            seed_query_from_selection("a\rb", true),
            None,
            "含 CR 不 seed"
        );
        assert_eq!(
            seed_query_from_selection("a+b", false),
            Some("a+b".to_string()),
            "字面量模式原样使用"
        );
        let escaped = seed_query_from_selection("foo(bar)", true).expect("单行可 seed");
        assert_eq!(
            escaped,
            regex::escape("foo(bar)"),
            "正则模式按字面转义选区文本"
        );
        let b = buf("foo(bar) foo(bar) foobar");
        let (m, _) = compute_matches_with(
            &b,
            &escaped,
            FindOptions {
                regex: true,
                case_sensitive: false,
                whole_word: false,
                cap: Some(FIND_MATCH_CAP),
            },
        );
        assert_eq!(
            m,
            vec![0..8, 9..17],
            "转义后按字面命中两处 foo(bar)，不误命中 foobar"
        );
    }

    #[test]
    fn match_state_tracks_partial_complete_and_degraded() {
        let mut f = FindOverlay::default();
        assert_eq!(f.match_state, FindMatchState::Idle);
        f.query = "ab".into();
        // 阶段 A：capped 前缀落地 → Partial（等待阶段 B）。
        f.land(2, "ab".into(), vec![0..2], true, true);
        assert_eq!(f.match_state, FindMatchState::Partial);
        assert!(!f.is_complete() && !f.is_settled() && !f.is_degraded());
        assert!(!f.needs_rescan(2), "前缀对当前版本仍新鲜");
        assert!(f.needs_rescan(3), "版本变化需重扫");
        // 阶段 B：全扫完成、匹配表 == total → Complete（稳定终态）。
        f.land_detailed(
            2,
            "ab".into(),
            vec![0..2, 3..5, 6..8],
            true,
            3,
            vec![3],
            1,
            true,
        );
        assert_eq!(f.match_state, FindMatchState::Complete);
        assert!(f.is_complete() && f.is_settled() && !f.is_degraded());
        // 降级：matches=200、total>=500k → Degraded 稳定终态，不得永久 pending。
        let mut d = FindOverlay::default();
        d.query = "update".into();
        let matches: Vec<Range<usize>> = (0..FIND_MATCH_CAP).map(|i| i * 2..i * 2 + 2).collect();
        d.land_detailed(
            5,
            "update".into(),
            matches,
            true,
            600_000,
            vec![1, 2, 3, 4],
            100,
            true,
        );
        assert_eq!(d.match_state, FindMatchState::Degraded);
        assert!(d.is_degraded());
        assert!(d.is_complete(), "降级是全扫终态（非等待 complete）");
        assert!(d.is_settled(), "降级稳定态不得永久 pending");
        assert!(!d.needs_rescan(5));
        assert_eq!(d.status(5), "1/600000");
        // invalidate 后回到 Idle（旧结果不再宣称完成）。
        d.invalidate();
        assert_eq!(d.match_state, FindMatchState::Idle);
        assert!(!d.is_settled() && !d.is_complete());
        assert!(d.needs_rescan(5), "invalidate 后需重扫");
    }

    #[test]
    fn restore_cached_preserves_degraded_and_partial_states() {
        // 降级缓存：重开恢复为 Degraded 稳定态（不误判 pending、不重扫）。
        let mut f = FindOverlay::default();
        f.query = "up".into();
        let matches: Vec<Range<usize>> = (0..FIND_MATCH_CAP).map(|i| i * 2..i * 2 + 2).collect();
        f.land_detailed(
            7,
            "up".into(),
            matches,
            true,
            600_000,
            vec![2],
            10,
            true,
        );
        f.close_bar();
        assert!(f.restore_cached(7));
        assert_eq!(f.match_state, FindMatchState::Degraded);
        assert_eq!(f.current, None, "恢复不再跳首匹配");
        assert!(f.is_settled() && f.is_degraded());
        assert_eq!(f.status(7), "?/600000", "有匹配无当前 → ?/total");

        // 阶段 A 不完整缓存：恢复为 Partial（结果可复用不重扫，但不误判已稳定）。
        let mut p = FindOverlay::default();
        p.query = "ab".into();
        p.land(3, "ab".into(), vec![0..2, 3..5], true, true);
        p.close_bar();
        assert!(p.restore_cached(3));
        assert_eq!(p.match_state, FindMatchState::Partial);
        assert_eq!(p.current, None);
        assert_eq!(p.matches, vec![0..2, 3..5], "部分结果仍可复用");
        assert!(!p.is_settled() && !p.is_complete(), "不得误判为完成");
        assert_eq!(p.status(3), format!("?/{}+", FIND_MATCH_CAP));
    }

    #[test]
    fn find_current_for_selection_cases() {
        let m = [10..15, 20..25, 30..35];
        // 空选区：匹配内 / 边界 / 间隙 / 末尾之后。
        assert_eq!(find_current_for_selection(&m, 10..10), Some(0), "起点在匹配首");
        assert_eq!(find_current_for_selection(&m, 12..12), Some(0), "空选区在匹配内");
        assert_eq!(find_current_for_selection(&m, 14..14), Some(0), "匹配内末端");
        assert_eq!(
            find_current_for_selection(&m, 15..15),
            Some(1),
            "恰在匹配尾（end 归下一匹配）"
        );
        assert_eq!(find_current_for_selection(&m, 0..0), Some(0), "匹配前 → 首个");
        assert_eq!(
            find_current_for_selection(&m, 16..16),
            Some(1),
            "间隙 → 首个 start>=sel.start"
        );
        assert_eq!(find_current_for_selection(&m, 26..26), Some(2), "第二间隙");
        assert_eq!(find_current_for_selection(&m, 35..35), None, "末尾之后 → None");
        assert_eq!(find_current_for_selection(&m, 99..99), None, "远后 → None");
        // 非空选区：相交 / 无相交回退 / 跨多个 / 末尾之后。
        assert_eq!(
            find_current_for_selection(&m, 12..22),
            Some(0),
            "跨匹配 0 与 1 → 首个相交"
        );
        assert_eq!(
            find_current_for_selection(&m, 16..19),
            Some(1),
            "间隙内无相交 → 首个 start>=start"
        );
        assert_eq!(
            find_current_for_selection(&m, 8..12),
            Some(0),
            "结束落在匹配内 → 相交"
        );
        assert_eq!(find_current_for_selection(&m, 28..33), Some(2), "相交末匹配");
        assert_eq!(find_current_for_selection(&m, 36..40), None, "选区在末尾之后");
        assert_eq!(find_current_for_selection(&[], 0..5), None, "空匹配表");
    }

    #[test]
    fn move_after_cases() {
        let m = [10..15, 20..25, 30..35];
        assert_eq!(move_after(&m, 0, false), Some(0), "匹配前 → 首个");
        assert_eq!(move_after(&m, 10, false), Some(0), "恰在匹配首 start>=anchor");
        assert_eq!(
            move_after(&m, 12, false),
            Some(1),
            "匹配内部 → 下一匹配（非相交）"
        );
        assert_eq!(move_after(&m, 15, false), Some(1), "匹配尾 → 下一匹配");
        assert_eq!(move_after(&m, 20, false), Some(1));
        assert_eq!(move_after(&m, 25, false), Some(2));
        assert_eq!(move_after(&m, 30, false), Some(2));
        assert_eq!(move_after(&m, 31, false), None, "末匹配内部无后续且 wrap=false");
        assert_eq!(move_after(&m, 35, false), None, "末尾之后无后续");
        assert_eq!(move_after(&m, 31, true), Some(0), "末匹配内部 wrap=true → 回绕 0");
        assert_eq!(move_after(&m, 99, true), Some(0), "末尾之后 wrap → 0");
        assert_eq!(move_after(&[], 0, false), None, "空表");
        assert_eq!(move_after(&[], 0, true), None, "空表即使 wrap 也 None");
    }

    #[test]
    fn prev_before_cases() {
        let m = [10..15, 20..25, 30..35];
        assert_eq!(prev_before(&m, 0), None, "开头前无匹配");
        assert_eq!(prev_before(&m, 10), None, "匹配首前无 end<=anchor");
        assert_eq!(prev_before(&m, 12), None, "匹配内部 → 再前一个（无）");
        assert_eq!(prev_before(&m, 15), Some(0), "恰在匹配尾 end<=anchor");
        assert_eq!(prev_before(&m, 16), Some(0), "匹配后间隙");
        assert_eq!(
            prev_before(&m, 20),
            Some(0),
            "下一匹配首（自身未结束）→ 前一个"
        );
        assert_eq!(prev_before(&m, 22), Some(0), "第二匹配内部 → 前一个");
        assert_eq!(prev_before(&m, 25), Some(1), "第二匹配尾");
        assert_eq!(prev_before(&m, 30), Some(1));
        assert_eq!(prev_before(&m, 33), Some(1));
        assert_eq!(prev_before(&m, 35), Some(2));
        assert_eq!(prev_before(&m, 999), Some(2), "末尾之后 → 最后一个");
        assert_eq!(prev_before(&[], 10), None, "空表");
    }

    #[test]
    fn map_offset_through_replacements_cases() {
        // 无替换：恒等。
        assert_eq!(map_offset_through_replacements(&[], 0), 0);
        assert_eq!(map_offset_through_replacements(&[], 37), 37);

        // 单个变短：旧 10..15 → 新长 2（delta -3）。
        let short = [(10..15, 2usize)];
        assert_eq!(map_offset_through_replacements(&short, 9), 9, "替换前不变");
        assert_eq!(map_offset_through_replacements(&short, 10), 10, "区间首 rel=0");
        assert_eq!(map_offset_through_replacements(&short, 12), 12, "区间内 rel=2");
        assert_eq!(
            map_offset_through_replacements(&short, 14),
            12,
            "区间内 rel 夹到 new_len=2"
        );
        assert_eq!(
            map_offset_through_replacements(&short, 15),
            12,
            "尾 == end → 新区间尾"
        );
        assert_eq!(map_offset_through_replacements(&short, 20), 17, "替换后累加 delta");

        // 单个变长：旧 10..15 → 新长 8（delta +3）。
        let long = [(10..15, 8usize)];
        assert_eq!(map_offset_through_replacements(&long, 9), 9);
        assert_eq!(
            map_offset_through_replacements(&long, 12),
            12,
            "区间内相对位置保留"
        );
        assert_eq!(map_offset_through_replacements(&long, 14), 14);
        assert_eq!(map_offset_through_replacements(&long, 15), 18, "尾 == end → 10+8");
        assert_eq!(map_offset_through_replacements(&long, 20), 23, "之后 +3");

        // 空替换（删除）：旧 10..15 → 新长 0。
        let del = [(10..15, 0usize)];
        assert_eq!(map_offset_through_replacements(&del, 9), 9);
        assert_eq!(map_offset_through_replacements(&del, 10), 10);
        assert_eq!(map_offset_through_replacements(&del, 12), 10, "区间内夹到 0");
        assert_eq!(map_offset_through_replacements(&del, 14), 10);
        assert_eq!(map_offset_through_replacements(&del, 15), 10, "尾落删除点");
        assert_eq!(map_offset_through_replacements(&del, 20), 15, "之后 -5");

        // 多匹配（变短/变长/删除混合）：
        // 旧 10..15→2（delta -3）、20..25→4（delta -4）、30..31→0（delta -5）。
        let multi = [(10..15, 2usize), (20..25, 4usize), (30..31, 0usize)];
        assert_eq!(map_offset_through_replacements(&multi, 5), 5);
        assert_eq!(map_offset_through_replacements(&multi, 10), 10);
        assert_eq!(map_offset_through_replacements(&multi, 13), 12, "首匹配内夹到 2");
        assert_eq!(map_offset_through_replacements(&multi, 15), 12, "首匹配尾");
        assert_eq!(map_offset_through_replacements(&multi, 17), 14, "两匹配之间 -3");
        assert_eq!(map_offset_through_replacements(&multi, 20), 17, "第二匹配首（-3）");
        assert_eq!(map_offset_through_replacements(&multi, 22), 19, "第二匹配内 rel=2");
        assert_eq!(
            map_offset_through_replacements(&multi, 25),
            21,
            "第二匹配尾（累计 -4）"
        );
        assert_eq!(map_offset_through_replacements(&multi, 27), 23, "第二三之间 -4");
        assert_eq!(map_offset_through_replacements(&multi, 30), 26, "第三匹配首（-4）");
        assert_eq!(
            map_offset_through_replacements(&multi, 31),
            26,
            "第三匹配尾（累计 -5，删除）"
        );
        assert_eq!(map_offset_through_replacements(&multi, 40), 35, "全部之后 -5");

        // 相邻匹配边界：旧 0..2→1、2..4→3（中间无间隙）。
        let adj = [(0..2, 1usize), (2..4, 3usize)];
        assert_eq!(map_offset_through_replacements(&adj, 0), 0);
        assert_eq!(map_offset_through_replacements(&adj, 1), 1);
        assert_eq!(
            map_offset_through_replacements(&adj, 2),
            1,
            "第一尾 == 第二首 → 新边界"
        );
        assert_eq!(
            map_offset_through_replacements(&adj, 3),
            2,
            "第二匹配内 rel=1（start 新坐标 1 → 2）"
        );
        assert_eq!(map_offset_through_replacements(&adj, 4), 4, "末尾 delta 归零");
    }
}
