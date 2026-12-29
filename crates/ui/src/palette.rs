//! 命令面板（P2-8，VSCode 标志性功能）：Ctrl+Shift+P 命令 / Ctrl+P 文件快选两用浮层。
//!
//! 居中的 Acrylic 浮层：顶部查询框（复用 [`InputState`] 的 IME/编辑/退格），下列过滤后的
//! 条目——命令模式列全部命令（带分类分组标签 + 快捷键提示），文件模式列已打开文件
//! 以及「打开文件…（系统对话框）」入口。↑↓ 选行、Enter 执行、Esc / 点击面板外关闭，
//! 并把焦点还给打开面板前的控件（与 [`super::menu::PopupMenu`] 同一套归还模式）。
//!
//! # 生命周期与性能
//! 面板是**独立实体**（`query` / `selected` / 模式 / 条目列表），由宿主 App 在每次打开时
//! `cx.new(...)` 创建、`Option` 持有；关闭（[`DismissEvent`]）后宿主清引用、实体随之释放。
//! 过滤在输入/条目变化时重算（条目侧小写键与渲染 SharedString 预计算一次，查询词每键
//! 规范化一次）；超过阈值（20 行；含默认 27 条命令）只物化可视带 + 上下缓冲行，带外用
//! 等高 spacer 撑住总滚动量程（小列表保持全量物化）；`with_spring` 打开淡入收敛即静止，
//! 关闭后不再有逐帧绘制。
//!
//! # 焦点与键盘
//! 打开时聚焦查询输入框（文本自然流入 [`InputState`] 的 `Input` 键上下文；其未处理的
//! ↑↓/Enter/Esc 原始按键沿元素树冒泡到本面板根的 `on_key_down` 处理）。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, App, AppContext, Bounds, ClickEvent, Context, CursorStyle,
    DismissEvent, ElementId, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, canvas, div, prelude::FluentBuilder as _, px,
};

use crate::ui::input::{Input, InputEvent, InputState};
use crate::ui::list_item_row::ListItemRow;
use crate::ui::motion::hover_spring;
use crate::ui::scroll_panel::ScrollPanelBuilder;
use crate::ui::float_card::{FloatCardBg, FloatCardPad, FloatCardRadius, FloatCardShadow};
use crate::ui::theme::Theme;

/// 行高（px）：对齐 [`ListItemRow`] 默认 `min_h(30)`（面板条目均为等高单行）。
const PALETTE_ROW_H: f32 = 30.0;
/// 行间距（px）：列表容器 `gap_y(px(1.))`。
const PALETTE_ROW_GAP: f32 = 1.0;
/// 行节距（px）：行高 + 行间距（虚拟化 spacer 与键盘滚动共用）。
const PALETTE_ROW_PITCH: f32 = PALETTE_ROW_H + PALETTE_ROW_GAP;
/// 超过此总行数才启用虚拟化：命令模式默认 27 行（约 13-15 行可视）超过阈值，
/// 只物化可视带 ± 缓冲，避免全量物化 27 行每行 ~0.85ms 的行成本。
const PALETTE_VIRTUALIZE_MIN: usize = 20;
/// 可视带外上下各缓冲的行数（提前物化，滚动不闪烁；27 行面板物化 ~17 行）。
const PALETTE_BAND_BUFFER: usize = 4;
/// 列表滚动容器上下 padding（`ScrollPanelBuilder::container_style` 的 `p(px(4.))`）。
const PALETTE_LIST_PAD: f32 = 4.0;
/// 首帧容器尚未布局（视口高 0）时的视口估计。
const PALETTE_FALLBACK_VIEWPORT_H: f32 = 400.0;

/// 条目预计算缓存（与 `items` 按下标对齐）：小写过滤键 + 渲染用 `SharedString`。
/// 行渲染只做廉价 clone，不再每帧 `to_lowercase`/`String` 重分配。
struct PaletteRowCache {
    label: SharedString,
    detail: SharedString,
    shortcut: SharedString,
    label_lower: String,
    detail_lower: String,
}

fn build_row_cache(items: &[PaletteItem]) -> Vec<PaletteRowCache> {
    items
        .iter()
        .map(|it| PaletteRowCache {
            label: SharedString::new(it.label.as_str()),
            detail: SharedString::new(it.detail.as_str()),
            shortcut: SharedString::new(it.shortcut.as_str()),
            label_lower: it.label.to_lowercase(),
            detail_lower: it.detail.to_lowercase(),
        })
        .collect()
}

/// 查询词规范化（trim + 小写）：语义与旧 `fuzzy_score` 内部逐字一致，每键只算一次。
fn normalize_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// 虚拟化可视带切分纯计算：返回 `(start, end, top_spacer_h, bottom_spacer_h)`。
///
/// 总行数 ≤ `min` 时全量物化 `(0, total)`、spacer 为 0；大列表按 `pitch` 节距取
/// 可视带 ± `buffer`。总高口径：`total × pitch - gap + 2×pad`，与全量 `gap_y(1)`
/// 布局逐像素一致（`top_h = start×pitch`；`bottom_h` 扣掉末行不存在的尾随 gap）。
fn virtualized_band(
    total: usize,
    offset: f32,
    viewport_h: f32,
    min: usize,
    buffer: usize,
) -> (usize, usize, f32, f32) {
    let (start, end) = if total <= min {
        (0usize, total)
    } else {
        let vh = if viewport_h > 0.0 {
            viewport_h
        } else {
            PALETTE_FALLBACK_VIEWPORT_H
        };
        let offset = offset.max(0.0);
        let first = (offset / PALETTE_ROW_PITCH) as usize;
        let last = ((offset + vh) / PALETTE_ROW_PITCH) as usize + 1;
        let end = (last + buffer).min(total);
        let start = first.saturating_sub(buffer).min(end);
        (start, end)
    };
    let top_h = start as f32 * PALETTE_ROW_PITCH;
    let bottom_h = if end < total {
        (total - end) as f32 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP
    } else {
        0.0
    };
    (start, end, top_h, bottom_h)
}

/// 面板模式（创建时定死；Ctrl+Shift+P / Ctrl+P 各自新建一个面板实体）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteMode {
    /// 命令模式（Ctrl+Shift+P）：全部命令。
    Commands,
    /// 文件模式（Ctrl+P）：已打开文件快选 + 工作区模糊检索。
    Files,
}

/// 条目执行器：确认时（Enter / 点击）运行，与 `PopupMenuItem` 的处理器同型。
type PaletteRunner = Rc<dyn Fn(&mut Window, &mut App)>;

/// 面板条目：左主文案（命令名 / 文件名）+ 右次要文案（分类 / 路径）+ 快捷键提示。
pub struct PaletteItem {
    /// 主文案（命令名 / 文件名），参与过滤。
    pub label: String,
    /// 次要文案：命令模式 = 分类分组标签；文件模式 = 路径提示。
    pub detail: String,
    /// 右侧快捷键提示（空串不显示）。
    pub shortcut: String,
    /// 确认时执行（Enter / 点击）。
    pub run: PaletteRunner,
}

impl PaletteItem {
    /// 便捷构造（宿主组装命令 / 文件条目用）。
    pub fn new(
        label: impl Into<String>,
        detail: impl Into<String>,
        shortcut: impl Into<String>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            shortcut: shortcut.into(),
            run: Rc::new(run),
        }
    }
}

/// 文件模式空态文案（「扫描中」区分于「无匹配」，不误报）。
fn files_empty_text(scanning: bool, items_empty: bool) -> &'static str {
    if scanning {
        "正在扫描工作区…"
    } else if items_empty {
        "尚未打开任何文件"
    } else {
        "无匹配文件"
    }
}

/// 过滤得分（预小写变体）：`q` 已 `trim().to_lowercase()`、`l` 已 `to_lowercase()`；
/// 语义与原 `fuzzy_score` 逐值一致（调用方在条目/查询侧各只做一次小写化）。
/// 越大越靠前；`None` = 不匹配。
///
/// 大小写不敏感子串/前缀 + 简单模糊（匹配字符按顺序跨间隔出现的子序列）：
/// 前缀命中 > 子串命中 > 乱序子序列；得分相同时保持原顺序（调用方稳定排序）。
fn fuzzy_score_normalized(q: &str, l: &str) -> Option<u32> {
    if q.is_empty() {
        return Some(0);
    }
    if l.starts_with(q) {
        // 前缀命中：越贴近查询越靠前（弱化长标签）。
        return Some(1000 + (l.len() as u32).saturating_sub(q.len() as u32));
    }
    if let Some(pos) = l.find(q) {
        // 子串命中：命中的位置越靠前越好。
        return Some(500 + (l.len() as u32).saturating_sub((pos + q.len()) as u32));
    }
    // 简单模糊：查询字符按顺序在标签中出现（允许间隔），间隔越小得分越高。
    let mut qi = q.chars().peekable();
    let mut score: u32 = 200;
    let mut complete = false;
    for ch in l.chars() {
        if qi.peek() == Some(&ch) {
            qi.next();
            score += 4;
            if qi.peek().is_none() {
                complete = true;
                break;
            }
        } else if score > 0 {
            // 间隔惩罚：已用 `score > 0` 门控，饱和减与「不减到负」等价（clippy 建议写法）。
            score = score.saturating_sub(1);
        }
    }
    if complete {
        Some(score)
    } else {
        None
    }
}

/// 列表内容盒 bounds 记录（prepaint 每帧写入窗口坐标，含滚动偏移）：容器级命中用。
/// bounds 变化（滚轮滚动 / resize / 布局重排）时经 `window.defer` 延后到本拍 effect
/// 末尾重算静止指针下的行（render 期不能重入实体，defer 后 weak.update + 真变化才 notify）；
/// bounds 稳定时不调度/不刷帧。
fn palette_list_bounds_canvas(
    cell: Rc<Cell<Bounds<Pixels>>>,
    viewport_cell: Rc<Cell<Bounds<Pixels>>>,
    scroll_handle: ScrollHandle,
    weak: WeakEntity<CommandPalette>,
) -> AnyElement {
    canvas(
        move |b, window, app| {
            let prev = cell.get();
            cell.set(b);
            let viewport = scroll_handle.bounds();
            let prev_viewport = viewport_cell.get();
            viewport_cell.set(viewport);
            if prev.origin != b.origin
                || prev.size != b.size
                || prev_viewport.origin != viewport.origin
                || prev_viewport.size != viewport.size
            {
                let weak = weak.clone();
                window.defer(app, move |_window, cx| {
                    let Some(this) = weak.upgrade() else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| this.sync_hover_with_pointer(cx));
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// 容器级命中映射：窗口坐标 → 行号（无命中 / 落在 1px 行间距 / 行越界 → None）。
fn palette_row_at(bounds: &Bounds<Pixels>, position: gpui::Point<Pixels>, total: usize) -> Option<usize> {
    if total == 0 || !bounds.contains(&position) {
        return None;
    }
    let local_y = (position.y - bounds.origin.y).as_f32();
    if local_y < 0.0 {
        return None;
    }
    let row = (local_y / PALETTE_ROW_PITCH).floor() as usize;
    if row >= total {
        return None;
    }
    let within = local_y - row as f32 * PALETTE_ROW_PITCH;
    (within < PALETTE_ROW_H).then_some(row)
}

/// 点击事件坐标（鼠标按下点、抬起点）；键盘/无坐标事件返回 None。
fn palette_click_positions(
    event: &ClickEvent,
) -> Option<(gpui::Point<Pixels>, gpui::Point<Pixels>)> {
    match event {
        ClickEvent::Mouse(mouse) => Some((mouse.down.position, mouse.up.position)),
        ClickEvent::Touch(touch) => Some((touch.position, touch.position)),
        ClickEvent::Keyboard(_) => None,
    }
}

/// 过滤得分（原入口，保留给单测/外部语义参照）：内部做查询与标签小写化。
fn fuzzy_score(query: &str, label: &str) -> Option<u32> {
    fuzzy_score_normalized(&normalize_query(query), &label.to_lowercase())
}

/// 居中的命令面板视图（独立实体，宿主持有 `Option<Entity<Self>>`）。
pub struct CommandPalette {
    mode: PaletteMode,
    /// 顶部查询输入框（IME/退格/光标由 [`InputState`] 自理，自身不做文本处理）。
    input: Entity<InputState>,
    /// 输入变化 → 重算过滤 + 复位选中。
    _input_sub: gpui::Subscription,
    /// 全部候选条目（宿主打开时快照；文件模式含顶部「打开文件…」固定入口。
    /// 命令模式全部命令；均带执行回调）。
    items: Vec<PaletteItem>,
    /// 最近一次过滤词（输入框文本镜像，供订阅回调无 `&App` 时快速重算）。
    query: String,
    /// 规范化查询词（trim + 小写；仅 query 变化时更新）。
    query_norm: String,
    /// 与 `items` 对齐的预计算行缓存（小写键 + 渲染 SharedString）。
    row_cache: Vec<PaletteRowCache>,
    /// 过滤打分临时缓冲（重算复用容量，避免每次输入重新分配）。
    scored_scratch: Vec<(u32, usize)>,
    /// 过滤后可见条目在 `items` 内的下标（高分在前、稳定有序）。
    filtered: Vec<usize>,
    /// 选中行的（`filtered` 内）下标。
    selected: Option<usize>,
    /// 上一选中行（仅它保留 target=0 弹簧做淡出；其余非选中被动行不挂弹簧）。
    prev_selected: Option<usize>,
    /// 容器级 hover 记录的上次悬停行（复刻原每行 on_hover(true/false) 语义；过滤/条目
    /// 变化时清理）。
    hovered_row: Option<usize>,
    /// 最近一次落在列表内容盒内的鼠标窗口坐标（静止指针滚动/resize 后按新 bounds 重算
    /// 行号用；离开列表清 None）。
    last_mouse: Option<gpui::Point<Pixels>>,
    /// 列表内容盒窗口坐标（canvas prepaint 每帧写入，滚动偏移自然包含在内）。
    list_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 列表可视区域（滚动容器）窗口坐标快照：仅用于 bounds 变化检测（resize 高度
    /// 不改变内容盒几何，但会改变可视区，需要触发静止指针重算）。
    list_viewport_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 行缓存 + 过滤重建计数（new/set_items/query Change 增；hover/滚动/键盘/动画帧不增）。
    cache_builds: u64,
    /// 打开面板前的焦点句柄（关闭时归还）。
    previous_focus: Option<FocusHandle>,
    focus_handle: FocusHandle,
    /// 列表滚动句柄：`#command-palette-scroll`（`overflow_y_scroll` + `track_scroll`）
    /// 跟踪它，右侧 `Scrollbar::vertical` 自绘跟随（宿主原生滚动条在此 GPUI 不绘制）。
    scroll_handle: ScrollHandle,
    /// 面板内提示行（查询框与列表之间的一条静默文本）：宿主注入的说明（如文件模式
    /// 未打开文件夹时「请先打开文件夹…」）。空 = 不渲染。命令模式恒为空。
    notice: String,
    /// 后台检索是否仍在进行（文件模式 quick open 扫描中）：仅影响空态文案
    /// （「正在扫描文件夹…」区分于「无匹配文件」，不误报）。
    scanning: bool,
}

impl CommandPalette {
    /// 宿主创建：模式 + 候选条目 + 打开前的焦点句柄。创建即挂好输入框与订阅。
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        mode: PaletteMode,
        items: Vec<PaletteItem>,
        previous_focus: Option<FocusHandle>,
    ) -> Self {
        let placeholder = match mode {
            PaletteMode::Commands => "输入命令名以过滤…",
            PaletteMode::Files => "输入文件名以过滤已打开文件…",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let input_entity = input.clone();
        // 订阅输入框事件：Change → 重算过滤；Enter（组件统一上抛 Submit）→ 激活选中
        // 条目；Esc（上抛 Cancel）→ 关闭面板。up/down 列表导航仍留在面板根 `on_key_down`
        // 冒泡处理（只有 enter/escape 收敛给组件事件）。
        let weak_self = cx.weak_entity();
        let _input_sub = window.subscribe(&input, cx, move |_, ev: &InputEvent, window, cx| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            this.update(cx, |this, cx| match ev {
                InputEvent::Change => {
                    this.query = input_entity.read(cx).value().to_string();
                    this.query_norm = normalize_query(&this.query);
                    this.recompute_filter();
                    this.cache_builds += 1;
                    this.set_selected((!this.filtered.is_empty()).then_some(0));
                    // 过滤重建后旧索引全部失效：同步清淡出槽与静止指针，避免残留多挂弹簧。
                    this.prev_selected = None;
                    this.hovered_row = None;
                    this.last_mouse = None;
                    this.reset_scroll();
                    cx.notify();
                }
                InputEvent::Submit { .. } => {
                    // 与旧「面板根 on_key_down 的 enter 分支」同语义：有选中才激活执行。
                    if this.selected.is_some() {
                        this.activate(window, cx);
                    }
                }
                InputEvent::Cancel => this.dismiss(window, cx),
            });
        });
        let count = items.len();
        let row_cache = build_row_cache(&items);
        Self {
            mode,
            input,
            _input_sub,
            query: String::new(),
            query_norm: String::new(),
            row_cache,
            scored_scratch: Vec::new(),
            filtered: (0..count).collect(),
            selected: (!items.is_empty()).then_some(0),
            prev_selected: None,
            hovered_row: None,
            last_mouse: None,
            list_bounds: Rc::new(Cell::new(Bounds::default())),
            list_viewport_bounds: Rc::new(Cell::new(Bounds::default())),
            cache_builds: 1,
            items,
            previous_focus,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            notice: String::new(),
            scanning: false,
        }
    }

    /// 单条目模式过滤得分（读预计算缓存）：命令 / 文件按 label；文件模式按
    /// 「basename（label）权重高于路径（detail）」——basename 命中得分翻倍优先，
    /// 只命中路径（子串/子序列）也能进候选但权重减半，二者都未命中才剔除。
    fn item_score(mode: PaletteMode, query_norm: &str, cache: &PaletteRowCache) -> Option<u32> {
        if mode == PaletteMode::Files {
            let base = fuzzy_score_normalized(query_norm, &cache.label_lower);
            let path = fuzzy_score_normalized(query_norm, &cache.detail_lower);
            return match (base, path) {
                (Some(b), Some(p)) => Some(b.saturating_mul(2).saturating_add(p / 2)),
                (Some(b), None) => Some(b.saturating_mul(2)),
                (None, Some(p)) => Some(p),
                (None, None) => None,
            };
        }
        fuzzy_score_normalized(query_norm, &cache.label_lower)
    }

    /// 重算过滤：对全部条目打分、稳定降序，得出可见序（仅在 query/items 变化时调用；
    /// 复用 `scored_scratch`/`filtered` 容量，不逐键重新分配 Vec）。
    fn recompute_filter(&mut self) {
        let mode = self.mode;
        let query_norm = &self.query_norm;
        let row_cache = &self.row_cache;
        let scored = &mut self.scored_scratch;
        scored.clear();
        for (i, cache) in row_cache.iter().enumerate() {
            if let Some(score) = Self::item_score(mode, query_norm, cache) {
                scored.push((score, i));
            }
        }
        // `sort_by_key` 与 `sort_by` 同为稳定排序：同分保持原顺序。
        scored.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
        let filtered = &mut self.filtered;
        filtered.clear();
        filtered.extend(scored.iter().map(|&(_, i)| i));
    }

    /// 滚动偏移复位到顶部（过滤词 / 条目集合变化、选中复位首项时用，防旧偏移越界）。
    fn reset_scroll(&self) {
        let offset = self.scroll_handle.offset();
        self.scroll_handle.set_offset(gpui::point(offset.x, px(0.)));
    }

    /// 键盘导航后确保选中行在可视区内（虚拟化后带外行未物化，必须同步滚动）。
    fn ensure_selected_visible(&self) {
        let Some(sel) = self.selected else {
            return;
        };
        let total = self.filtered.len();
        if sel >= total {
            return;
        }
        let bounds = self.scroll_handle.bounds();
        let viewport_h = bounds.size.height.as_f32();
        let viewport_h = if viewport_h > 0.0 {
            viewport_h
        } else {
            PALETTE_FALLBACK_VIEWPORT_H
        };
        let content_h = total as f32 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP + 2.0 * PALETTE_LIST_PAD;
        let max_off = (content_h - viewport_h).max(0.0);
        if max_off <= 0.0 {
            return;
        }
        let current = (-self.scroll_handle.offset().y.as_f32()).clamp(0.0, max_off);
        let row_top = PALETTE_LIST_PAD + sel as f32 * PALETTE_ROW_PITCH;
        let row_bottom = row_top + PALETTE_ROW_H;
        let target = if row_top < current {
            // 向上：让行顶回到列表顶部 padding 位置（sel=0 时为 0，不裁掉上 padding）。
            row_top - PALETTE_LIST_PAD
        } else if row_bottom > current + viewport_h {
            // 向下：让行底停在视口底 padding 之内（末行恰好落到 max_offset）。
            row_bottom + PALETTE_LIST_PAD - viewport_h
        } else {
            current
        }
        .clamp(0.0, max_off);
        if (target - current).abs() > 0.01 {
            let offset = self.scroll_handle.offset();
            self.scroll_handle
                .set_offset(gpui::point(offset.x, px(-target)));
        }
    }

    /// 统一选中态写入（唯一入口）：selected 变化时把旧值记入 `prev_selected`（旧行保留
    /// target=0 弹簧淡出）；selected 清 None 时 prev=old。禁止散点直写 `self.selected`。
    fn set_selected(&mut self, next: Option<usize>) {
        let old = self.selected;
        if old != next {
            self.prev_selected = old;
            self.selected = next;
        }
    }

    /// 选中行移动（±1，环绕）；过滤为空则无选中；选中带外时自动滚入可视区。
    /// 键盘导航后清 `last_mouse`：静止指针不得在随后的自动滚动/resize 中抢回键盘选中，
    /// 直到鼠标再次移动才恢复 hover 跟随。
    fn select_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.last_mouse = None;
        let n = self.filtered.len();
        if n == 0 {
            self.set_selected(None);
            return;
        }
        let next = match self.selected {
            Some(ix) => (ix as isize + delta).rem_euclid(n as isize) as usize,
            None if delta > 0 => 0,
            None => n - 1,
        };
        self.set_selected(Some(next));
        self.ensure_selected_visible();
        cx.notify();
    }

    /// 执行当前选中的条目并关闭面板。
    ///
    /// 处理器若已把焦点带离面板（打开文件/新建聚焦新编辑区），不再归还旧焦点；
    /// 否则（命令未动焦点，如跟随系统主题）把焦点还给打开面板前的控件。
    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.selected else {
            return;
        };
        let Some(&idx) = self.filtered.get(sel) else {
            return;
        };
        let runner = self.items[idx].run.clone();
        cx.stop_propagation();
        runner(window, cx);
        let focus_left = self.focus_left(window, cx);
        self.set_selected(None);
        cx.emit(DismissEvent);
        if !focus_left
            && let Some(handle) = self.previous_focus.take()
        {
            window.focus(&handle, cx);
        }
    }

    /// Esc / 点击面板外：关闭并把焦点还给此前控件。宿主 toggle 关闭也走此路径。
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus_left = self.focus_left(window, cx);
        self.set_selected(None);
        cx.stop_propagation();
        window.prevent_default();
        cx.emit(DismissEvent);
        if !focus_left
            && let Some(handle) = self.previous_focus.take()
        {
            window.focus(&handle, cx);
        }
    }

    /// 焦点是否已离开面板（面板根或查询输入框之外）。
    fn focus_left(&self, window: &Window, cx: &App) -> bool {
        let Some(f) = window.focused(cx) else {
            return false;
        };
        !(f == self.focus_handle || f == self.input.read(cx).focus_handle(cx))
    }

    fn on_key_down(&mut self, e: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // 只保留**列表导航**（up/down 必须冒泡到面板根处理）；Enter/Esc 已由输入框
        // 统一收敛为 `InputEvent::Submit/Cancel` 事件上抛（订阅处理，见 `new`）。
        match e.keystroke.key.as_ref() {
            "up" => {
                cx.stop_propagation();
                self.select_step(-1, cx);
            }
            "down" => {
                cx.stop_propagation();
                self.select_step(1, cx);
            }
            _ => {}
        }
    }

    fn on_mouse_down_out(
        &mut self,
        _e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
    }

    /// 应用「悬停行变化」语义（鼠标移动与静止指针布局重算共用）：进入行 →
    /// selected=Some(row)；离开到非行/越界 → 若 selected 就是旧 hover 行则清 None；
    /// 键盘改选的其它行不被误清；仅 selected 真变化才 notify（进入已选中行不刷帧）。
    fn apply_hover_row(&mut self, new_row: Option<usize>, cx: &mut Context<Self>) {
        if new_row == self.hovered_row {
            return;
        }
        let old = self.hovered_row;
        self.hovered_row = new_row;
        let mut changed = false;
        match new_row {
            Some(row) => {
                let before = self.selected;
                self.set_selected(Some(row));
                changed = self.selected != before;
            }
            None => {
                if old.is_some() && self.selected == old {
                    self.set_selected(None);
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// 容器级鼠标移动：按内容盒坐标映射行号；记录静止指针坐标供滚动/resize 后重算。
    fn hover_row_at(
        &mut self,
        bounds: &Bounds<Pixels>,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse = Some(position);
        let new_row = palette_row_at(bounds, position, self.filtered.len());
        self.apply_hover_row(new_row, cx);
    }

    /// 静止指针布局重算：滚轮滚动 / resize / 重排导致 bounds 变化后，按最新内容盒
    /// 坐标重新映射指针下悬停行并走同一 enter/leave 语义（defer 调用，不重入 draw）。
    fn sync_hover_with_pointer(&mut self, cx: &mut Context<Self>) {
        let Some(position) = self.last_mouse else {
            return;
        };
        let viewport = self.scroll_handle.bounds();
        if viewport.size.width.as_f32() <= 0.0 || viewport.size.height.as_f32() <= 0.0 {
            return;
        }
        let new_row = if viewport.contains(&position) {
            let bounds = self.list_bounds.get();
            palette_row_at(&bounds, position, self.filtered.len())
        } else {
            // resize 缩小面板后指针落到可视列表区外：等同移出列表清 hover/selected。
            None
        };
        self.apply_hover_row(new_row, cx);
    }

    /// 鼠标离开列表容器：与原行 on_hover(false) 一致清 hover 记录与静止指针并按需清 selected。
    fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.last_mouse = None;
        let Some(old) = self.hovered_row.take() else {
            return;
        };
        if self.selected == Some(old) {
            self.set_selected(None);
            cx.notify();
        }
    }

    /// 容器级点击：按下与抬起落在同一行才激活（对齐原每行 on_click 需同一行命中语义），
    /// 先置 selected 再走原 activate 逻辑（关闭面板 / 执行条目 / 归还焦点）。
    fn click_row_at(
        &mut self,
        bounds: &Bounds<Pixels>,
        down: gpui::Point<Pixels>,
        up: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total = self.filtered.len();
        let down_row = palette_row_at(bounds, down, total);
        let up_row = palette_row_at(bounds, up, total);
        let (Some(a), Some(b)) = (down_row, up_row) else {
            return;
        };
        if a != b {
            return;
        }
        self.set_selected(Some(a));
        self.activate(window, cx);
    }

    /// 查询输入框的焦点句柄（宿主打开时聚焦它）。
    pub fn input_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    /// 查询输入框实体（测试驱动过滤用：`set_value` 发 `Change` → 本面板重算）。
    #[allow(dead_code)] // 测试驱动入口（app::tests 用）
    pub fn input_entity(&self) -> Entity<InputState> {
        self.input.clone()
    }

    /// 整体替换候选条目（文件模式 quick open 后台扫描完成后由宿主刷新用）：
    /// 保留当前查询重算过滤并复位选中；同时清除「扫描中」标记。
    pub fn set_items(&mut self, items: Vec<PaletteItem>) {
        self.row_cache = build_row_cache(&items);
        self.items = items;
        self.scanning = false;
        self.recompute_filter();
        self.cache_builds += 1;
        self.set_selected((!self.filtered.is_empty()).then_some(0));
        // 重建行缓存后旧索引全部失效：同步清淡出槽 / hover / 静止指针。
        self.prev_selected = None;
        self.hovered_row = None;
        self.last_mouse = None;
        self.reset_scroll();
    }

    /// 注入面板提示行文案（未打开文件夹的 quick open 引导）。空 = 不渲染。
    pub fn set_notice(&mut self, notice: impl Into<String>) {
        self.notice = notice.into();
    }

    /// 标记后台检索是否仍在进行（仅影响空态文案，不参与过滤）。
    pub fn set_scanning(&mut self, scanning: bool) {
        self.scanning = scanning;
    }

    // -- 测试可见性 --

    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn mode(&self) -> PaletteMode {
        self.mode
    }

    /// 列表滚动句柄（app::tests 断言「列表溢出可在容器内滚动」用，读 `max_offset()`）。
    #[allow(dead_code)] // 测试驱动入口（app::tests 用）
    pub fn scroll_handle(&self) -> ScrollHandle {
        self.scroll_handle.clone()
    }

    /// 当前查询词。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 可见条目数（过滤后）。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn visible_len(&self) -> usize {
        self.filtered.len()
    }

    /// 选中行的（可见列表内）下标。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// 上一选中行（测试断言 prev_selected 更新 / 淡出槽正确）。
    #[allow(dead_code)] // 测试断言用
    pub fn prev_selected(&self) -> Option<usize> {
        self.prev_selected
    }

    /// 行缓存/过滤重建计数（测试断言 hover/滚动/键盘/动画帧不重建）。
    #[allow(dead_code)] // 测试断言用（shell tests）
    pub fn cache_builds(&self) -> u64 {
        self.cache_builds
    }

    /// 可见行 `row` 的主文案（测试断言过滤结果用）。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn visible_label(&self, row: usize) -> Option<&str> {
        self.filtered
            .get(row)
            .and_then(|&i| self.items.get(i))
            .map(|it| it.label.as_str())
    }

    /// 可见行 `row` 的次要文案（测试断言路径/分类结果用）。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn visible_detail(&self, row: usize) -> Option<&str> {
        self.filtered
            .get(row)
            .and_then(|&i| self.items.get(i))
            .map(|it| it.detail.as_str())
    }

    /// 提示行是否已注入（测试断言「未打开文件夹的引导」用）。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn notice(&self) -> &str {
        &self.notice
    }

    /// 后台检索是否仍在进行（测试断言「扫描中 ≠ 无匹配」用）。
    #[allow(dead_code)] // 测试断言用（app::tests）
    pub fn scanning(&self) -> bool {
        self.scanning
    }
}

impl EventEmitter<DismissEvent> for CommandPalette {}
impl Focusable for CommandPalette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let (colors, is_dark) = (theme.colors, theme.is_dark());
        let fg: Hsla = colors.fg.into();
        let fg_muted: Hsla = colors.fg_muted.into();
        // P1-2：取**合并后** Theme 的 chrome（不再从 `for_mode` base 现取）；选中高亮与
        // 快捷键三级文字（`text_tertiary`）都随合并主题。
        let chrome = theme.chrome;
        let selected_bg: Hsla = chrome.menu_highlight.into();

        // 面板高度 = 窗口 2/3：列表项多时不再撑出屏幕底部（超出部分列表区滚动）。
        let panel_h = window.bounds().size.height.as_f32() * (2.0 / 3.0);
        // 列表滚动句柄（跨帧稳定）：`#command-palette-scroll` 跟踪它，右侧
        // `Scrollbar::vertical` 自绘跟随（宿主在此 GPUI 不绘制可见滚动条）。
        let scroll_handle = self.scroll_handle.clone();

        // 顶部查询框：聚焦时边框点亮为主题 focus_ring（聚焦边框色经 focus_border_color
        // 统一收敛，与侧栏搜索框同款 Fluent 视觉）。
        let handle = self.input.read(cx).focus_handle(cx);
        let input_border = crate::ui::focus_border_color(window, &handle, colors.border.into(), cx);
        let hint = match self.mode {
            PaletteMode::Commands => "命令面板",
            PaletteMode::Files => "打开文件",
        };
        let query_box = div()
            .id("command-palette-query")
            .debug_selector(|| "command-palette-query".into())
            .px_3()
            .py_2()
            .mx_3()
            .mt_2()
            .mb_1()
            .rounded_md()
            .border_1()
            .border_color(input_border)
            .child(Input::new(&self.input));

        // 列表虚拟化：仅大列表启动物化可视带 + 缓冲；总高用上下 spacer 撑住，
        // 与全量等高行（30px 行高 + 1px gap + 4px 上下 padding）逐像素一致。
        let total = self.filtered.len();
        let virtualized = total > PALETTE_VIRTUALIZE_MIN;
        let (start, end, top_h, bottom_h) = if total == 0 {
            (0, 0, 0.0, 0.0)
        } else {
            let raw_offset = (-scroll_handle.offset().y).max(px(0.)).as_f32();
            let viewport_h = scroll_handle.bounds().size.height.as_f32();
            let viewport_h = if viewport_h > 0.0 {
                viewport_h
            } else {
                PALETTE_FALLBACK_VIEWPORT_H
            };
            let content_h =
                total as f32 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP + 2.0 * PALETTE_LIST_PAD;
            let max_off = (content_h - viewport_h).max(0.0);
            let offset = raw_offset.min(max_off);
            let row_offset = (offset - PALETTE_LIST_PAD).max(0.0);
            virtualized_band(
                total,
                row_offset,
                viewport_h,
                PALETTE_VIRTUALIZE_MIN,
                PALETTE_BAND_BUFFER,
            )
        };

        // 列表行（Pattern 5.2：统一用 `ListItemRow` 行壳——选中断言/弹簧背景/debug_selector
        // 由行 id 派生；本面板列表改用**被动行 + 容器级命中**：行根无 id/cursor/hover/click
        // hitbox，每帧仅面板列表容器一套监听；hover/click 由容器坐标映射行号，语义与原
        // 每行上抛逐项等价）。`row_ix` 始终是 `filtered` 内的全局行号（虚拟化后保持弹簧键 /
        // 选中 / 激活 index 稳定，带外未物化行不会造成错位）。
        let mut rows: Vec<AnyElement> = Vec::with_capacity(end.saturating_sub(start));
        for row_ix in start..end {
            let item_ix = self.filtered[row_ix];
            let cache = &self.row_cache[item_ix];
            let is_selected = self.selected == Some(row_ix);
            let animated = is_selected || self.prev_selected == Some(row_ix);
            let row = ListItemRow::new(ElementId::named_usize("command-palette-item", row_ix))
                // 弹簧键用独立 NamedInteger（免每帧 format! 派生 `-bg` 字符串）；
                // 与根元素 id 分离、按全局行号跨帧稳定。
                .spring_id(ElementId::named_usize("command-palette-item-bg", row_ix))
                .passive()
                // 仅 selected / prev_selected 两行挂弹簧（淡入 / 淡出），其余行静态无动画。
                .animated(animated)
                // 直接子元素挂行根 flex（去掉 content 内层包裹 div）；首子元素保留
                // flex_1 + min_w(0) 约束，宽度/间距与旧内层包裹布局逐像素一致。
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .text_color(fg)
                        .child(cache.label.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(fg_muted)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(cache.detail.clone()),
                        )
                        .when(!cache.shortcut.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(chrome.text_tertiary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(cache.shortcut.clone()),
                            )
                        }),
                )
                .selected(is_selected)
                .accent(selected_bg)
                // 虚拟化：行后间距改行底 margin（替代逐行 lane wrapper；margin 不计入
                // 行 debug_bounds 高度，行高仍 30、节距 31、总高不变）。
                .bottom_margin(if virtualized && row_ix + 1 < total {
                    PALETTE_ROW_GAP
                } else {
                    0.0
                })
                .render_into(window, cx);
            rows.push(row);
        }

        // 空态提示（命令模式「无匹配命令」；文件模式按「扫描中 / 有无文件」区分文案）。
        let list_empty: Option<AnyElement> = if total == 0 {
            let msg = match self.mode {
                PaletteMode::Commands => "无匹配命令",
                PaletteMode::Files => files_empty_text(self.scanning, self.items.is_empty()),
            };
            Some(
                div()
                    .px_3()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(fg_muted)
                    .child(div().text_center().child(msg))
                    .into_any_element(),
            )
        } else {
            None
        };

        let panel = crate::ui::float_card(
            &colors,
            is_dark,
            FloatCardBg::Acrylic,
            FloatCardShadow::Double,
            FloatCardRadius::Lg,
            FloatCardPad::None,
        )
        .id("command-palette")
        .debug_selector(|| "command-palette".into())
        .track_focus(&self.focus_handle)
        .on_key_down(cx.listener(Self::on_key_down))
        .on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
        .flex()
        .flex_col()
        .w(px(600.))
        .h(px(panel_h))
        // 打开淡入（尊重 reduce_motion：`with_spring` 自动落端点不调度帧）。
        .with_spring(
                "command-palette-fade",
                hover_spring(1.0).from(0.0),
                |this, v| this.opacity(v),
            )
            .child(
                div()
                    .px_3()
                    .pt_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(11.)).text_color(fg_muted).child(hint)),
            )
            .child(query_box)
            // 提示行（如「请先打开文件夹（文件 → 打开文件夹）」）：查询框与列表之间一条
            // 静默说明（仅文件模式未打开文件夹时注入；空 = 不渲染）。
            .when(!self.notice.is_empty(), |d| {
                d.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(11.))
                        .text_color(fg_muted)
                        .child(self.notice.clone()),
                )
            })
            .child(
                ScrollPanelBuilder::new("command-palette-scroll", scroll_handle)
                    .wrap_id("command-palette-list")
                    .bar_id("command-palette-vscrollbar")
                    .container_style(|d| d.size_full().p(px(4.)))
                    .build({
                        let list = if virtualized {
                            // 大列表：无 gap 容器，块间间隙烤进行槽/spacer 高度（总高不变）。
                            let mut list = div().flex().flex_col();
                            if top_h > 0.0 {
                                list = list.child(div().h(px(top_h)));
                            }
                            list = list.children(rows);
                            if bottom_h > 0.0 {
                                list = list.child(div().h(px(bottom_h)));
                            }
                            list
                        } else {
                            div().flex().flex_col().gap_y(px(1.)).children(rows)
                        };
                        let list = list.when_some(list_empty, |d, e| d.child(e));
                        // 容器级命中（每面板一套监听，替代每行独立 hover/click/hitbox）：
                        // 内容盒绝对铺满 canvas 记录窗口坐标（含滚动偏移），hover/click 用
                        // 相对内容盒 origin 的 y 映射行号；滚动条覆盖层在其外层之上仍优先消费。
                        let weak_move = cx.weak_entity();
                        let weak_click = cx.weak_entity();
                        let weak_hover = cx.weak_entity();
                        let weak_canvas = cx.weak_entity();
                        let bounds_move = self.list_bounds.clone();
                        let bounds_click = self.list_bounds.clone();
                        let bounds_canvas = self.list_bounds.clone();
                        let viewport_canvas = self.list_viewport_bounds.clone();
                        let scroll_canvas = self.scroll_handle.clone();
                        list.id("command-palette-list-hit")
                            .relative()
                            .cursor(CursorStyle::PointingHand)
                            .on_mouse_move(move |ev: &MouseMoveEvent, _window, cx| {
                                let Some(this) = weak_move.upgrade() else {
                                    return;
                                };
                                let bounds = bounds_move.get();
                                let position = ev.position;
                                let _ = this.update(cx, |this, cx| {
                                    this.hover_row_at(&bounds, position, cx);
                                });
                            })
                            .on_click(move |ev: &ClickEvent, window, cx| {
                                let Some((down, up)) = palette_click_positions(ev) else {
                                    return;
                                };
                                let Some(this) = weak_click.upgrade() else {
                                    return;
                                };
                                let bounds = bounds_click.get();
                                let _ = this.update(cx, |this, cx| {
                                    this.click_row_at(&bounds, down, up, window, cx);
                                });
                            })
                            .on_hover(move |hovered, _window, cx| {
                                if *hovered {
                                    return;
                                }
                                let Some(this) = weak_hover.upgrade() else {
                                    return;
                                };
                                let _ = this.update(cx, |this, cx| this.clear_hover(cx));
                            })
                            .child(palette_list_bounds_canvas(
                                bounds_canvas,
                                viewport_canvas,
                                scroll_canvas,
                                weak_canvas,
                            ))
                    }),
            );

        // 合成层纪律（同通知/菜单）：整层 deferred 独立绘制 + 全窗包裹做水平居中，
        // 面板自身挂 on_mouse_down_out（点击面板外关闭，机制与 PopupMenu 一致）。
        //
        // 命中测试警示：
        // ① 全窗包裹必须是 absolute 的**非 flex** 容器。本 GPUI 版本下
        //   `absolute + flex(items_start/justify_center)` 作为 deferred 直子时，其子元素
        //   （面板/查询输入框/列表行）注册的 hitbox 位置失真，点击全穿透到下层编辑器
        //   （2026-10-09 最小结构复现：v0 失败、显式 left/top 定位成功）。
        // ② 全窗包裹要 `occlude()`（BlockMouse）——否则点击虽会命中面板元素，但仍会
        //   继续命中其下方编辑器的 hitbox，编辑器 on_mouse_down 随后把焦点抢回去
        //   （输入框 `on_mouse_down` 不 stop_propagation）。occlude 让 hit-test 停在
        //   本层，点击不再穿透到编辑器。
        let win_w = window.bounds().size.width.as_f32();
        crate::ui::overlay_centered(panel.into_any_element(), win_w, 600., 96., 210)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 模糊得分纯函数：前缀 > 子串 > 乱序子序列；大小写不敏感；不匹配剔除。
    #[test]
    fn fuzzy_score_rules() {
        // 前缀命中高于子串命中
        assert!(
            fuzzy_score("文件", "文件保存").unwrap() > fuzzy_score("文件", "保存文件").unwrap()
        );
        // 子串命中的位置越靠前得分越高
        assert!(
            fuzzy_score("保存", "保存文件").unwrap()
                > fuzzy_score("保存", "文件保存").unwrap()
        );
        // 子串命中高于乱序子序列（"打件" 在 "打开文件…" 中是跨间隔的子序列）
        assert!(
            fuzzy_score("文件", "打开文件…").unwrap() > fuzzy_score("打件", "打开文件…").unwrap()
        );
        assert!(fuzzy_score("打件", "打开文件…").is_some(), "有效子序列应命中");
        // 大小写不敏感（前缀 + 子串均不敏感）
        assert!(fuzzy_score("ctrl", "Ctrl+S").is_some());
        assert!(fuzzy_score("CTRL", "Ctrl+S Ctrl+O").is_some());
        // 不匹配 → None（子序列要求按标签字符顺序出现）
        assert_eq!(fuzzy_score("xyzabc", "打开文件"), None);
        assert_eq!(fuzzy_score("件打文开", "打开文件…"), None, "逆序字符不进子序列");
        // 空查询匹配全部（得分 0，保持原顺序）
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        let _ = fuzzy_score("", "");
    }

    /// 预小写变体与旧 `fuzzy_score` 逐值等价（过滤缓存不得改变排序/命中语义）。
    #[test]
    fn fuzzy_score_normalized_matches_reference() {
        let queries = ["", "  ", "文件", "保存", "打件", "ctrl", "CTRL", "CT", "xyzabc", "  file  "];
        let labels = [
            "文件保存",
            "保存文件",
            "打开文件…",
            "Ctrl+S",
            "Ctrl+S Ctrl+O",
            "file-0001.rs",
            "src/mod1/file_1.rs",
            "",
        ];
        for q in queries {
            for label in labels {
                assert_eq!(
                    fuzzy_score_normalized(&normalize_query(q), &label.to_lowercase()),
                    fuzzy_score(q, label),
                    "q={q:?} label={label:?}"
                );
            }
        }
    }

    /// 小列表全量物化：返回全部行、spacer 为 0；27 行默认命令列表超过阈值走虚拟化；
    /// 大列表可视带 + 缓冲行，spacer 与行槽之和还原「N×节距 − gap」总高口径。
    #[test]
    fn virtualized_band_geometry_and_total_height() {
        let min = PALETTE_VIRTUALIZE_MIN;
        let buffer = PALETTE_BAND_BUFFER;
        let (s, e, top, bottom) = virtualized_band(min, 0.0, 399.0, min, buffer);
        assert_eq!((s, e, top, bottom), (0, min, 0.0, 0.0), "阈值上限保持全量物化");

        // 阈值 +1：已启用虚拟化（物化行数受可视带+缓冲约束，非全量 min+1 行）。
        let (s, e, _, _) = virtualized_band(min + 1, 0.0, 399.0, min, buffer);
        assert!(s == 0 && e < min + 1, "阈值+1 应进入虚拟化分支：({s},{e})");

        // 默认命令面板 27 行（约 13 行可视）：只物化可视带 + 下缓冲，不再全量 27 行。
        let (s, e, top, bottom) = virtualized_band(27, 0.0, 399.0, min, buffer);
        assert!(s == 0 && e < 27, "27 行默认命令列表应虚拟化：({s},{e})");
        assert_eq!(top, 0.0);
        assert_eq!(bottom, (27 - e) as f32 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP);
        let lanes: f32 = (s..e)
            .map(|ix| {
                if ix + 1 == 27 {
                    PALETTE_ROW_H
                } else {
                    PALETTE_ROW_PITCH
                }
            })
            .sum();
        assert!(
            (lanes + bottom - (27.0 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP)).abs() < 0.01,
            "27 行虚拟化总高应与全量一致"
        );

        let total = 500usize;
        let viewport = 374.0f32;
        let offset = 0.0f32;
        let (s, e, top, bottom) = virtualized_band(total, offset, viewport, min, buffer);
        assert!(s <= e && e <= total);
        assert!(
            e - s <= 12 + 1 + 2 * buffer,
            "物化行数应 ≤ 可视行数+2×缓冲：{}",
            e - s
        );
        assert_eq!(top, s as f32 * PALETTE_ROW_PITCH);
        // 逐行槽高（末行仅行高）+ spacer = 全量等高总高。
        let lanes: f32 = (s..e)
            .map(|ix| {
                if ix + 1 == total {
                    PALETTE_ROW_H
                } else {
                    PALETTE_ROW_PITCH
                }
            })
            .sum();
        let inner = top + lanes + bottom;
        let expect_inner = total as f32 * PALETTE_ROW_PITCH - PALETTE_ROW_GAP;
        assert!(
            (inner - expect_inner).abs() < 0.01,
            "虚拟化总高应与全量一致：inner={inner} expect={expect_inner}"
        );

        // 滚动中段：带窗口落在可视范围内。
        let offset = 1000.0f32;
        let (s, e, top, bottom) = virtualized_band(total, offset, viewport, min, buffer);
        let first = (offset / PALETTE_ROW_PITCH) as usize;
        assert!(
            s <= first && s + buffer >= first,
            "start 应提前 ≤ buffer 行"
        );
        let lanes: f32 = (s..e)
            .map(|ix| {
                if ix + 1 == total {
                    PALETTE_ROW_H
                } else {
                    PALETTE_ROW_PITCH
                }
            })
            .sum();
        let inner = top + lanes + bottom;
        assert!((inner - expect_inner).abs() < 0.01);

        // 极端偏移（越界）钳制：start<=end<=total，不越界。
        let (s, e, _, _) = virtualized_band(total, 999_999.0, viewport, min, buffer);
        assert!(s <= e && e <= total);
    }

    /// 文件模式空态文案：扫描中 ≠ 无匹配，也不误报「尚未打开任何文件」。
    #[test]
    fn files_empty_text_distinguishes_scanning() {
        // 扫描中 → 一律显示「正在扫描…」（即使 items 空也不误报无匹配）。
        assert_eq!(files_empty_text(true, true), "正在扫描工作区…");
        assert_eq!(files_empty_text(true, false), "正在扫描工作区…");
        // 扫描完成且无任何文件 → 尚未打开任何文件。
        assert_eq!(files_empty_text(false, true), "尚未打开任何文件");
        // 扫描完成、有文件但过滤后无匹配 → 无匹配文件。
        assert_eq!(files_empty_text(false, false), "无匹配文件");
    }
}
