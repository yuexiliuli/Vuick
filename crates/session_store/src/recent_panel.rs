//! 「打开最近」居中大面板实体（2026-11-17 改版）：**顶部搜索框 + 全量两组分组列表**。
//! （面板内「清空最近记录」行已于 2026-11-17 移除，改由文件菜单 flyout「清空最近记录」
//! 承担；flyout 在 `crates/shell/src/app/menu.rs` 的 `recent_clear_item`。）
//! Ctrl+P 命令面板同款 Acrylic 居中大卡片（600px 宽、窗口 2/3 高、带滚动
//! 条与弹簧淡入），横居中出现于窗口中间。**默认模式即全量 [`RecentMode::All`]**：
//! 打开即显示全部历史 + 搜索框；搜索框按「名称 / 父路径」大小写不敏感子串即时过滤
//! （不重排、保持 MRU 序）；点击 / 回车打开；保留失效路径移除 + 状态栏提示、键盘 ↑↓
//! （搜索框聚焦时在候选间移动高亮，抄 `ui::palette::CommandPalette` 姿势）/
//! Enter / Esc、外点关闭。
//!
//! # Dormancy：Regions 四区域（≤10 + More / 返回 + Clear）已被「文件菜单『更多...』入口」取代
//! shell 文件菜单「打开最近…」现走 `ui::menu` 的 flyout 语义（悬停展开到右侧）；本面板
//! 是「打开最近…」flyout 新增「更多...」入口（另一批接线）打开的搜索大面板。旧四区域
//! 形态（[`RecentMode::Regions`] 分支 / More / 返回 / Clear 行逻辑）**保留源码 + 既有
//! 测试作 dormancy 回归（K24）**，不再作为可见形态；shell 的 `EditorApp::open_recent_panel`
//! 仍可直连打开面板实体。
//!
//! # 结构与隔离子 crate 的原因
//! 本组件是**独立实体**（`mode` / 选中 / 最近列表快照自持），由宿主
//! 经 `Option<Entity<Self>>` 持有：打开时宿主创建 + 聚焦 + 订阅 `DismissEvent`
//! （择项 / Esc / 点击外 → 宿主清引用、实体随之释放）。
//! 面板对宿主的调用收敛为最小接口 [`RecentPanelHost`]（弱引用 `WeakEntity<H>` 持有，
//! `H: RecentPanelHost`，shell 侧 `impl RecentPanelHost for EditorApp`），本模块不直接
//! 依赖任何 shell 类型——故可整体迁入独立 crate `session_store`。
//! 渲染外壳（Acrylic 卡 + 全窗 occlude 包裹 + 600px 宽 + 窗口 2/3 高 + 内部滚动 +
//! 键盘 ↑↓/Enter/Esc + `with_spring` 淡入）**复制**自 `ui::palette::CommandPalette::render`
//! ——不改核心组件、Ctrl+P 行为零影响；此处注释注明「壳与 CommandPalette 同源」。
//! 四区域内容（分割线分隔的区域行 / More / Clear / 返回）为 RecentPanel 自绘。
//!
//! # 模式切换
//! More / 返回 = 单实体 `mode` 字段切换 + `notify`，无 `PopupMenu::set_items` 舞蹈、
//! 不重开面板、焦点/订阅不变。
//!
//! # 反馈 1：文件菜单保持展开
//! 源菜单「打开最近…」项 `.keep_open()` → `PopupMenu` 点击后**不 dismiss**（DismissEvent
//! 不发），文件菜单保持展开；面板 `deferred` 全窗 occlude 盖在其上（不穿透）。面板
//! 关闭（择项 / Esc / 点击外）也不动文件菜单——文件菜单留到它自身下一次外部点击
//! 才收起（行为表照此写；无句柄不强行程序关菜单）。面板关闭时 `previous_focus`
//! 归还打开前的焦点（= 仍展开的文件菜单句柄）；动作已带走焦点（如打开文件聚焦
//! 新编辑器）则不归还，避免把新编辑器焦点抢回该死句柄（复用 CommandPalette 的
//! `focus_left` 语义，见 `close`）。

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnimationExt, App, AppContext, Bounds, ClickEvent, Context, CursorStyle, DismissEvent,
    ElementId, Entity, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    canvas, div, px,
};
use ui::ListItemRow;
use ui::float_card::{FloatCardBg, FloatCardPad, FloatCardRadius, FloatCardShadow};
use ui::icon::{Icon, IconName};
use ui::input::{Input, InputEvent, InputState};
use ui::motion::hover_spring;
use ui::scroll_panel::ScrollPanelBuilder;

/// 「打开最近」面板的宿主抽象：把面板对宿主的 5 个交互收敛为最小接口，使面板实体
/// （session_store）不依赖 shell 的具体宿主类型。shell 侧以 `impl RecentPanelHost for
/// EditorApp` 提供实现（方法转发到既有 `pub(super)` 同名方法，行为完全不变）。
///
/// 方法均带 `where Self: Sized`：对 `RecentPanel<H>` 的**泛型宿主**（`H = EditorApp`，
/// 必然 Sized）用法无任何限制；此约束只因实现需传入 `Context<Self>`（gpui 的
/// `Context<T>` 要求 `T: Sized`）并保持「方法即转发、不新增逻辑」的薄接线。
pub trait RecentPanelHost: 'static {
    /// 打开文件夹（`is_dir()` 命中 → 目录/文件树换根）。
    fn open_folder_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>)
    where
        Self: Sized;
    /// 移除失效（路径已不存在）的最近文件夹 + 落盘 + 状态栏提示。
    fn remove_recent_folder(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>)
    where
        Self: Sized;
    /// 打开文件（建 tab / 媒体重定向等中心入口）。
    fn open_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>)
    where
        Self: Sized;
    /// 移除失效（路径已不存在）的最近文件 + 落盘 + 状态栏提示。
    fn remove_recent_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>)
    where
        Self: Sized;
    /// 清空最近文件夹 / 文件两类列表并落盘 + notify（文件菜单 flyout「清空最近记录」项）。
    fn clear_recents(&mut self, cx: &mut Context<Self>)
    where
        Self: Sized;
}

/// 面板模式（More/返回 在同一实体上切换）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RecentMode {
    /// 四区域：文件夹区（≤10 行）→ 文件区（≤10 行）→ More → Clear，区域间分割线隔开。
    Regions,
    /// 完整列表：返回 → 全部文件夹（≤[`config::limits::RECENT_MAX`]）→ 全部文件。
    All,
}

/// 面板行（缓存于 [`RecentPanel::lines`]；仅 query / 模式 / 快照变化时重建，渲染只借用）。
enum Line {
    /// 区域间分割线（四区域以分割线隔开、不设文字区域头标识；不可导航）。
    Divider,
    /// 空区域「暂无」占位（不可导航）。
    Empty { text: &'static str },
    /// 文件夹 / 文件行（path/name 用 SharedString：每帧渲染廉价 clone，不重分配到 String）。
    Item { is_folder: bool, path: SharedString, name: SharedString },
    /// 分组头「最近文件夹」「最近文件」（含条数；标题缓存一次；不可导航）。
    Header { title: SharedString },
    /// 「More...」：切到完整列表模式（不关闭面板）。
    More,
    /// 「返回」：完整列表切回四区域（不关闭面板）。
    ///
    /// Dormancy：默认模式已为全量（`RecentMode::All`）且全量形态不再渲染返回行，
    /// 本变体保留源码（`activate_line` 的 More/返回 分支仍接好）作回归，不再被构造。
    #[allow(dead_code)]
    Back,
    /// 「Clear Recently Opened...」：清两类 + 落盘 + 关闭面板。
    ///
    /// Dormancy：全量（All）面板可见行已不含清空行（2026-11-17 用户要求：面板内
    /// 清空功能多余，已由文件菜单 flyout「清空最近记录」承担）；本变体仍被
    /// `build_regions_lines_cached`（dormancy 回归形态）引用，故保留源码与激活分支。
    Clear,
}

impl Line {
    /// 是否可导航（键盘 ↑↓ / 鼠标可选中、可执行）。
    fn is_navigable(&self) -> bool {
        matches!(self, Line::Item { .. } | Line::More | Line::Back | Line::Clear)
    }

    /// 行高（px）：All 模式 Header / Item / Empty 均 26（`ITEM_H`）；Regions（dormancy，
    /// 行数 ≤25 永不进入虚拟化）的分割线 = `h(1) + my_1(4px)×2` = 9。
    fn height(&self) -> f32 {
        match self {
            Line::Divider => DIVIDER_H,
            _ => ITEM_H,
        }
    }
}

/// 单条最近记录的快照预处理：渲染用 `SharedString` + 小写过滤键（打开面板时一次算好，
/// 过滤只对规范化查询词做 `contains`，不再逐条 `to_lowercase`）。
struct RecentEntry {
    path: SharedString,
    name: SharedString,
    path_lower: String,
    name_lower: String,
}

impl RecentEntry {
    fn new(path: &str) -> Self {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
        Self {
            path: SharedString::from(path),
            name: SharedString::from(name.as_str()),
            path_lower: path.to_lowercase(),
            name_lower: name.to_lowercase(),
        }
    }

    /// 对规范化（trim + 小写）查询词匹配名称或完整路径；空查询全命中（快速路径）。
    fn matches_norm(&self, query_norm: &str) -> bool {
        query_norm.is_empty()
            || self.name_lower.contains(query_norm)
            || self.path_lower.contains(query_norm)
    }
}

/// 缓存行 = 行数据 + 预构建调试选择器名（`debug_bounds` 语义不变，渲染不再每帧 format）。
struct CachedLine {
    line: Line,
    debug: SharedString,
}

/// 列表精确布局模型（行顶含容器上 padding，与 `ScrollHandle::offset` 同一坐标系）。
///
/// 几何口径（实测/测试锁定）：
/// - All 模式行高均 26px（Header / Item / Empty 的 `min_h(ITEM_H)`），行间距 1px，
///   滚动容器 `p(4)` 上下 padding 4px → 总高 = N×26 + (N−1)×1 + 8 = 27N + 7；
/// - Regions（dormancy）分割线高 9px、其余行 26px，逐行按 [`Line::height`] 求和，
///   保证未来若阈值降低也逐像素一致；
/// - `tops[i]` = 第 i 行顶；虚拟化 spacer / 行槽高度全部由同一模型推导，总高与旧全量
///   `gap_y(1)` 布局逐像素一致。
struct ListLayout {
    tops: Vec<f32>,
    heights: Vec<f32>,
    /// 行区总高（各行高 + 间距，不含上下 padding）
    inner_h: f32,
    /// 滚动内容总高（含上下 padding）
    content_h: f32,
}

impl ListLayout {
    fn new(lines: &[CachedLine]) -> Self {
        let mut tops = Vec::with_capacity(lines.len());
        let mut heights = Vec::with_capacity(lines.len());
        let mut y = LIST_PAD;
        for cached in lines {
            tops.push(y);
            let h = cached.line.height();
            heights.push(h);
            y += h + LINE_GAP;
        }
        let inner_h = if lines.is_empty() {
            0.0
        } else {
            y - LINE_GAP - LIST_PAD
        };
        let content_h = inner_h + 2.0 * LIST_PAD;
        Self {
            tops,
            heights,
            inner_h,
            content_h,
        }
    }

    fn len(&self) -> usize {
        self.heights.len()
    }

    /// 可滚距离；`viewport_h <= 0`（首帧未布局）时用固定估计只影响可视带多物化几行。
    fn max_offset(&self, viewport_h: f32) -> f32 {
        let vh = if viewport_h > 0.0 {
            viewport_h
        } else {
            RECENT_FALLBACK_VIEWPORT_H
        };
        (self.content_h - vh).max(0.0)
    }

    /// 虚拟化可视带切分：返回 `(start, end, top_spacer_h, bottom_spacer_h)`。
    /// 总行数 ≤ `min` 时全量物化 `(0, total)`、两 spacer 0；大列表按可视范围 ± `buffer`
    /// 切带，spacer 与行槽高度由逐行 `heights` 求和，总高保持不变。
    fn band(
        &self,
        offset: f32,
        viewport_h: f32,
        min: usize,
        buffer: usize,
    ) -> (usize, usize, f32, f32) {
        let total = self.len();
        if total == 0 {
            return (0, 0, 0.0, 0.0);
        }
        if total <= min {
            return (0, total, 0.0, 0.0);
        }
        let vh = if viewport_h > 0.0 {
            viewport_h
        } else {
            RECENT_FALLBACK_VIEWPORT_H
        };
        let offset = offset.clamp(0.0, (self.content_h - vh).max(0.0));
        // first = 首个「底边 > offset」的行（二分，tops 单调递增）。
        let mut lo = 0usize;
        let mut hi = total;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.tops[mid] + self.heights[mid] <= offset {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let first = lo;
        // end_visible = 首个「顶边 >= offset + vh」的行（exclusive）。
        let end_visible = self
            .tops
            .partition_point(|&top| top < offset + vh);
        let end = (end_visible + buffer).min(total);
        let start = first.saturating_sub(buffer).min(end);
        let top_h = if start == 0 {
            0.0
        } else {
            (self.tops[start] - LIST_PAD).max(0.0)
        };
        let bottom_h = if end < total {
            (self.inner_h - (self.tops[end] - LIST_PAD)).max(0.0)
        } else {
            0.0
        };
        (start, end, top_h, bottom_h)
    }

    /// 确保第 `index` 行完整在可视区内时的目标滚动偏移（px，非负）；已可见则保持当前值。
    /// 上下各留 `LIST_PAD` 可见 padding（与全量布局视觉一致）。
    fn target_offset_for(&self, index: usize, current_offset: f32, viewport_h: f32) -> f32 {
        if index >= self.len() {
            return current_offset.max(0.0);
        }
        let vh = if viewport_h > 0.0 {
            viewport_h
        } else {
            RECENT_FALLBACK_VIEWPORT_H
        };
        let max_off = self.max_offset(viewport_h);
        let current = current_offset.clamp(0.0, max_off);
        let row_top = self.tops[index];
        let row_bottom = row_top + self.heights[index];
        let target = if row_top < current {
            row_top - LIST_PAD
        } else if row_bottom > current + vh {
            row_bottom + LIST_PAD - vh
        } else {
            current
        };
        target.clamp(0.0, max_off)
    }
}

/// 列表内容盒 bounds 记录（prepaint 每帧写入窗口坐标，含滚动偏移）：容器级命中用。
/// bounds 变化（滚轮滚动 / resize / 布局重排）时经 `window.defer` 延后到本拍 effect
/// 末尾重算静止指针下的行（render 期不能重入实体，defer 后 weak.update + 真变化才 notify）；
/// bounds 稳定时不调度/不刷帧。
fn recent_list_bounds_canvas<H: RecentPanelHost>(
    cell: Rc<Cell<Bounds<Pixels>>>,
    viewport_cell: Rc<Cell<Bounds<Pixels>>>,
    scroll_handle: ScrollHandle,
    weak: WeakEntity<RecentPanel<H>>,
) -> gpui::AnyElement {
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

/// 点击事件坐标（鼠标按下点、抬起点）；键盘/无坐标事件返回 None。
fn recent_click_positions(event: &ClickEvent) -> Option<(gpui::Point<Pixels>, gpui::Point<Pixels>)> {
    match event {
        ClickEvent::Mouse(mouse) => Some((mouse.down.position, mouse.up.position)),
        ClickEvent::Touch(touch) => Some((touch.position, touch.position)),
        ClickEvent::Keyboard(_) => None,
    }
}

/// 「打开最近」居中大面板（独立实体，宿主持有 `Option<Entity<Self>>`）。
/// 泛型参数 `H` = 宿主实体类型（`impl RecentPanelHost`），经弱引用反调（不依赖宿主类型）。
pub struct RecentPanel<H: RecentPanelHost> {
    mode: RecentMode,
    /// 打开面板时的最近列表快照预处理（SharedString + 小写过滤键；面板打开期间被别处
    /// 更新 → 下次打开才反映最新）。
    folders: Vec<RecentEntry>,
    files: Vec<RecentEntry>,
    /// 打开面板前的焦点句柄（关闭时归还；动作已带走焦点则不归还）。
    previous_focus: Option<FocusHandle>,
    focus_handle: FocusHandle,
    /// 列表滚动句柄：`#recent-panel-scroll`（`overflow_y_scroll` + `track_scroll`）
    /// 跟踪它，右侧 `Scrollbar::vertical` 自绘跟随（宿主原生滚动条此 GPUI 不绘制）。
    scroll_handle: ScrollHandle,
    /// 宿主（`H: RecentPanelHost`）弱引用：行点击执行打开/移除/清空。
    host: WeakEntity<H>,
    /// 选中行（`lines` 内下标；区域头 / 空态不可选）。
    selected: Option<usize>,
    /// 上一选中行（仅它保留 target=0 弹簧做淡出；其余非选中被动行不挂弹簧）。
    prev_selected: Option<usize>,
    /// 容器级 hover 记录的上次悬停行（复刻原每行 on_hover(true/false) 语义；缓存/过滤
    /// 重建时清理）。
    hovered_row: Option<usize>,
    /// 最近一次落在列表内容盒内的鼠标窗口坐标（静止指针滚动/resize 后按新 bounds 重算
    /// 行号用；离开列表清 None）。
    last_mouse: Option<gpui::Point<Pixels>>,
    /// 列表内容盒窗口坐标（canvas prepaint 每帧写入，滚动偏移自然包含在内）。
    list_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 列表可视区域（滚动容器）窗口坐标快照：仅用于 bounds 变化检测（resize 高度
    /// 不改变内容盒几何，但会改变可视区，需要触发静止指针重算）。
    list_viewport_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 缓存行（按 `(快照, query, mode)` 缓存；失效源集中走 [`Self::rebuild_cache`]：
    /// 打开（`new`）建一次、query Change 重建、模式切换重建）。
    lines: Vec<CachedLine>,
    /// 与 `lines` 对齐的精确布局（行高 / 行顶 / 总高；虚拟化 band 与选中滚入共用）。
    layout: ListLayout,
    /// 可导航行下标（缓存重建时生成；键盘 ↑↓ 用它移动/环绕）。
    navigable: Vec<usize>,
    /// 缓存重建计数（测试验证滚动/hover/动画帧不重建过滤与行缓存）。
    cache_builds: u64,
    /// 顶部搜索框实体（`ui::input::InputState`；懒初始化于首次 render，见
    /// [`RecentPanel::ensure_input`]——`RecentPanel::new` 无 `&mut Window` 参数，
    /// 而 `InputState::new` 需 window）。
    input: Option<Entity<InputState>>,
    /// 搜索框事件订阅（Change → 重算过滤；Submit → 打开高亮 / 首个候选；Cancel → 关闭）。
    _input_sub: Option<Subscription>,
    /// 最近一次搜索词（输入框文本镜像；仅缓存重建/测试断言读取）。
    query: String,
}

/// 面板常规行高（与 PopupMenu 项同款 26px；四区域默认视图在窗口 2/3 高内容区内
/// 容纳 More/Clear，无需滚动即可点）。
const ITEM_H: f32 = 26.;
/// 列表行间距（px）：容器 `gap_y(px(1.))`；虚拟化行槽/ spacer 共用的节距组成。
const LINE_GAP: f32 = 1.;
/// 滚动容器上下 padding（`container_style` 的 `p(px(4.))`）。
const LIST_PAD: f32 = 4.;
/// Regions 分割线高（px）：`h(px(1.)) + my_1(4px)×2`（dormancy 形态，永不虚拟化）。
const DIVIDER_H: f32 = 9.;
/// 超过此总行数才启用虚拟化（12f+2l 小列表 16 行保持全量物化；满列表 102 行启用）。
const RECENT_VIRTUALIZE_MIN: usize = 40;
/// 可视带外上下各缓冲的行数（提前物化，滚动不闪烁；满列表首屏物化 20 行，原 24 行）。
const RECENT_BAND_BUFFER: usize = 4;
/// 首帧容器尚未布局（视口高 0）时的视口估计（只多物化几行缓冲）。
const RECENT_FALLBACK_VIEWPORT_H: f32 = 400.;

/// 查询词规范化（trim + 小写）；纯空白 → 空串快速返回（空查询无需任何小写分配）。
fn normalize_query(query: &str) -> String {
    let q = query.trim();
    if q.is_empty() {
        String::new()
    } else {
        q.to_lowercase()
    }
}

/// 对快照预处理条目按规范化查询词过滤（保留 MRU 相对顺序）；空查询走无小写快速路径。
fn filter_entries<'a>(entries: &'a [RecentEntry], query_norm: &str) -> Vec<&'a RecentEntry> {
    if query_norm.is_empty() {
        entries.iter().collect()
    } else {
        entries.iter().filter(|e| e.matches_norm(query_norm)).collect()
    }
}

/// 搜索命中谓词（R4）：`query` 为空 → 全命中；否则对「名称（basename）+ 父路径
/// （完整路径）」做**大小写不敏感子串**匹配（中英文均可）。命中**不重排**、保持 MRU
/// 相对顺序。与 `ui::palette::fuzzy_score` 的「名称优先、路径也能命中、大小写不敏感」
/// 语义同源，但本处按 R4 定为子串匹配（不做前缀 / 子序列打分）。
///
/// 保留为纯函数语义参照（生产过滤走 [`RecentEntry`] 预小写缓存）。
#[cfg(test)]
fn matches_query(query: &str, path: &str) -> bool {
    let q = normalize_query(query);
    if q.is_empty() {
        return true;
    }
    let name = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.contains(q.as_str()) || path.to_lowercase().contains(q.as_str())
}

/// 按 `query` 过滤并分组（保留 MRU 相对顺序）：返回 (可见文件夹, 可见文件)。
/// 供纯函数单测共用作 R8 语义锚（生产走 [`RecentPanel::rebuild_cache`] 缓存）。
#[cfg(test)]
fn filtered_groups<'a>(
    folders: &'a [String],
    files: &'a [String],
    query: &str,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let visible_folders: Vec<&str> = folders
        .iter()
        .map(String::as_str)
        .filter(|p| matches_query(query, p))
        .collect();
    let visible_files: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|p| matches_query(query, p))
        .collect();
    (visible_folders, visible_files)
}

impl<H: RecentPanelHost> RecentPanel<H> {
    /// 宿主打开时创建：最近列表快照 + 打开前的焦点句柄 + 宿主弱引用。
    pub fn new(
        host: WeakEntity<H>,
        folders: Vec<String>,
        files: Vec<String>,
        previous_focus: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) -> Self {
        let folders = folders.iter().map(|p| RecentEntry::new(p)).collect();
        let files = files.iter().map(|p| RecentEntry::new(p)).collect();
        let mut this = Self {
            // 默认模式 = 全量（R2）：打开即显示全部历史 + 搜索框；Regions 四区域 /
            // More 返回只保留 dormancy（不再作为可见形态）。
            mode: RecentMode::All,
            folders,
            files,
            previous_focus,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            host,
            selected: None,
            prev_selected: None,
            hovered_row: None,
            last_mouse: None,
            list_bounds: Rc::new(Cell::new(Bounds::default())),
            list_viewport_bounds: Rc::new(Cell::new(Bounds::default())),
            lines: Vec::new(),
            layout: ListLayout::new(&[]),
            navigable: Vec::new(),
            cache_builds: 0,
            input: None,
            _input_sub: None,
            query: String::new(),
        };
        this.rebuild_cache();
        this
    }

    /// 缓存单一失效入口（K10）：重建缓存行（过滤 / 分组 / 标题 / 调试名 / 布局）与
    /// 可导航行序。失效源：① `new`（打开快照）；② 搜索框 Change（query 变化）；
    /// ③ More/Back 模式切换（dormancy）。滚动 / hover / 弹簧动画帧不调用本方法。
    fn rebuild_cache(&mut self) {
        let mut lines: Vec<CachedLine> = Vec::new();
        match self.mode {
            RecentMode::All => self.build_all_lines_cached(&mut lines),
            RecentMode::Regions => self.build_regions_lines_cached(&mut lines),
        }
        self.navigable = lines
            .iter()
            .enumerate()
            .filter(|(_, cached)| cached.line.is_navigable())
            .map(|(i, _)| i)
            .collect();
        self.layout = ListLayout::new(&lines);
        self.lines = lines;
        // 行集合/下标整体换代：清 hover、淡出槽与静止指针，避免旧索引残留多挂弹簧或
        // 布局重算把新选中行抢回旧指针行。
        self.hovered_row = None;
        self.prev_selected = None;
        self.last_mouse = None;
        self.cache_builds += 1;
    }

    /// 全量 + 搜索分组形态（缓存构建）：按 `query` 过滤后组装「最近文件夹」「最近文件」
    /// 两组（组头标题含条数且预构建、组内保 MRU 序不重排、0 命中组整体隐藏）；两组全 0
    /// → 单一空态「暂无」。不再含清空行（2026-11-17 用户要求：交回文件菜单 flyout）。
    fn build_all_lines_cached(&self, lines: &mut Vec<CachedLine>) {
        let query_norm = normalize_query(&self.query);
        let visible_folders = filter_entries(&self.folders, &query_norm);
        let visible_files = filter_entries(&self.files, &query_norm);
        if visible_folders.is_empty() && visible_files.is_empty() {
            lines.push(CachedLine {
                line: Line::Empty { text: "暂无" },
                debug: SharedString::new_static("recent-file-empty"),
            });
            return;
        }
        if !visible_folders.is_empty() {
            lines.push(CachedLine {
                line: Line::Header {
                    title: SharedString::from(format!(
                        "最近文件夹 ({})",
                        visible_folders.len()
                    )),
                },
                debug: SharedString::new_static("recent-folder-header"),
            });
            for (i, entry) in visible_folders.iter().enumerate() {
                lines.push(CachedLine {
                    line: Line::Item {
                        is_folder: true,
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                    },
                    debug: SharedString::from(format!("recent-folder-row-{i}")),
                });
            }
        }
        if !visible_files.is_empty() {
            lines.push(CachedLine {
                line: Line::Header {
                    title: SharedString::from(format!(
                        "最近文件 ({})",
                        visible_files.len()
                    )),
                },
                debug: SharedString::new_static("recent-file-header"),
            });
            for (i, entry) in visible_files.iter().enumerate() {
                lines.push(CachedLine {
                    line: Line::Item {
                        is_folder: false,
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                    },
                    debug: SharedString::from(format!("recent-file-row-{i}")),
                });
            }
        }
    }

    /// Dormancy：旧「四区域」形态（文件夹 ≤10 → 分割线 → 文件 ≤10 → 分割线 →
    /// More → 分割线 → Clear；空区「暂无」）。已被文件菜单「更多...」入口取代，
    /// 默认模式恒为 All，本分支不再可见（保留源码 + 旧测试作 dormancy 回归，K24）。
    fn build_regions_lines_cached(&self, lines: &mut Vec<CachedLine>) {
        let folder_count = self.folders.len().min(10);
        if folder_count == 0 {
            lines.push(CachedLine {
                line: Line::Empty { text: "暂无" },
                debug: SharedString::new_static("recent-folder-empty"),
            });
        } else {
            for i in 0..folder_count {
                let entry = &self.folders[i];
                lines.push(CachedLine {
                    line: Line::Item {
                        is_folder: true,
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                    },
                    debug: SharedString::from(format!("recent-folder-row-{i}")),
                });
            }
        }
        lines.push(CachedLine {
            line: Line::Divider,
            debug: SharedString::new_static("recent-divider-1"),
        });
        let file_count = self.files.len().min(10);
        if file_count == 0 {
            lines.push(CachedLine {
                line: Line::Empty { text: "暂无" },
                debug: SharedString::new_static("recent-file-empty"),
            });
        } else {
            for i in 0..file_count {
                let entry = &self.files[i];
                lines.push(CachedLine {
                    line: Line::Item {
                        is_folder: false,
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                    },
                    debug: SharedString::from(format!("recent-file-row-{i}")),
                });
            }
        }
        lines.push(CachedLine {
            line: Line::Divider,
            debug: SharedString::new_static("recent-divider-2"),
        });
        lines.push(CachedLine {
            line: Line::More,
            debug: SharedString::new_static("recent-more"),
        });
        lines.push(CachedLine {
            line: Line::Divider,
            debug: SharedString::new_static("recent-divider-3"),
        });
        lines.push(CachedLine {
            line: Line::Clear,
            debug: SharedString::new_static("recent-clear"),
        });
    }

    /// 懒创建顶部搜索框实体 + 订阅事件（首次 render 调用）：
    /// `RecentPanel::new` 无 `&mut Window` 参数，而 `InputState::new` 需 window → 移到
    /// 首次 render（有 window）再建。Change → 更新 `query` + 复位选中（Enter 无高亮时
    /// 走「第一个候选」）；Submit → 打开选中 / 无选中则打开第一个候选；Cancel → 关闭
    /// 面板。订阅姿势（输入框聚焦时 ↑↓ 移动高亮 / Enter 接受 / Esc 关闭）与
    /// `ui::palette::CommandPalette::new` 完全一致。
    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索历史…"));
        let input_entity = input.clone();
        let weak_self = cx.weak_entity();
        let sub = window.subscribe(&input, cx, move |_, ev: &InputEvent, window, cx| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            this.update(cx, |this, cx| match ev {
                InputEvent::Change => {
                    this.query = input_entity.read(cx).value().to_string();
                    // 缓存唯一重建点之一：query 变化 → 重算过滤/分组/布局，复位选中与滚动。
                    // 先 set_selected(None) 再由 rebuild_cache 清 prev_selected，避免旧索引残留。
                    this.set_selected(None);
                    this.rebuild_cache();
                    this.reset_scroll();
                    cx.notify();
                }
                InputEvent::Submit { .. } => {
                    if let Some(idx) = this.selected {
                        this.activate_line(idx, window, cx);
                    } else if let Some(idx) = this.first_candidate() {
                        this.activate_line(idx, window, cx);
                    }
                }
                InputEvent::Cancel => this.dismiss(window, cx),
            });
        });
        self.input = Some(input);
        self._input_sub = Some(sub);
        // 一次性把焦点拨给顶部搜索框（对齐 palette 姿势：宿主 `open_palette` 打开时直接
        // `window.focus(&input_handle)`，见 shell/app/palette.rs；本面板宿主
        // `open_recent_panel` 只聚焦面板根 `focus_handle`（menu.rs:780-781），故在首次
        // 创建搜索框后补一次 focus）。**只此一次**：之后不再逐帧拉回——旧逐帧
        // `sync_search_focus` 会在「mousedown 落行 → 面板根 `track_focus` 抢走输入框焦点
        //（gpui div.rs：可聚焦元素 mousedown bubble 自动转移焦点；本面板根挂
        // `.track_focus(&self.focus_handle)`) → 当帧 render 又把焦点拨回输入框」的路径上
        // 反复抢焦点（搜索框闪烁一瞬再打开）；palette 无此逐帧循环故不闪。经
        // `window.defer` 推迟到本帧 effect 末尾再 focus，避免渲染中途改焦点。
        let handle = self.input.as_ref().expect("搜索框已创建").read(cx).focus_handle(cx);
        window.defer(cx, move |window, cx| handle.focus(window, cx));
    }

    /// 第一个可导航候选行下标（Enter 无高亮时打开它；0 命中 → None）。
    fn first_candidate(&self) -> Option<usize> {
        self.navigable.first().copied()
    }

    /// 当前滚动偏移（px，非负；gpui `ScrollHandle::offset().y` 向下滚为负）。
    fn scroll_offset_px(&self) -> f32 {
        (-self.scroll_handle.offset().y).max(px(0.)).as_f32()
    }

    /// 紧贴某滚动相对坐标的 `pixels` 偏移（保持 x 不变）。
    fn set_scroll_offset_px(&self, target: f32) {
        let offset = self.scroll_handle.offset();
        self.scroll_handle
            .set_offset(gpui::point(offset.x, px(-target.max(0.0))));
    }

    /// 滚动偏移复位到顶部（过滤词变化、模式切换时用，防旧偏移越界/过滤后停在带外）；
    /// 已在顶部时不写（避免无谓的滚动状态扰动/重绘）。
    fn reset_scroll(&self) {
        let offset = self.scroll_handle.offset();
        if offset.y != px(0.) {
            self.scroll_handle.set_offset(gpui::point(offset.x, px(0.)));
        }
    }

    /// 键盘导航后确保选中行在可视区内（虚拟化后带外行未物化，必须同步滚动；
    /// 全量小列表同样保持选中项可见）。
    fn ensure_selected_visible(&self) {
        let Some(sel) = self.selected else {
            return;
        };
        if sel >= self.layout.len() {
            return;
        }
        let viewport_h = self.scroll_handle.bounds().size.height.as_f32();
        let current = self.scroll_offset_px();
        let target = self
            .layout
            .target_offset_for(sel, current, viewport_h);
        if (target - current).abs() > 0.01 {
            self.set_scroll_offset_px(target);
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

    /// 键盘 ↑↓ 在可导航行内移动（环绕）；选中项带外时滚入可视区。
    /// 键盘导航后清 `last_mouse`：静止指针不得在随后的自动滚动/resize 中抢回键盘选中，
    /// 直到鼠标再次移动才恢复 hover 跟随。
    fn select_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.last_mouse = None;
        let n = self.navigable.len();
        if n == 0 {
            self.set_selected(None);
            return;
        }
        let cur = self
            .selected
            .and_then(|s| self.navigable.iter().position(|&i| i == s));
        let next = match cur {
            Some(p) => (p as isize + delta).rem_euclid(n as isize) as usize,
            None if delta > 0 => 0,
            None => n - 1,
        };
        self.set_selected(Some(self.navigable[next]));
        self.ensure_selected_visible();
        cx.notify();
    }

    /// 容器级命中映射：窗口坐标 → 行下标。按 `ListLayout` 精确行高/行顶查找，仅可导航
    /// 行（Item/More/Back/Clear）可命中；Header/Divider/Empty / 行间距 / 越界 → None。
    fn hit_line(&self, bounds: &Bounds<Pixels>, position: gpui::Point<Pixels>) -> Option<usize> {
        if self.lines.is_empty() || !bounds.contains(&position) {
            return None;
        }
        let local_y = (position.y - bounds.origin.y).as_f32();
        if local_y < 0.0 {
            return None;
        }
        // 布局坐标含滚动容器上 padding（tops 已含 LIST_PAD）；内容盒原点 = 首行顶，
        // 故内容盒相对 y 加回 LIST_PAD 即与布局模型同一坐标系。
        let y = local_y + LIST_PAD;
        let idx = self.layout.tops.partition_point(|&top| top <= y);
        if idx == 0 {
            return None;
        }
        let i = idx - 1;
        if i >= self.layout.len() {
            return None;
        }
        let within_row = y < self.layout.tops[i] + self.layout.heights[i];
        (within_row && self.lines[i].line.is_navigable()).then_some(i)
    }

    /// 应用「悬停行变化」语义（鼠标移动与静止指针布局重算共用）：进入可导航行 →
    /// selected=Some(line)；离开到非行/越界 → 若 selected 就是旧 hover 行则清 None；
    /// 键盘改选的其它行不被误清；仅 selected 真变化才 notify（进入已选中行不刷帧）。
    fn apply_hover_line(&mut self, new_line: Option<usize>, cx: &mut Context<Self>) {
        if new_line == self.hovered_row {
            return;
        }
        let old = self.hovered_row;
        self.hovered_row = new_line;
        let mut changed = false;
        match new_line {
            Some(index) => {
                let before = self.selected;
                self.set_selected(Some(index));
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
    fn hover_line_at(
        &mut self,
        bounds: &Bounds<Pixels>,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse = Some(position);
        let new_line = self.hit_line(bounds, position);
        self.apply_hover_line(new_line, cx);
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
        let new_line = if viewport.contains(&position) {
            let bounds = self.list_bounds.get();
            self.hit_line(&bounds, position)
        } else {
            // resize 缩小面板后指针落到可视列表区外：等同移出列表清 hover/selected。
            None
        };
        self.apply_hover_line(new_line, cx);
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

    /// 容器级点击：按下与抬起落在同一可导航行才激活（对齐原每行 on_click 需同一行
    /// 命中语义），先置 selected 再走原 activate_line 逻辑。
    fn click_line_at(
        &mut self,
        bounds: &Bounds<Pixels>,
        down: gpui::Point<Pixels>,
        up: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let down_line = self.hit_line(bounds, down);
        let up_line = self.hit_line(bounds, up);
        let (Some(a), Some(b)) = (down_line, up_line) else {
            return;
        };
        if a != b {
            return;
        }
        self.set_selected(Some(a));
        self.activate_line(a, window, cx);
    }

    /// 执行第 `line_index` 行（键盘 Enter / 鼠标点击共用）。
    /// More/返回 → 单实体切模式 + notify（不关面板）；Item/Clear → 走宿主 + 关闭面板。
    fn activate_line(&mut self, line_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_selected(Some(line_index));
        enum LineAction {
            Item { is_folder: bool, path: String },
            SetMode(RecentMode),
            Clear,
            None,
        }
        let action = match self.lines.get(line_index).map(|cached| &cached.line) {
            Some(Line::Item {
                is_folder, path, ..
            }) => LineAction::Item {
                is_folder: *is_folder,
                path: path.to_string(),
            },
            Some(Line::More) => LineAction::SetMode(RecentMode::All),
            Some(Line::Back) => LineAction::SetMode(RecentMode::Regions),
            Some(Line::Clear) => LineAction::Clear,
            _ => LineAction::None,
        };
        match action {
            LineAction::Item { is_folder, path } => {
                self.run_item(is_folder, &path, window, cx);
                self.close(window, cx);
            }
            LineAction::SetMode(mode) => {
                self.mode = mode;
                self.set_selected(None);
                self.rebuild_cache();
                self.reset_scroll();
                cx.notify();
            }
            LineAction::Clear => {
                if let Some(host) = self.host.upgrade() {
                    host.update(cx, |app, cx| {
                        app.clear_recents(cx);
                    });
                }
                self.close(window, cx);
            }
            LineAction::None => {}
        }
    }

    /// 行点击执行：文件夹存在 → `open_folder_path`；文件存在 → `open_file`；
    /// 路径失效 → 从对应列表移除 + 持久化 + 状态栏提示（`remove_recent_folder/file`）。
    fn run_item(&mut self, is_folder: bool, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.host.upgrade() else {
            return;
        };
        if is_folder {
            if std::path::Path::new(path).is_dir() {
                let p = std::path::PathBuf::from(path);
                host.update(cx, |app, cx| app.open_folder_path(p, window, cx));
            } else {
                let p = path.to_string();
                host.update(cx, |app, cx| app.remove_recent_folder(&p, window, cx));
            }
        } else if std::path::Path::new(path).is_file() {
            let p = path.to_string();
            host.update(cx, |app, cx| app.open_file(&p, window, cx));
        } else {
            let p = path.to_string();
            host.update(cx, |app, cx| app.remove_recent_file(&p, window, cx));
        }
    }

    /// 焦点是否已离开面板（动作 —— 如打开文件聚焦新编辑器 —— 已带走焦点）。
    /// 面板根与顶部搜索框任一持焦都算「焦点仍在面板内」（对齐 palette 的
    /// `focus_left`：两 handle 都检查，打开时焦点落在搜索框上）。
    fn focus_left(&self, window: &Window, cx: &App) -> bool {
        let Some(f) = window.focused(cx) else {
            return false;
        };
        let input_focused = self
            .input
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx) == f);
        !(f == self.focus_handle || input_focused)
    }

    /// 关闭面板（择项 / Esc / 点击外）：发 `DismissEvent` → 宿主清引用释放实体；
    /// 焦点未被动作带走才归还打开前的焦点（保持文件菜单等来源控件的焦点）。
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Esc / 点击面板外（宿主 toggle 关闭也走此路径）。
    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn on_key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_ref() {
            "up" => {
                cx.stop_propagation();
                self.select_step(-1, cx);
            }
            "down" => {
                cx.stop_propagation();
                self.select_step(1, cx);
            }
            "enter" => {
                if let Some(s) = self.selected {
                    cx.stop_propagation();
                    window.prevent_default();
                    self.activate_line(s, window, cx);
                }
            }
            "escape" => {
                cx.stop_propagation();
                self.dismiss(window, cx);
            }
            _ => {}
        }
    }

    fn on_mouse_down_out(
        &mut self,
        _e: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
    }

    /// 渲染一行：区域头 / 空态为静态文字（无 id/hitbox，仅 debug_selector）；可导航行用
    /// `ListItemRow` 被动模式（无 per-row 监听/hitbox，容器级命中统一处理）+ 弹簧高亮。
    /// 行数据全部借用缓存（`CachedLine`）：spring 键走 `named_usize`，调试名用预构建
    /// `SharedString`（仅 debug_bounds 实际取值时才 `to_string`），标题/路径/名称均缓存
    /// `SharedString`，每帧不重新过滤、不 format 行标识。
    fn render_line(
        &self,
        window: &mut Window,
        index: usize,
        cached: &CachedLine,
        selected: bool,
        animated: bool,
        gap_after: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = ui::theme::Theme::global(cx);
        let fg: Hsla = theme.colors.fg.into();
        let fg_muted: Hsla = theme.colors.fg_muted.into();
        let selected_bg: Hsla = theme.chrome.menu_highlight.into();

        let debug = cached.debug.clone();
        match &cached.line {
            Line::Divider => {
                let border: Hsla = theme.colors.border.into();
                div()
                    .debug_selector(move || debug.to_string())
                    .mx_2()
                    .my_1()
                    .h(px(1.))
                    .bg(border.opacity(0.6))
                    .into_any_element()
            }
            Line::Empty { text } => {
                let t: &'static str = *text;
                let mut root = div()
                    .debug_selector(move || debug.to_string())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .mx_1()
                    .min_h(px(ITEM_H))
                    .rounded_md()
                    .text_size(px(12.))
                    .text_color(fg_muted)
                    .child(t);
                if gap_after > 0.0 {
                    root = root.mb(px(gap_after));
                }
                root.into_any_element()
            }
            Line::Header { title } => {
                let title = title.clone();
                let mut root = div()
                    .debug_selector(move || debug.to_string())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .mx_1()
                    .min_h(px(ITEM_H))
                    .rounded_md()
                    .text_size(px(11.))
                    .text_color(fg_muted)
                    .child(title);
                if gap_after > 0.0 {
                    root = root.mb(px(gap_after));
                }
                root.into_any_element()
            }
            Line::Item {
                is_folder,
                path,
                name,
            } => {
                let is_folder = *is_folder;
                let icon = if is_folder {
                    IconName::Folder
                } else {
                    IconName::File
                };
                let path = path.clone();
                let name = name.clone();
                let row_debug = debug.clone();
                ListItemRow::new(ElementId::named_usize("recent-line", index))
                    // 弹簧键独立 named_usize：免每帧 `format!("{id}-bg")` 派生分配；
                    // 按全局行号跨帧稳定（虚拟化滚动时同一行保持同一弹簧状态）。
                    .spring_id(ElementId::named_usize("recent-line-bg", index))
                    .row_height(ITEM_H)
                    .selected(selected)
                    .accent(selected_bg)
                    .debug_selector(move || row_debug.to_string())
                    .passive()
                    // 仅 selected / prev_selected 两行挂弹簧；行后间距改行底 margin
                    // （替代虚拟化 lane wrapper；margin 不计入行高/debug_bounds）。
                    .animated(animated)
                    .bottom_margin(gap_after)
                    // 直接子元素挂行根 flex（去掉 content 内层包裹 div）：icon / 名称
                    // （flex_1+min_w(0)）/ 路径三段与旧内层布局逐像素一致。
                    .child(Icon::new(icon).size(px(16.)).text_color(fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_overflow(gpui::TextOverflow::Truncate("…".into()))
                            .text_color(fg)
                            .child(name),
                    )
                    .child(
                        div()
                            .max_w(px(180.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_overflow(gpui::TextOverflow::Truncate("…".into()))
                            .text_size(px(11.))
                            .text_color(fg_muted)
                            .child(path),
                    )
                    .render_into(window, cx)
            }
            Line::More | Line::Back | Line::Clear => {
                let label: &'static str = match &cached.line {
                    Line::More => "More...",
                    Line::Back => "返回",
                    Line::Clear => "Clear Recently Opened...",
                    _ => unreachable!(),
                };
                let row_debug = debug.clone();
                ListItemRow::new(ElementId::named_usize("recent-line", index))
                    .spring_id(ElementId::named_usize("recent-line-bg", index))
                    .row_height(ITEM_H)
                    .selected(selected)
                    .accent(selected_bg)
                    .debug_selector(move || row_debug.to_string())
                    .passive()
                    .animated(animated)
                    .bottom_margin(gap_after)
                    .child(div().text_color(fg).child(label))
                    .render_into(window, cx)
            }
        }
    }

    // -- 测试可见性 --
    // `pub`：shell 的 `app::tests` 跨 crate 断言用（mode 切换 / 滚动句柄 / 搜索框驱动）。

    pub fn mode(&self) -> RecentMode {
        self.mode
    }

    pub fn scroll_handle(&self) -> ScrollHandle {
        self.scroll_handle.clone()
    }

    /// 顶部搜索框实体（测试驱动过滤：`set_value` 发 `Change` → 面板重算；对齐
    /// `ui::palette::CommandPalette::input_entity`）。
    #[allow(dead_code)] // 测试驱动入口（shell app::tests 用）
    pub fn input_entity(&self) -> Option<Entity<InputState>> {
        self.input.clone()
    }

    /// 当前搜索词（测试断言过滤状态用）。
    #[allow(dead_code)] // 测试断言用（shell app::tests）
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 缓存重建次数（测试断言：滚动 / hover / 动画帧不重建过滤与行缓存，仅 query /
    /// 模式变化重建）。
    #[allow(dead_code)] // 测试断言用（shell tests/bench）
    pub fn cache_build_count(&self) -> u64 {
        self.cache_builds
    }

    /// 当前选中行（`lines` 内下标；容器级 hover/键盘选中测试断言用）。
    #[allow(dead_code)] // 测试断言用（shell tests）
    pub fn selected_line(&self) -> Option<usize> {
        self.selected
    }

    /// 上一选中行（测试断言 prev_selected / 淡出槽正确）。
    #[allow(dead_code)] // 测试断言用（shell tests）
    pub fn prev_selected_line(&self) -> Option<usize> {
        self.prev_selected
    }
}

impl<H: RecentPanelHost> EventEmitter<DismissEvent> for RecentPanel<H> {}

impl<H: RecentPanelHost> Focusable for RecentPanel<H> {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl<H: RecentPanelHost> Render for RecentPanel<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 壳与 `ui::palette::CommandPalette::render` 同源（复制，非跨模块重构）：
        // Acrylic 卡 + 双层 shadow + 600px 宽 + 窗口 2/3 高 + 内部滚动 + 全窗 occlude
        // 包裹（非 flex absolute）居中 + `with_spring` 弹簧淡入 + 键盘/点外关闭。
        let theme = ui::theme::Theme::global(cx);
        let (colors, is_dark) = (theme.colors, theme.is_dark());

        // 懒建顶部搜索框 + 订阅（首次 render；创建后一次性把焦点拨给搜索框——palette 姿势，
        // 见 `ensure_input` 尾部注释。无逐帧焦点同步：避免 mousedown 落行被面板根抢焦点后
        // 又被拉回搜索框的闪烁路径）。
        self.ensure_input(window, cx);

        // 面板高度 = 窗口 2/3：完整列表（≤50+50 行）超高时列表区内部滚动。
        let panel_h = window.bounds().size.height.as_f32() * (2.0 / 3.0);
        // 列表滚动句柄（跨帧稳定）：`#recent-panel-scroll` 跟踪它，右侧
        // `Scrollbar::vertical` 自绘跟随。
        let scroll_handle = self.scroll_handle.clone();

        // 缓存行/布局已就位（仅 query / 模式 / 快照变化时重建；滚动/hover/动画帧只读）；
        // 选中越界（如过滤后行数减少且状态未复位）时兜底清空。
        if let Some(s) = self.selected
            && s >= self.lines.len()
        {
            self.set_selected(None);
            self.prev_selected = None;
        }
        let selected = self.selected;

        // 列表虚拟化：仅大列表（> RECENT_VIRTUALIZE_MIN）物化可视带 ± 缓冲行；总高由
        // 上下 spacer 与行槽按精确布局模型撑住，与旧全量 `gap_y(1)` 布局逐像素一致。
        let total = self.lines.len();
        let virtualized = total > RECENT_VIRTUALIZE_MIN;
        let raw_offset = (-scroll_handle.offset().y).max(px(0.)).as_f32();
        let viewport_h = scroll_handle.bounds().size.height.as_f32();
        let (start, end, top_h, bottom_h) = self.layout.band(
            raw_offset,
            viewport_h,
            RECENT_VIRTUALIZE_MIN,
            RECENT_BAND_BUFFER,
        );
        let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(end.saturating_sub(start));
        for i in start..end {
            let cached = &self.lines[i];
            let is_selected = selected == Some(i);
            let animated = is_selected || self.prev_selected == Some(i);
            // 虚拟化：行后间距改行底 margin（替代逐行 lane wrapper；margin 不计入
            // 行高/debug_bounds，行槽总高与 top/bottom spacer 相加仍还原总高）。
            let gap_after = if virtualized && i + 1 < total {
                LINE_GAP
            } else {
                0.0
            };
            rows.push(self.render_line(
                window,
                i,
                cached,
                is_selected,
                animated,
                gap_after,
                cx,
            ));
        }

        // 顶部搜索框：聚焦时边框点亮为主题 focus_ring（对齐 palette 的 query_box 做法，`#recent-search-input`）。
        let input_handle = self.input.as_ref().map(|i| i.read(cx).focus_handle(cx));
        let input_border: Hsla = match &input_handle {
            Some(h) => ui::focus_border_color(window, h, colors.border.into(), cx),
            None => colors.border.into(),
        };
        let query_box = div()
            .id("recent-search-input")
            .debug_selector(|| "recent-search-input".into())
            .px_3()
            .py_2()
            .mx_3()
            .mt_2()
            .mb_1()
            .rounded_md()
            .border_1()
            .border_color(input_border)
            .child(Input::new(
                self.input.as_ref().expect("搜索框已在 ensure_input 懒建"),
            ));

        let panel = ui::float_card(
            &colors,
            is_dark,
            FloatCardBg::Acrylic,
            FloatCardShadow::Double,
            FloatCardRadius::Lg,
            FloatCardPad::None,
        )
        .id("recent-panel")
        .debug_selector(|| "recent-panel".into())
        .track_focus(&self.focus_handle)
        .on_key_down(cx.listener(Self::on_key_down))
        .on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
        .flex()
        .flex_col()
        .w(px(600.))
        .h(px(panel_h))
        // 打开淡入（尊重 reduce_motion：`with_spring` 自动落端点不调度帧）。
        .with_spring(
                "recent-panel-fade",
                hover_spring(1.0).from(0.0),
                |this, v| this.opacity(v),
            )
            .child(query_box)
            .child(
                ScrollPanelBuilder::new("recent-panel-scroll", scroll_handle)
                    .wrap_id("recent-panel-list")
                    .bar_id("recent-panel-vscrollbar")
                    .container_style(|d| d.size_full().p(px(LIST_PAD)))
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
                            div().flex().flex_col().gap_y(px(LINE_GAP)).children(rows)
                        };
                        // 容器级命中（每面板一套监听，替代每行独立 hover/click/hitbox）：
                        // 内容盒绝对铺满 canvas 记录窗口坐标（含滚动偏移），hover/click 用
                        // 相对内容盒 origin 的 y 按 ListLayout 查找行；滚动条覆盖层在其外层
                        // 之上仍优先消费。
                        let weak_move = cx.weak_entity();
                        let weak_click = cx.weak_entity();
                        let weak_hover = cx.weak_entity();
                        let weak_canvas = cx.weak_entity();
                        let bounds_move = self.list_bounds.clone();
                        let bounds_click = self.list_bounds.clone();
                        let bounds_canvas = self.list_bounds.clone();
                        let viewport_canvas = self.list_viewport_bounds.clone();
                        let scroll_canvas = self.scroll_handle.clone();
                        list.id("recent-list-hit")
                            .relative()
                            .cursor(CursorStyle::PointingHand)
                            .on_mouse_move(move |ev: &MouseMoveEvent, _window, cx| {
                                let Some(this) = weak_move.upgrade() else {
                                    return;
                                };
                                let bounds = bounds_move.get();
                                let position = ev.position;
                                let _ = this.update(cx, |this, cx| {
                                    this.hover_line_at(&bounds, position, cx);
                                });
                            })
                            .on_click(move |ev: &ClickEvent, window, cx| {
                                let Some((down, up)) = recent_click_positions(ev) else {
                                    return;
                                };
                                let Some(this) = weak_click.upgrade() else {
                                    return;
                                };
                                let bounds = bounds_click.get();
                                let _ = this.update(cx, |this, cx| {
                                    this.click_line_at(&bounds, down, up, window, cx);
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
                            .child(recent_list_bounds_canvas(
                                bounds_canvas,
                                viewport_canvas,
                                scroll_canvas,
                                weak_canvas,
                            ))
                    }),
            );

        // 合成层纪律（同 CommandPalette，见其 render 末尾注释）：整层 deferred 独立
        // 绘制 + 全窗包裹做水平居中，面板自身挂 on_mouse_down_out（点击面板外关闭）。
        // ① 全窗包裹必须是 absolute 的**非 flex** 容器（flex 直子 hitbox 失真 → 点击
        //    全穿透到下层）；② 全窗包裹要 `occlude()`（BlockMouse）——否则点击仍会
        //    继续命中下层编辑器/仍展开的文件菜单的 hitbox。
        let win_w = window.bounds().size.width.as_f32();
        ui::float_card::overlay_centered(panel.into_any_element(), win_w, 600., 96., 210)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext};
    use std::{cell::{Cell, RefCell}, rc::Rc};

    /// 过滤谓词（R4）：大小写不敏感子串（含名称与父路径命中）、空串 / 纯空白 = 全量、
    /// 中英文均可、不命中剔除。
    #[test]
    fn matches_query_rules() {
        // 名称命中（子串、大小写不敏感）
        assert!(matches_query("read", r"C:\Docs\readme.md"));
        assert!(matches_query("README", r"C:\Docs\readme.md"));
        // 父路径命中（大小写不敏感子串）
        assert!(matches_query("docs", r"C:\Docs\readme.md"));
        assert!(matches_query("c:\\docs", r"C:\Docs\readme.md"));
        // 中文命中（名称 / 父路径）
        assert!(matches_query("说明", r"C:\Docs\项目说明.md"));
        assert!(matches_query("项目", r"C:\Docs\项目说明.md"));
        // 空串 / 纯空白 → 全命中
        assert!(matches_query("", r"C:\anything.txt"));
        assert!(matches_query("   ", r"C:\anything.txt"));
        // 不命中
        assert!(!matches_query("nope", r"C:\Docs\readme.md"));
        assert!(!matches_query("readme.md2", r"C:\Docs\readme.md"));
    }

    /// 分组计算（R4/R3）：空串 → 全量两组保 MRU 序；搜索 → 0 命中组整体隐藏；
    /// 路径子串命中保序；大小写不敏感。
    #[test]
    fn filtered_groups_preserve_order_and_hide_miss_groups() {
        let folders = vec!["C:\\a\\dirA".to_string(), "C:\\b\\dirB".to_string()];
        let files = vec![
            "C:\\x\\alpha.txt".to_string(),
            "C:\\y\\beta.md".to_string(),
        ];
        let (fs, fls) = filtered_groups(&folders, &files, "");
        assert_eq!(fs, vec!["C:\\a\\dirA", "C:\\b\\dirB"], "全量文件夹保 MRU 序");
        assert_eq!(fls, vec!["C:\\x\\alpha.txt", "C:\\y\\beta.md"], "全量文件保 MRU 序");

        // 仅文件组命中 → 文件夹组空（R4：0 命中组隐藏）
        let (fs, fls) = filtered_groups(&folders, &files, "beta");
        assert!(fs.is_empty(), "0 命中文件夹组应隐藏");
        assert_eq!(fls, vec!["C:\\y\\beta.md"]);

        // 名称子串命中、命中组内保相对序
        let (fs, fls) = filtered_groups(&folders, &files, "dir");
        assert_eq!(fs, vec!["C:\\a\\dirA", "C:\\b\\dirB"], "组内保 MRU 相对顺序");
        assert!(fls.is_empty());

        // 路径（父路径）子串命中
        let (fs, _) = filtered_groups(&folders, &files, "dirb");
        assert_eq!(fs, vec!["C:\\b\\dirB"], "父路径子串命中");

        // 大小写不敏感
        let (fs, _) = filtered_groups(&folders, &files, "DIRA");
        assert_eq!(fs, vec!["C:\\a\\dirA"]);
    }

    /// 生产过滤缓存（RecentEntry 预小写 + filter_entries）与旧纯函数参照逐项一致：
    /// 空串 / 纯空白全量、大小写不敏感、名称/父路径命中、保 MRU 序。
    #[test]
    fn entry_cache_filter_matches_reference_semantics() {
        let folders = vec![
            "C:\\Docs\\AlphaDir\\ProjectA".to_string(),
            "C:\\Work\\Beta".to_string(),
            "C:\\文档\\项目说明".to_string(),
        ];
        let entries: Vec<RecentEntry> = folders.iter().map(|p| RecentEntry::new(p)).collect();
        for query in ["", "   ", "alpha", "ALPHA", "dir", "项目", "说明", "nope"] {
            let q_norm = normalize_query(query);
            let got: Vec<&str> = filter_entries(&entries, &q_norm)
                .into_iter()
                .map(|e| e.path.as_str())
                .collect();
            let (expected, _) = filtered_groups(&folders, &[], query);
            assert_eq!(got, expected, "query={query:?}");
        }
    }

    fn layout_fixture(is_folder: bool, i: usize) -> CachedLine {
        let path = SharedString::from(format!("C:\\recent-fixture-{i}"));
        CachedLine {
            line: Line::Item {
                is_folder,
                name: path.clone(),
                path,
            },
            debug: SharedString::new_static("recent-fixture-row"),
        }
    }

    /// 精确布局模型 + 虚拟化 band：满列表 102 行（50+50）总高与旧全量布局一致
    /// （N×26 + (N−1)×1 + 上下 padding 4×2），可视带物化行数受可视行+缓冲约束，
    /// spacer + 行槽 + 缓冲高度严格还原总高；滚动偏移/选中滚入目标偏移正确。
    #[test]
    fn list_layout_and_band_preserve_full_list_geometry() {
        let mut lines: Vec<CachedLine> = Vec::new();
        lines.push(CachedLine {
            line: Line::Header {
                title: SharedString::new_static("最近文件夹 (50)"),
            },
            debug: SharedString::new_static("recent-folder-header"),
        });
        for i in 0..50 {
            lines.push(layout_fixture(true, i));
        }
        lines.push(CachedLine {
            line: Line::Header {
                title: SharedString::new_static("最近文件 (50)"),
            },
            debug: SharedString::new_static("recent-file-header"),
        });
        for i in 0..50 {
            lines.push(layout_fixture(false, i));
        }
        assert_eq!(lines.len(), 102);

        let layout = ListLayout::new(&lines);
        let expected_content_h = 102.0 * 26.0 + 101.0 * 1.0 + 2.0 * 4.0;
        assert!(
            (layout.content_h - expected_content_h).abs() < 0.01,
            "总高 {} != {expected_content_h}",
            layout.content_h
        );
        let viewport_h = 427.5f32;
        let max_off = layout.max_offset(viewport_h);
        assert!((max_off - (expected_content_h - viewport_h)).abs() < 0.01);

        // 首屏：可视 16 行 + 缓冲 4（下缓冲）= 20 行；顶部 spacer 0。
        let (s, e, top, bottom) = layout.band(0.0, viewport_h, 40, 4);
        assert_eq!((s, e), (0, 20), "首屏可视带应物化 20 行");
        assert_eq!(top, 0.0);
        let lanes: f32 = (s..e)
            .map(|i| layout.heights[i] + if i + 1 < 102 { 1.0 } else { 0.0 })
            .sum();
        assert!(
            (top + lanes + bottom - layout.inner_h).abs() < 0.01,
            "首屏 spacer+行槽应还原内高：{} != {}",
            top + lanes + bottom,
            layout.inner_h
        );

        // 中段滚动：visible 17 行 + 上下缓冲 8 = 25 行（≤ 可视+2×缓冲）。
        let (s, e, top, bottom) = layout.band(1000.0, viewport_h, 40, 4);
        assert_eq!((s, e), (32, 57));
        assert!(e - s <= 17 + 2 * 4, "物化行数应 ≤ 可视行+2×缓冲");
        let lanes: f32 = (s..e)
            .map(|i| layout.heights[i] + if i + 1 < 102 { 1.0 } else { 0.0 })
            .sum();
        assert!((top + lanes + bottom - layout.inner_h).abs() < 0.01);

        // 底部边界：末行可见，物化 20 行（上缓冲 4 + 可视 16），底部 spacer 0。
        let (s, e, top, bottom) = layout.band(max_off, viewport_h, 40, 4);
        assert_eq!((s, e), (82, 102));
        assert_eq!(bottom, 0.0);
        let lanes: f32 = (s..e)
            .map(|i| layout.heights[i] + if i + 1 < 102 { 1.0 } else { 0.0 })
            .sum();
        assert!((top + lanes + bottom - layout.inner_h).abs() < 0.01);

        // 选中滚入目标偏移：行 52（首个文件行）在顶部时滚到恰好完整可见；
        // 已可见保持当前；末行滚到底恰好等于 max_off；顶部行滚回 0。
        let row52_target = layout.target_offset_for(52, 0.0, viewport_h);
        let row52_top = 4.0 + 52.0 * 27.0;
        assert!((row52_target - (row52_top + 26.0 + 4.0 - viewport_h)).abs() < 0.01);
        assert!(
            (layout.target_offset_for(52, row52_target, viewport_h) - row52_target).abs()
                < 0.01,
            "已可见应保持当前偏移"
        );
        assert!(
            (layout.target_offset_for(101, 0.0, viewport_h) - max_off).abs() < 0.01,
            "末行应滚到 max_offset"
        );
        assert!(layout.target_offset_for(0, max_off, viewport_h).abs() < 0.01);

        // 小列表（≤ 阈值）全量物化、spacer 0。
        let small: Vec<CachedLine> = (0..3).map(|i| layout_fixture(true, i)).collect();
        let small_layout = ListLayout::new(&small);
        let (s, e, top, bottom) = small_layout.band(10_000.0, viewport_h, 40, 4);
        assert_eq!((s, e, top, bottom), (0, 3, 0.0, 0.0));
        assert_eq!(small_layout.max_offset(viewport_h), 0.0);

        // Regions 分割线 9px 混排高度模型。
        let mixed = vec![
            layout_fixture(true, 0),
            CachedLine {
                line: Line::Divider,
                debug: SharedString::new_static("recent-divider"),
            },
            CachedLine {
                line: Line::Clear,
                debug: SharedString::new_static("recent-clear"),
            },
        ];
        let mixed_layout = ListLayout::new(&mixed);
        assert!(
            (mixed_layout.inner_h - (26.0 + 1.0 + 9.0 + 1.0 + 26.0)).abs() < 0.01,
            "混合高度内高 {}",
            mixed_layout.inner_h
        );
    }

    // ------------------------------------------------------------------
    // 行为级回归：mousedown 落行「搜索框闪烁」（宿主 open_recent_panel 只聚焦面板根，
    // 旧逐帧 sync_search_focus 在 mousedown 抢焦点路径上把焦点拨回输入框）。
    // 期望值推导（K177）：mousedown 落可聚焦元素 → gpui div.rs 的 track_focus mousedown
    // bubble handler 自动把焦点转移到该元素（面板根）→ 输入框失焦；旧实现当帧 render 的
    // sync_search_focus 又 defer 拨回输入框 = 闪烁。修复后只在打开时一次性聚焦搜索框，
    // 此后不再拉回 → mousedown 落行期间输入框应保持「未聚焦」。
    // ------------------------------------------------------------------

    /// 行为级测试宿主（mirror shell 里 `impl RecentPanelHost` 最小面）：记录打开调用 +
    /// DismissEvent 订阅计数（面板「关闭」= close 发 DismissEvent，实体由窗口根持有不释放）。
    #[derive(Default)]
    struct TestHost {
        opened: Rc<RefCell<Vec<String>>>,
        dismissed: Rc<Cell<bool>>,
    }

    impl RecentPanelHost for TestHost {
        fn open_folder_path(
            &mut self,
            path: PathBuf,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            self.opened.borrow_mut().push(format!("d:{}", path.display()));
        }

        fn remove_recent_folder(&mut self, _path: &str, _w: &mut Window, _c: &mut Context<Self>) {}

        fn open_file(&mut self, path: &str, _window: &mut Window, _cx: &mut Context<Self>) {
            self.opened.borrow_mut().push(format!("f:{path}"));
        }

        fn remove_recent_file(&mut self, _path: &str, _w: &mut Window, _c: &mut Context<Self>) {}

        fn clear_recents(&mut self, _cx: &mut Context<Self>) {}
    }

    /// 泵一帧：draw + flush 所有 effect（defer 落点 / 弹簧 / 焦点变化）。
    fn pump_frame(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    /// R1 复现路径行为测试：面板开→搜索框聚焦→mousedown 落文件行→泵帧，「输入框不再
    /// 被重新聚焦」；mouseup → 打开文件 + 关闭（DismissEvent）。
    #[gpui::test]
    fn mousedown_on_row_does_not_refocus_search_input(cx: &mut TestAppContext) {
        // 真实文件：run_item 的 `is_file()` 分支命中（打开成功才记录）。
        let f = std::env::temp_dir().join(format!("recent-panel-flicker-{}.txt", std::process::id()));
        std::fs::write(&f, "data").unwrap();
        let fs = f.to_string_lossy().into_owned();

        let host = cx.new(|_| TestHost::default());
        let fs_for_panel = fs.clone();
        let (panel, cx) = cx.add_window_view({
            let host = host.clone();
            move |_window, cx| {
                RecentPanel::new(host.downgrade(), Vec::new(), vec![fs_for_panel], None, cx)
            }
        });
        // 订阅 DismissEvent（关闭信号）；Subscription 存 `_sub` 保持存活到测试结束。
        let _sub = cx.update(|_window, cx| {
            host.update(cx, |_, cx| {
                cx.subscribe(&panel, move |h, _entity, _: &DismissEvent, _| {
                    h.dismissed.set(true)
                })
            })
        });

        // R2 保留：打开后搜索框应自动持焦（面板创建后的首次 render 懒建搜索框 + 一次性
        // 聚焦；与 palette 宿主直接聚焦 input_handle 同源）。泵一帧让 defer 落点。
        pump_frame(cx);
        let focused_on_open = cx.update(|window, cx| {
            let input = panel.read(cx).input_entity().expect("搜索框应已懒建");
            input.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(focused_on_open, "打开面板后搜索框应自动持焦（R2）");

        // R1：mousedown 落行 → 泵帧 → 输入框**不再**被重新聚焦（旧逐帧 sync_search_focus
        // 会在此 defer 拨回 = 闪烁路径；修复后一次性聚焦已消费，不再拉回）。
        let row = cx
            .debug_bounds("recent-file-row-0")
            .expect("文件行应渲染")
            .center();
        cx.simulate_mouse_down(row, MouseButton::Left, Modifiers::default());
        pump_frame(cx);
        let focused_after_mdown = cx.update(|window, cx| {
            let input = panel.read(cx).input_entity().expect("搜索框应在场");
            input.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(
            !focused_after_mdown,
            "mousedown 落行期间输入框不应被重新聚焦（闪烁路径已除）"
        );

        // mouseup → on_activate → activate_line → run_item 打开文件 + close（DismissEvent）。
        cx.simulate_mouse_up(row, MouseButton::Left, Modifiers::default());
        pump_frame(cx);
        let (opened, dismissed) = cx.update(|_w, cx| {
            (host.read(cx).opened.borrow().clone(), host.read(cx).dismissed.get())
        });
        assert_eq!(opened, vec![format!("f:{fs}")], "mouseup 应打开文件行");
        assert!(dismissed, "打开后面板应关闭（DismissEvent 发出）");

        let _ = std::fs::remove_file(&f);
    }
}
