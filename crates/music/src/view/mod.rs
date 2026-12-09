//! 音乐播放器全体 UI（Phase B）：`MusicView` 视图 + 布局 + 键盘 + 播放器接线。
//!
//! 视觉逐字复刻 `prototype-orbitrum-player-v1.html`（深紫暗色、三栏 + 底部播放栏、
//! 全屏浮层），调色板/渐变/图标都**自含于本 crate**（见 [`theme`]/[`icon`]），
//! 不依赖 `ui` 等其它 crate。播放逻辑全走 Phase A 的 [`crate::player::MusicPlayer`]，
//! 本模块只做 view：读取状态、派发播放器动作、渲染子视图。
//!
//! 布局：根 = flex 列 → 顶部 Windows 风格标题栏 36px（[`titlebar`]）+ `[侧栏 240 |
//! 主区 flex_1 | 右栏 320]`（flex 行）+ 底部播放栏 80px；`fs_open` 时在末尾挂全屏浮层
//! （absolute inset-0，最后子元素 → 绘制/命中最上，覆盖标题栏/三栏/底栏）。
//!
//! 驱动：`new` 起一个常驻 `cx.spawn` tick 循环（250ms）——① `player.tick` 消费 worker
//! 事件（Opened/Finished/Error，事件变化内部已 notify）；② toast 出现/过期各显式
//! `cx.notify()` 一次；③ 仅 **fs 打开 + 播放中** 才父按拍 `cx.notify()`（fs 进度/时间/整块
//! 尚在父内）。普通（非全屏）态父树稳态 **0 整树重绘**：歌词跟随（[`lyrics`] 双实例）、
//! 右栏 np 进度/时间（[`npbar`]）、底栏进度（[`bottom`]）、eq/黑胶动画（[`widgets`]）
//! 各自子视图自带心跳自 notify（K12：暂停/离树心跳空转，不持续重绘）。
//! 焦点：根 `track_focus` + `on_key_down` 处理全局快捷键（Space/←/→/Esc/F/1/2/3），
//! 搜索框持焦时让路（不抢输入键）。
//! 封面：`cover.rs` 解码同名 `.jpg/.png/.webp` 成 `RenderImage`（BGRA），本文件用
//! `covers` 缓存 + 懒加载（后台线程解码 → 主线程入缓存 + notify）；渲染位（全屏封面/
//! 正在播放/底栏缩略图/列表缩略图）一律先问 [`MusicView::cover_for`]，None 回退渐变。

pub mod theme;
mod bottom;
pub(super) mod buttons;
mod fullscreen;
mod icon;
mod lyrics;
mod main;
mod npbar;
mod right;
mod sidebar;
mod titlebar;
mod widgets;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, App, AnyElement, Bounds, ClickEvent, Context, Edges,
    Entity, EventEmitter, Focusable, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit,
    ParentElement as _, Pixels, Render, RenderImage, ScrollHandle, SharedString, Styled as _,
    StyledImage, Subscription, Window,
    anchored, deferred, div, img, point, px,
};
use gpui::AppContext as _;
// 原生文件夹对话框异步回主线程落地（`update_window_entity`）只存在于非测试构建的
// `cfg(not(test))` 块 → 门控导入防测试构建 unused_import 告警。
#[cfg(not(test))]
use gpui::VisualContext as _;

use crate::model::{RepeatMode, Track};
use crate::player::MusicPlayer;

/// 图标枚举 → 已着色/缩放元素（Slice2 迁移期桥）：本 crate 的 [`icon::MusicIcon`]（经
/// [`icon::IconView`]）与 `ui::icon::IconName`（经 [`ui::icon::Icon`]）二者同构——供「已迁
/// ui 的项 + 8 项仍留本地」同框渲染的 helper（bottom `bb_icon` / right `np_control` /
/// fullscreen `fs_ctrl`）泛型化使用，调用点差异仅枚举类型。三个 helper 均仍混合两种来源
/// （MusicIcon 剩 Play/Pause/Volume/Prev/Next + IconName），故暂保留两 impl。
pub(super) trait IntoIconElement {
    fn icon_element(self, size: Pixels, color: gpui::Hsla) -> AnyElement;
}

impl IntoIconElement for icon::MusicIcon {
    fn icon_element(self, size: Pixels, color: gpui::Hsla) -> AnyElement {
        icon::IconView::new(self)
            .size(size)
            .text_color(color)
            .into_any_element()
    }
}

impl IntoIconElement for ui::icon::IconName {
    fn icon_element(self, size: Pixels, color: gpui::Hsla) -> AnyElement {
        ui::icon::Icon::new(self)
            .size(size)
            .text_color(color)
            .into_any_element()
    }
}

/// 本机用户名（Windows `USERNAME` / *nix `USER` 环境变量；取不到回退「用户」）。
/// 侧栏用户卡 / 首页问候共用（不再写死「Koa」）。
pub(super) fn local_username() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "用户".into())
}

/// 用户名首字符（大写；空回退「U」）：用户卡头像字母。
pub(super) fn username_initial(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "U".into())
}

/// 侧栏主导航分区。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum MainSection {
    /// 首页（推荐 Mix + 热门歌曲表）。
    #[default]
    Home,
    /// 音乐库（按艺术家分组）。
    Library,
    /// 收藏（只列已收藏）。
    Liked,
    /// 最近播放（本次会话播放历史，最近先；切库/重开音乐模式清空）。
    Recent,
    /// 发现（艺术家网格 + 猜你喜欢 + 最近添加）。
    Discover,
    /// 私人电台（英雄卡 + 状态 + 开始/停止主钮）。
    Radio,
    /// 本地下载（全库按搜索词过滤的歌曲表）。
    Downloads,
    /// 歌单详情（`usize` = `mix_groups()` 下标）。
    Playlist(usize),
}

/// 右侧「正在播放」面板 tab。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RightTab {
    /// 歌曲（大封面 + 控制）。
    #[default]
    Song,
    Lyrics,
    Queue,
}

/// 视图本地状态（播放器状态在 [`MusicPlayer`] 里读）。
#[derive(Default)]
pub struct ViewState {
    /// 主导航分区（首页/音乐库/收藏/最近播放/发现/电台/本地下载/歌单详情）。
    pub section: MainSection,
    /// 右侧面板 tab（歌曲/歌词/队列）。
    pub right_tab: RightTab,
    /// 主区搜索词（输入即过滤）。
    pub search: String,
    /// 全屏浮层是否打开。
    pub fs_open: bool,
    /// 进度条悬停 x（窗口坐标；预留扩展）。
    #[allow(dead_code)]
    pub hover_x: Option<f32>,
    /// 导航「返回」占位（预留）。
    #[allow(dead_code)]
    pub back_off: bool,
    // ---- 进度条拖拽交互态（对齐视频 scrub 状态机，音频-only 适配） ----
    /// 进度条是否正在拖拽（左键按下未松开）。
    pub scrubbing: bool,
    /// 拖拽当前锁定的落点（秒）：逐 move 更新，松手按此收尾提交（「松手停在当前位置」）。
    pub scrub_target: f64,
    /// 本次拖拽已向 worker 真实 seek 过的落点：松手同落点不重复 seek（无杂音）。
    pub scrub_seeked: Option<f64>,
    /// 拖拽节流：上次真实 seek 的时刻（密集 move 防刷爆 worker/杂音，对齐视频
    /// `SCRUB_RETARGET_MS`）。节流窗口内每 move 只碰显示基准，不影响跟手。
    pub last_scrub_retarget: Option<Instant>,
}

/// 音乐视图事件（shell 订阅退出音乐模式 / 换肤写入全局偏好）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicEvent {
    /// 请求退出音乐模式（非全屏按 Esc 时发出）。
    ExitRequested,
    /// 用户换了音乐皮肤：携带新 skin id（`ui::theme::PRESETS` 预设 id 或
    /// [`MUSIC_SKIN_FOLLOW`]）。shell 订阅后写 `AppModel.music_skin` + persist_prefs
    /// （全站主题阶段①既有数据面，阶段③取色据此渲染）。
    MusicSkinChanged(&'static str),
}

/// 换肤「跟随全局」特殊 skin id：写进 `music_skin`。阶段③据此决定「音乐窗随全局皮肤」
/// （而非独立音乐预设渲染）；选独立的 `ui::theme::PRESETS` 预设 id 则用该预设。
const MUSIC_SKIN_FOLLOW: &'static str = "follow";

/// toast 常显时长（ms），原型 `.toast` 1.8s。
const TOAST_MS: Duration = Duration::from_millis(1800);

/// 常驻 tick 周期（ms）：进度刷新节拍（约束 ≤250ms 才 notify，防持续逐帧重绘）。
const TICK_INTERVAL_MS: u64 = 250;

/// 悬停提示显示延迟（ms）：悬停 ≥ 此值才弹名称浮层，防快速划过闪烁。
const TOOLTIP_SHOW_MS: u64 = 500;

/// tooltip 浮层与**按钮盒上缘**竖直间距（px）：`Anchor::BottomCenter` 锚在按钮盒上方
/// 该距离处（浮现在按钮正上方居中——按钮盒锚定，不依赖光标坐标）。
const TOOLTIP_GAP_PX: f32 = 10.0;

/// tooltip 的 deferred 绘制层优先级：高于普通 deferred/内容（对齐 video
/// `HOVER_TIME_LAYER_PRIORITY=120`），保证浮层绘制在 root 最上。
const TOOLTIP_LAYER_PRIORITY: usize = 120;

/// 音乐播放器全 UI 视图。
pub struct MusicView {
    /// 播放器实体（唯一状态源）。
    pub player: Entity<MusicPlayer>,
    /// 视图本地状态。
    pub state: ViewState,
    focus_handle: FocusHandle,
    /// 主区搜索输入框（`ui::InputState` 实体）。懒初始化：`InputState::new` 需
    /// `&mut Window` 而 `MusicView::new` 无 window，故首个 render 期在
    /// [`main::render_search_box`] 建立并订阅（见 `_search_sub`）。
    search_input: Option<Entity<ui::input::InputState>>,
    /// 搜索输入框事件订阅（`Change` → 同步 `state.search` 过滤主表；`Cancel`(Esc) →
    /// 清空搜索词；`Submit`(Enter) → 无既有提交语义）。
    _search_sub: Option<Subscription>,
    /// 中央 toast：`(文案, 出现时刻)`，超时由 tick/render 清理。
    toast: Option<(SharedString, Instant)>,
    /// 上次已向用户浮现的播放错误（防每次 tick 重复弹 toast）。
    last_error: Option<String>,
    /// 常驻 tick 循环句柄（view 销毁即取消）。
    _tick: Option<gpui::Task<()>>,
    // ---- 封面图像缓存（懒加载 + 库预取；后台解码 → 主线程入缓存） ----
    /// 已解码成功的封面（path → BGRA `RenderImage`，供渲染复用）。
    covers: HashMap<PathBuf, Arc<RenderImage>>,
    /// 正在解码的封面 path（防重复派发任务）。
    cover_loading: HashSet<PathBuf>,
    // ---- 可交互条（进度/音量）的窗口坐标盒（`ui::Slider::on_geometry` 每帧回写；
    //     旧 bounds_canvas「canvas prepaint 记录」已随 Wire-B2 退役） ----
    fs_progress: Rc<Cell<Bounds<Pixels>>>,
    fs_vol: Rc<Cell<Bounds<Pixels>>>,
    /// 全屏进度条**填充渐变**的实际绘制盒（`ui::Slider::on_geometry` 按 `geom.fill_end`
    /// 忠实重建：填充宽 = fill_end−左缘、高 5，拖拽中显示分数同步）：供「填充随播放位置
    /// 增长」回归断言（旧 gradient_cover_tracked canvas 高度曾塌缩 0 → 填充隐形，真机复报五）。
    fs_fill_box: Rc<Cell<Bounds<Pixels>>>,
    // ---- 悬停状态（hover 触发一次重绘即可，无需持续动画） ----
    hover_mix: Option<usize>,
    /// 全屏浮层当前悬停元素 id（按钮高亮/进度条圆点显示用；同一指针只有一个悬停）。
    fs_hover: Option<&'static str>,
    // ---- 悬停提示（共享 tooltip）：单一浮层，根末尾渲染，纯视觉不拦事件 ----
    /// 当前按钮悬停提示：`(文案, 出现时刻)`；渲染按 [`TOOLTIP_SHOW_MS`] 延迟显示。
    /// 离开时**仅当文案与本次钮相同才清空**——同一拍内「旧钮 false + 新钮 true」谁先
    /// 谁后都收敛到新钮（换钮顺序无关）。
    tip: Option<(&'static str, Instant)>,
    /// 当前悬停按钮的窗口坐标盒（由 [`Self::tip_boxes`] 在悬停进入/换钮时拷入）：
    /// tooltip 按它锚定（不再依赖光标坐标——真机 `ev.position`/`cursor_pos` 不可靠，
    /// 曾致提示钉在固定错误位置）。
    tip_box: Option<Bounds<Pixels>>,
    /// 各悬停按钮的窗口坐标盒记录（id → cell）：按钮元素上挂 `theme::bounds_canvas`
    /// prepaint 写入（全屏 seek/音量条同款真机已验证机制）。per-id 隔离——fs 开/关、
    /// tab 切换下不同元素各写各的 cell，互不覆盖。
    tip_boxes: HashMap<&'static str, Rc<Cell<Bounds<Pixels>>>>,
    // ---- 歌词面板滚动（可滚浏览全部 + 自动跟随当前句）——已拆独立子视图 [lyrics] ----
    /// 右侧「歌词」tab 子视图实例（id 前缀 `lyrics-r`；fs 打开/非歌词 tab 时上树由父决定，
    /// 心跳仅在可见时自 notify——详情见 [`lyrics::LyricsView`]）。
    lyrics_right: Entity<lyrics::LyricsView>,
    /// 全屏浮层歌词子视图实例（id 前缀 `lyrics-f`）。
    lyrics_fs: Entity<lyrics::LyricsView>,
    /// 右栏「正在播放」卡进度/时间子视图（见 [`npbar::NpBarView`]）。
    np_bar: Entity<npbar::NpBarView>,
    // ---- 主区列表虚拟化（性能优化第二步）：可视窗行 + 显示模型缓存 ----
    /// 主区列表滚动句柄（Library/Liked/Home 单一活跃滚动容器共用；`track_scroll` 绑定、
    /// 偏移驱动可见行窗——见 `main::MainList::visible_range`）。
    main_scroll: ScrollHandle,
    /// Home「我的推荐」Mix 卡横滑滚动句柄：`track_scroll` 绑定行内 `#music-mix-scroll`，
    /// **持久化横滚位置**——HomeMixRow 虚拟行滚出再滚回不丢；竖向滚轮经 `overflow_x_scroll`
    /// 原生转横向写回此句柄，行壳 `stop_propagation` 阻止整页竖向滚（见 `main::home_mix_row`）。
    main_mix_scroll: ScrollHandle,
    /// 发现页「猜你喜欢」横滑滚动句柄：`track_scroll` 绑定行内 `#discover-guess-scroll`，
    /// 持久化横滚位置（虚拟行滚出再滚回不丢；与最近添加行各自独立，互不串位）。
    main_guess_scroll: ScrollHandle,
    /// 发现页「最近添加」横滑滚动句柄：`track_scroll` 绑定行内 `#discover-recent-scroll`。
    main_recent_scroll: ScrollHandle,
    /// 右栏「队列」tab 独立滚动句柄（`track_scroll` 绑定队列列表滚动容器 `#music-queue-scroll`）：
    /// 队列虚拟化——整树重渲只物化可视窗（±缓冲）行，避免 O(N) 全量 `to_vec()`+全量物化。
    queue_scroll: ScrollHandle,
    /// 主区「过滤/分组显示模型」缓存（`(分区, 搜索词)` → `(库变更计数, Rc<显示模型>)`）：
    /// 同一搜索词且 `player.mutation()` 不变则复用——消除每帧重过滤 + `Vec<Track>` 深克隆。
    main_list_cache: HashMap<(MainSection, String), (u64, Rc<main::MainList>)>,
    // ---- 主区列表滚动条（迁移到 `ui::Scrollbar` Auto；见 `main::main_scrollbar`）----
    /// 主区列表滚动条「是否可见」**只读快照槽**：`ui::Scrollbar` 组件 prepaint 回写 `!hidden`
    /// （Auto 判定唯一事实源在组件内，空闲自动隐藏/重绘由组件定时器驱动；本槽只作测试/
    /// 调试观测，不回写）。
    main_sb_shown: Rc<Cell<bool>>,
    // ---- 高频重绘热区 → 纯展示子视图（性能优化第三步）：动画 notify 只落子视图 ----
    /// 主区「当前播放行」均衡器动画子视图（动画每帧只 notify 它，不再带动父整树）。
    eq_main: Entity<widgets::EqBarsView>,
    /// 右栏队列「当前项」均衡器动画子视图（与主区实例前缀隔离、互不干扰）。
    eq_queue: Entity<widgets::EqBarsView>,
    /// 右栏「正在播放」大封面黑胶三圈子视图（np-art）。
    vinyl_np: Entity<widgets::VinylView>,
    /// 全屏封面黑胶三圈子视图（fs cover；与 np 实例前缀隔离）。
    vinyl_fs: Entity<widgets::VinylView>,
    /// 换肤子菜单是否展开（设置按钮下载 toggle；与 `skin_menu` 槽位同生同灭）。
    skin_menu_open: bool,
    /// 换肤子菜单槽位（`ui::menu::PopupMenu` 实体 + 关闭订阅 + 窗口锚点）。
    skin_menu: ui::menu::MenuSlot,
    /// 独立「设置」弹层是否展开（与换肤 `skin_menu` 分开；含音乐库目录设置）。
    settings_menu_open: bool,
    /// 独立「设置」弹层槽位（`ui::menu::PopupMenu` 实体 + 关闭订阅 + 窗口锚点）。
    settings_menu: ui::menu::MenuSlot,
    /// 当前音乐皮肤 id（`ui::theme::PRESETS` 预设或 [`MUSIC_SKIN_FOLLOW`]，默认 "music"）。
    /// 换肤菜单 ✓ 的本地事实源：启动读 `UserPrefs::music_skin`；选择时更新并随
    /// [`MusicEvent::MusicSkinChanged`] 通知 shell 写 AppModel + persist（阶段③取色据此）。
    music_skin: String,
    /// 底栏子视图（B 段）：整块底部播放栏拆出——自带进度心跳 + 交互回父 + tooltip 回父。
    bottom_bar: Entity<bottom::BottomBarView>,
}

/// 进度条拖拽真实 seek 节流（ms）：与视频查看器同量级；节流窗口内只更新显示基准
/// （`set_seek_base` 即时跟手），真实 codec.seek + flush 降到节流粒度，防拖拽刷爆 worker/杂音。
const SCRUB_RETARGET_MS: u64 = 60;

impl MusicView {
    /// 新建音乐视图：建焦点句柄 + 起常驻 tick 循环（不在此 bind keys——根部
    /// `on_key_down` 统一处理全局快捷键）。
    pub fn new(player: Entity<MusicPlayer>, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let task = cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TICK_INTERVAL_MS))
                    .await;
                let _ = weak.update(cx, |this, cx| this.on_tick(cx));
            }
        });
        // 子视图各持一份播放器句柄（只读态；父字段移走 player 后不可再借用，先克隆）。
        let player_for_views = player.clone();
        // 底栏回父交互/tooltip 用：父视图弱柄（WeakEntity 防循环引用）。
        let parent_weak = cx.weak_entity();
        // 音乐皮肤初始值：读已持久化偏好（测试构建屏蔽真实配置——config 依赖编译不受其
        // 自身 cfg!(test) 门控，与 `load_default_dir`/`player.rs::prefs` 同款 K8 姿势）。
        let music_skin = if cfg!(test) {
            config::user::UserPrefs::default().music_skin
        } else {
            config::user::UserPrefs::load().music_skin
        };
        // ③-2：启动即把当前皮肤登记进进程级皮肤缓存（渲染唯一真相 = MusicSkin，由
        // UserPrefs/AppModel 喂）——取色函数据此渲染，默认 "music" = 原型逐字节、
        // "follow" 随全局主题。选择时经 `choose_music_skin` 再同步；局限：音乐窗口在
        // 「设置导入」期间已打开时本地 `music_skin`（菜单 ✓）不会随导入重绘——已知
        // （重启即按新偏好同步）；music crate 无 AppModel 访问，不在此扩大重同步。
        theme::MusicSkin::set(&music_skin, cx);
        Self {
            player,
            state: ViewState::default(),
            focus_handle: cx.focus_handle(),
            search_input: None,
            _search_sub: None,
            toast: None,
            last_error: None,
            _tick: Some(task),
            fs_progress: Rc::new(Cell::new(Bounds::default())),
            fs_vol: Rc::new(Cell::new(Bounds::default())),
            fs_fill_box: Rc::new(Cell::new(Bounds::default())),
            hover_mix: None,
            fs_hover: None,
            tip: None,
            tip_box: None,
            tip_boxes: HashMap::new(),
            covers: HashMap::new(),
            cover_loading: HashSet::new(),
            main_scroll: ScrollHandle::new(),
            main_mix_scroll: ScrollHandle::new(),
            main_guess_scroll: ScrollHandle::new(),
            main_recent_scroll: ScrollHandle::new(),
            queue_scroll: ScrollHandle::new(),
            main_list_cache: HashMap::new(),
            main_sb_shown: Rc::new(Cell::new(false)),
            eq_main: cx.new(|_| widgets::EqBarsView::new(player_for_views.clone(), "row-current")),
            eq_queue: cx.new(|_| widgets::EqBarsView::new(player_for_views.clone(), "queue-current")),
            vinyl_np: cx
                .new(|_| {
                    widgets::VinylView::new(player_for_views.clone(), right::ART_PX)
                        .ring(0.70, Duration::from_secs(8), false, "np-vinyl-1")
                        .ring(0.50, Duration::from_secs(8), false, "np-vinyl-2")
                        .ring(0.30, Duration::from_secs(8), false, "np-vinyl-3")
                }),
            vinyl_fs: cx
                .new(|_| {
                    widgets::VinylView::new(player_for_views.clone(), fullscreen::FS_COVER_PX)
                        .ring(0.80, Duration::from_secs(12), false, "fsv-a")
                        .ring(0.55, Duration::from_secs(9), true, "fsv-b")
                        .ring(0.30, Duration::from_secs(7), false, "fsv-c")
                }),
            // 音乐皮肤当前值（本地 ✓ 事实源）：`choose_music_skin` 更新并通知 shell；
            // ③-2 起渲染唯一真相 = `MusicSkin` 缓存（本字段仅供菜单 ✓ + 初始默认）。
            music_skin,
            skin_menu_open: false,
            skin_menu: ui::menu::MenuSlot::default(),
            settings_menu_open: false,
            settings_menu: ui::menu::MenuSlot::default(),
            bottom_bar: cx.new(|cx| {
                bottom::BottomBarView::new(player_for_views.clone(), parent_weak.clone(), cx)
            }),
            // 歌词双实例（右栏/全屏各自 ScrollHandle，互不钳位）+ 右栏 np 进度子视图：
            // 进入上树/离树由 render 注入 visible，心跳只在可见且播放时自 notify。
            lyrics_right: cx
                .new(|cx| lyrics::LyricsView::new(player_for_views.clone(), "lyrics-r", cx)),
            lyrics_fs: cx
                .new(|cx| lyrics::LyricsView::new(player_for_views.clone(), "lyrics-f", cx)),
            np_bar: cx.new(|cx| npbar::NpBarView::new(player_for_views.clone(), parent_weak.clone(), cx)),
        }
    }

    /// 全屏元素悬停统一处理：既更新 `fs_hover`（高亮/进度圆点）也更新悬停提示
    /// （名称浮层）。`name=None` 的元素（如进度条）只管理高亮、不弹提示；离开动作
    /// 由「前一个钮」的 leave 触发清空，故移到无色区/进度条时不会残留上次的浮层。
    pub(super) fn set_fs_hover_and_tip(
        &mut self,
        id: &'static str,
        name: Option<&'static str>,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        self.fs_hover = if hovered { Some(id) } else { None };
        match (hovered, name) {
            (true, Some(n)) => {
                self.tip = Some((n, cx.background_executor().now()));
                self.tip_box = self.tip_boxes.get(id).map(|c| c.get());
                self.schedule_tooltip_flush(cx);
            }
            // 离开只清「本元素自己」的提示（换钮同一拍 false/true 顺序无关）。
            (false, Some(n)) if self.tip.is_some_and(|(l, _)| l == n) => {
                self.tip = None;
                self.tip_box = None;
            }
            _ => {}
        }
        cx.notify();
    }

    /// 进入悬停后安排一次性延迟 notify：render 只在 notify 时重跑，暂停/空闲（无 tick
    /// notify）时仅靠悬停那一帧 notify 无法让 500ms 后的浮层绘出——到点校验仍未离开/
    /// 换钮（`tip` 仍与进入时刻一致）才 `cx.notify()` 渲染浮层；已离开/换钮则
    /// 校验失败 → 零多余重绘。
    fn schedule_tooltip_flush(&self, cx: &mut Context<Self>) {
        let Some(entered) = self.tip else {
            return;
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOOLTIP_SHOW_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.tip == Some(entered) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 按钮悬停提示通用监听工厂：进入/换钮 → `tip = Some((名称, 出现时刻))` 并把该按钮
    /// 的窗口盒拷入 `tip_box`（从 [`Self::tip_boxes`] 按 `id` 取——tooltip 锚定按钮盒，
    /// 不再依赖光标）；离开 → 若当前提示正是本钮文案则清空（同一拍「旧钮 false + 新钮
    /// true」顺序无关，收敛到新钮）。返回可直接传给 `.on_hover` 的监听器。时刻用
    /// `background_executor()` 的时钟（测试 `advance_clock` 可精确控制 [`TOOLTIP_SHOW_MS`]
    /// 延迟判定）。
    pub(super) fn hover_tip_listener(
        &mut self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: &'static str,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut MusicView, hovered: &bool, _w, cx| {
            if *hovered {
                this.tip = Some((label, cx.background_executor().now()));
                this.tip_box = this.tip_boxes.get(id).map(|c| c.get());
                this.schedule_tooltip_flush(cx);
            } else if this.tip.is_some_and(|(l, _)| l == label) {
                this.tip = None;
                this.tip_box = None;
            }
            cx.notify();
        })
    }

    /// 取某按钮的窗口盒记录 cell（懒建；per-id 隔离：不同元素各写各 cell，互不覆盖）。
    pub(super) fn tip_box_cell(&mut self, id: &'static str) -> Rc<Cell<Bounds<Pixels>>> {
        self.tip_boxes
            .entry(id)
            .or_insert_with(|| Rc::new(Cell::new(Bounds::default())))
            .clone()
    }

    /// tooltip 是否应显示（悬停已过 [`TOOLTIP_SHOW_MS`] 延迟）。render 与测试共用同一判定。
    pub(super) fn hover_tip_visible(&self, cx: &Context<Self>) -> bool {
        let Some((_, at)) = &self.tip else {
            return false;
        };
        cx.background_executor()
            .now()
            .duration_since(*at)
            >= Duration::from_millis(TOOLTIP_SHOW_MS)
    }

    /// 共享悬停提示浮层（root 末尾子元素 → 绘制在 toast 之后的独立 deferred 层 = 最上）：
    /// `tip` 存在、悬停已过 [`TOOLTIP_SHOW_MS`] 且 `tip_box` 有值 → 在**按钮盒上方**
    /// [`TOOLTIP_GAP_PX`] 处分层浮出小药丸（`Anchor::BottomCenter` 锚点 = 浮层底边中点，
    /// 横贴按钮盒水平中点、竖在按钮盒上缘之上——「浮现在按钮旁边」）。
    ///
    /// 定位用 `deferred(anchored()).position(窗口坐标)`（AGENTS §7 姿势，video
    /// `hover_time_float` 同款）：`tip_box` 是悬停按钮经 `theme::bounds_canvas` 记录的
    /// **窗口坐标盒**（prepaint 写入；与全屏 seek/音量条点拖同一套真机已验证机制），
    /// **彻底不再依赖光标**——真机 `cursor_pos`/`ev.position` 不可靠（音乐视图嵌 shell
    /// 编辑器内、事件坐标漂移 → 提示钉在固定错误位置，用户三连复报）。纯视觉：无鼠标
    /// 监听（不拦点击/滚轮）、不进焦点、不 stop_propagation。
    fn render_tooltip(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.hover_tip_visible(cx) {
            return div().into_any_element();
        }
        let Some((tip, _)) = self.tip else {
            return div().into_any_element();
        };
        let Some(b) = self.tip_box else {
            return div().into_any_element();
        };
        // 锚点 = 浮层底边中点：横贴按钮盒水平中点、竖在按钮上缘之上 GAP 处。
        let pos = point(
            b.center().x,
            px(b.origin.y.as_f32() - TOOLTIP_GAP_PX),
        );
        let pill = div()
            .debug_selector(|| "music-tooltip".into())
            .px(px(9.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(theme::glass())
            .border_1()
            .border_color(theme::border())
            // B 类保留：音乐皮肤面装饰投影（黑中性，亮暗无分档；③ 已 skin-aware，不随全局 card_shadow）。
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(2.), gpui::black().opacity(0.4))
                    .blur_radius(px(8.)),
            ])
            .text_size(px(11.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme::text())
            .child(tip.to_string());
        deferred(
            anchored()
                .anchor(Anchor::BottomCenter)
                .position(pos)
                .snap_to_window_with_margin(Edges::all(px(6.)))
                .child(pill),
        )
        .with_priority(TOOLTIP_LAYER_PRIORITY)
        .into_any_element()
    }

    /// 常驻 tick（250ms）：消费 worker 事件（内部已 notify）+ 播放中（fs）刷新 + toast
    /// 过期清理。歌词跟随/右栏 np 进度/时间已拆进各自子视图心跳——普通（非全屏）态父
    /// 树稳态不 notify → 0 整树重绘；仅 fs 打开（进度/时间/整块仍在父内）才父按拍重绘。
    fn on_tick(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |p, cx| p.tick(cx));
        // 播放中周期持久化（位置 → 偏好 + flush）：每 ~5s 一次「脏则 flush」，防抖合并
        // 防逐帧写盘（K11）。事件驱动点（暂停/停止/seek/切歌/Esc 退出）已即时落盘。
        self.player.update(cx, |p, cx| p.persist_progress_periodic(cx));
        // 封面懒加载 + 库预取：每拍扫描库缺失封面的曲目派解码任务（幂等；58 首每 250ms
        // 查 HashSet 开销可忽略）。不用一次性 latch——「库晚于首次 tick 才 load / 事后放图」
        // 时旧实现预取空转 + latch 卡死，封面永不呈现（K29 类）。
        self.ensure_library_covers(cx);
        // 播放错误浮现（如缺 media_ffmpeg.dll / 打开失败）：仅在错误值**变化**时弹一次
        // toast，避免每拍重复；错误清除后记录复位（下次再错能再弹）。**错误出现那拍显式
        // notify**——删掉「playing||toast」整树 notify 后，toast 出现必须自驱动重绘。
        let err = self.player.read(cx).error().map(ToString::to_string);
        if err.as_deref() != self.last_error.as_deref() {
            self.last_error = err.clone();
            if let Some(e) = err {
                self.toast = Some((
                    format!("播放失败：{e}").into(),
                    cx.background_executor().now(),
                ));
                cx.notify();
            }
        }
        // toast 过期：清掉（**显式 notify 一次**让 toast 消失当拍重绘，不能只靠 render 兜底）。
        // 时间戳用 background_executor 时钟（与 tooltip/歌词同款）——测试 advance_clock 可控。
        let toast_expired = self
            .toast
            .as_ref()
            .is_some_and(|(_, at)| cx.background_executor().now().duration_since(*at) >= TOAST_MS);
        if toast_expired {
            self.toast = None;
            cx.notify();
        }
        // 仅 fs 打开 + 播放中才父按拍重绘：fs 进度/时间/整块显示尚在父内（普通态 0 重建——
        // 歌词与右栏 np 进度各有子视图心跳）。
        if self.player.read(cx).playing() && self.state.fs_open {
            cx.notify();
        }
    }

    // ---- 封面图像懒加载（解码在后台线程；渲染只读缓存，None 回退渐变） ----

    /// 懒加载某曲封面：未缓存/未在途 → 派后台解码任务（幂等，`cover_loading` 防重）。
    /// 任务必须 `.detach()`：gpui `Task` 句柄 drop 即取消 future——旧实现 `let _ =
    /// cx.spawn(...)` 把任务当场取消（`cover_loading` 卡死、封面永不入缓存，真机三处
    /// 全渐变占位的根因）。解码放 `background_executor`（240ms 级大图不卡主线程），
    /// 完成后回主线程入缓存 + notify。
    fn spawn_cover_decode(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.covers.contains_key(path) || self.cover_loading.contains(path) {
            return;
        }
        self.cover_loading.insert(path.to_path_buf());
        let weak = cx.weak_entity();
        let p = path.to_path_buf();
        let p2 = p.clone();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::cover::cover_from_file(&p) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.cover_loading.remove(&p2);
                if let Ok(render) = result {
                    this.covers.insert(p2.clone(), render);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 纯读：某曲封面位图（None = 无封面/尚未就绪，渲染回退渐变）。
    pub(super) fn cover_for(&self, path: Option<&Path>) -> Option<Arc<RenderImage>> {
        let path = path?;
        self.covers.get(path).cloned()
    }

    /// 当前播放曲目的封面（None = 无封面/尚未就绪）。
    pub(super) fn cover_for_current(&mut self, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let path = self
            .player
            .read(cx)
            .current_track()
            .and_then(|t| t.cover_path.clone());
        self.cover_for(path.as_deref())
    }

    /// 每 tick 扫描全库「缺失封面」的曲目并派解码任务（预取 + 当前曲兜底合一）：
    /// 已在缓存 / 已在途的跳过；新曲、换目录（`load_dir` 重扫）、事后放图都能在下一拍补上。
    /// 58 首 × HashSet contains_key 每 250ms 开销可忽略，不做一次性 latch。
    fn ensure_library_covers(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .player
            .read(cx)
            .library()
            .iter()
            .filter_map(|t| t.cover_path.clone())
            .filter(|p| !self.covers.contains_key(p) && !self.cover_loading.contains(p))
            .collect();
        for p in paths {
            self.spawn_cover_decode(&p, cx);
        }
    }

    /// 通用封面渲染：有图 → 铺满的 `img`（`ObjectFit::Cover`）；无图 → `fallback`。
    pub(super) fn render_cover_or(
        &self,
        cover: Option<Arc<RenderImage>>,
        fallback: AnyElement,
    ) -> AnyElement {
        match cover {
            Some(render) => div()
                .size_full()
                .child(
                    img(gpui::ImageSource::Render(render))
                        .object_fit(ObjectFit::Cover)
                        .w_full()
                        .h_full(),
                )
                .into_any_element(),
            None => fallback,
        }
    }

    /// 先聚焦根（任意在 view 内点按都回焦点，除搜索框本身——其 `stop_propagation`；
    /// 换肤菜单展开期间**不抢焦**——菜单内 mousedown 由 `ui::menu` 消费，root 若抢焦会让
    /// 菜单失焦（键盘导航/ Esc 关闭失效）；菜单关闭时 dismiss 会把焦点归还 root）。
    fn on_root_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 换肤/设置弹层展开期间不抢焦：菜单内 mousedown 由 `ui::menu` 消费，root 若抢焦会让
        // 菜单失焦（键盘导航/ Esc 关闭失效）；菜单关闭时 dismiss 会把焦点归还 root。
        if ev.button == MouseButton::Left && !self.skin_menu_open && !self.settings_menu_open {
            self.focus_handle.focus(window, cx);
        }
    }

    /// 全局快捷键（root `on_key_down`；搜索框持焦时让路）。`stop_propagation` 防漏给
    /// 下层（编辑器等外部）。
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .search_input
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
        {
            return; // 输入框持焦：全局快捷键放行（输入键由 InputState 自处理）
        }
        match e.keystroke.key.as_str() {
            "space" => self.toggle_play(cx),
            "left" => self.player.update(cx, |p, cx| p.prev(cx)),
            "right" => self.player.update(cx, |p, cx| p.next(cx)),
            "escape" => {
                if self.skin_menu_open {
                    // 换肤菜单展开：Esc 只关菜单（不退出音乐模式——即便焦点落回 root）。
                    self.close_skin_menu(cx);
                } else if self.settings_menu_open {
                    // 设置弹层展开：Esc 只关弹层（不退出音乐模式）。
                    self.close_settings_menu(cx);
                } else if self.state.fs_open {
                    self.exit_fullscreen(cx);
                } else {
                    // 退出音乐模式：把当前播放位置写入偏好并 flush（Esc 退出是一致性落盘点；
                    // Ctrl+M 退出由 on_tick 周期 flush ≤5s 兜底）。
                    self.player.update(cx, |p, _| p.save_progress_and_flush());
                    cx.emit(MusicEvent::ExitRequested);
                }
            }
            "f" => self.toggle_fs(cx),
            "1" => self.set_section(MainSection::Home, cx),
            "2" => self.set_section(MainSection::Library, cx),
            "3" => self.set_section(MainSection::Liked, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 标题栏「← 返回」按钮：退出音乐模式（与 Esc 同链路——保存当前播放位置并 flush +
    /// 发 `MusicEvent::ExitRequested`，shell 订阅者据此关闭音乐模式并还原前视图）。
    /// 与根 `on_key` 的 Esc 分支共用同一退出语义，保证两条入口行为一致。
    pub(super) fn on_back(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.player.update(cx, |p, _| p.save_progress_and_flush());
        cx.emit(MusicEvent::ExitRequested);
    }

    // ---- 对外访问器 ----
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// 中央 toast（1.8s 自动消失）。时间戳走 `background_executor` 时钟（与 tooltip/歌词
    /// 同款）：生产恒等于 `Instant::now()`，测试 `advance_clock` 精确控过期判定。
    pub fn toast_msg(&mut self, s: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some((s.into().into(), cx.background_executor().now()));
    }

    // ---- 换肤子菜单（阶段②：写选择进 music_skin + persist；取色渲染在阶段③接入） ----

    /// 当前音乐皮肤 id（默认 "music"；未知 id 原样保留——✓ 只在 PRESETS / follow 匹配时亮）。
    pub fn current_music_skin(&self) -> &str {
        &self.music_skin
    }

    /// 换肤选择（换肤菜单项回调）：写本地 ✓ 事实源 + 通知 shell 写 AppModel.music_skin
    /// + persist（`MusicEvent::MusicSkinChanged`；shell 订阅后落盘，当前值 ✓ 即时移位）。
    fn choose_music_skin(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.music_skin == id {
            return;
        }
        self.music_skin = id.to_string();
        // ③-2：换肤即时渲染——把选择同步进进程级皮肤缓存（渲染唯一真相），下一重绘
        // 各取色函数即读新值；再发事件通知 shell 写 AppModel.music_skin + persist。
        theme::MusicSkin::set(id, cx);
        cx.emit(MusicEvent::MusicSkinChanged(id));
        cx.notify();
    }

    /// 设置按钮 toggle（ui::menu::Dropdown 同款 mousedown toggle）：开/关换肤子菜单。
    pub(super) fn toggle_skin_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.skin_menu_open {
            self.close_skin_menu(cx);
        } else {
            self.open_skin_menu(window, cx);
        }
    }

    /// 打开换肤子菜单：设置按钮左下锚定 `ui::menu` 列表（跟随全局 + 分隔 + 全部预设，当前 ✓）。
    fn open_skin_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 设置按钮窗口盒（`theme::bounds_canvas` prepaint 写入）；尚未记录 → 本拍不开
        //（首帧渲染后盒已写，再点即开）。
        let Some(b) = self
            .tip_boxes
            .get("music-settings")
            .map(|c| c.get())
            .filter(|b| b.size.width > px(0.))
        else {
            return;
        };
        let pos = point(b.origin.x, b.origin.y + b.size.height);
        let weak = cx.weak_entity();
        let items = self.skin_menu_items(&weak);
        let (menu, sub) = ui::menu::spawn_context_menu(
            window,
            cx,
            move |menu, _window, _cx| {
                let mut menu = menu;
                for item in items {
                    menu = menu.item(item);
                }
                menu
            },
            |this, emitter, cx| {
                // Dismiss（Esc / 点击外 / 非 keep_open 选择）→ 清槽 + 关闭标志。
                // 身份校验（对照 emitter）防旧菜单的迟到关闭误清新菜单。
                if this.skin_menu.entity.as_ref() == Some(emitter) {
                    this.skin_menu_open = false;
                    this.skin_menu.clear();
                    cx.notify();
                }
            },
        );
        let weak_menu = menu.downgrade();
        self.skin_menu.pos = Some(pos);
        self.skin_menu.entity = Some(menu);
        self.skin_menu.sub = Some(sub);
        self.skin_menu_open = true;
        // 帧重建会把焦点带回 view root（`notify` 触发重绘后 root 的 track_focus 重新挂树，
        // 曾致 Esc/方向键走 root 而非菜单）→ 本拍末经窗口句柄重聚焦菜单，保证键盘导航
        //（↑↓/Enter/Esc）落在菜单上。task 改代码后立即 poll（`run_until_parked` 即执行）。
        let win = window.window_handle();
        cx.spawn(async move |_, cx| {
            if let Some(menu) = weak_menu.upgrade() {
                let _ = cx.update(|app| {
                    app.update_window(win, |_view, window, app| {
                        window.focus(&menu.read(app).focus_handle(app), app);
                    })
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// 关闭换肤菜单：清展开标志 + 槽位（菜单自身 DismissEvent 侧 `on_dismiss` 也会清一次，
    /// 幂等）。root Esc 分支 / 设置钮 toggle 共用。
    fn close_skin_menu(&mut self, cx: &mut Context<Self>) {
        if self.skin_menu_open {
            self.skin_menu_open = false;
            self.skin_menu.clear();
            cx.notify();
        }
    }

    /// 换肤菜单条目：跟随全局 + 分隔线 + 全部预设（`ui::theme::PRESETS`，当前 `music_skin` ✓）。
    fn skin_menu_items(&self, weak: &gpui::WeakEntity<Self>) -> Vec<ui::menu::PopupMenuItem> {
        let mut items = Vec::with_capacity(ui::theme::PRESETS.len() + 2);
        items.push(Self::skin_choice_item(weak.clone(), MUSIC_SKIN_FOLLOW, "跟随全局"));
        items.push(ui::menu::PopupMenuItem::separator());
        for preset in ui::theme::PRESETS {
            items.push(Self::skin_choice_item(weak.clone(), preset.id, preset.name));
        }
        items
    }

    /// 换肤单项：当前选中前导 ✓（shell「主题…」预设项同款样式；✓ 独立元素定宽对齐）；点击
    /// → [`Self::choose_music_skin`]（更新 + 事件 + persist，`keep_open` → 菜单保持展开、
    /// ✓ 即时移位）。
    fn skin_choice_item(
        weak: gpui::WeakEntity<Self>,
        id: &'static str,
        name: &'static str,
    ) -> ui::menu::PopupMenuItem {
        let weak2 = weak.clone();
        ui::menu::PopupMenuItem::element(move |_, cx| {
            let checked = weak
                .upgrade()
                .map(|e| e.read(cx).music_skin == id)
                .unwrap_or(false);
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(18.)).child(if checked { "✓" } else { "" }))
                .child(name)
                .debug_selector(move || format!("music-skin-{id}").into())
                .into_any_element()
        })
        .keep_open()
        .on_click(move |_, _window, cx| {
            let _ = weak2.update(cx, |this, cx| this.choose_music_skin(id, cx));
        })
    }

    // ---- 独立「设置」弹层（音乐库目录设置；与换肤 `skin_menu` 分开） ----

    /// 设置按钮 toggle（同换肤 `toggle_skin_menu` 的 mousedown toggle 姿势）。
    pub(super) fn toggle_settings_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_menu_open {
            self.close_settings_menu(cx);
        } else {
            self.open_settings_menu(window, cx);
        }
    }

    /// 打开设置弹层：设置按钮左下锚定 `ui::menu` 列表（镜像 [`Self::open_skin_menu`] 姿势）。
    fn open_settings_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self
            .tip_boxes
            .get("music-settings-menu")
            .map(|c| c.get())
            .filter(|b| b.size.width > px(0.))
        else {
            return;
        };
        let pos = point(b.origin.x, b.origin.y + b.size.height);
        let weak = cx.weak_entity();
        let items = self.settings_menu_items(&weak);
        let (menu, sub) = ui::menu::spawn_context_menu(
            window,
            cx,
            move |menu, _window, _cx| {
                let mut menu = menu;
                for item in items {
                    menu = menu.item(item);
                }
                menu
            },
            |this, emitter, cx| {
                if this.settings_menu.entity.as_ref() == Some(emitter) {
                    this.settings_menu_open = false;
                    this.settings_menu.clear();
                    cx.notify();
                }
            },
        );
        let weak_menu = menu.downgrade();
        self.settings_menu.pos = Some(pos);
        self.settings_menu.entity = Some(menu);
        self.settings_menu.sub = Some(sub);
        self.settings_menu_open = true;
        let win = window.window_handle();
        cx.spawn(async move |_, cx| {
            if let Some(menu) = weak_menu.upgrade() {
                let _ = cx.update(|app| {
                    app.update_window(win, |_view, window, app| {
                        window.focus(&menu.read(app).focus_handle(app), app);
                    })
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// 关闭设置弹层（root Esc 分支 / 设置钮 toggle 共用；幂等）。
    fn close_settings_menu(&mut self, cx: &mut Context<Self>) {
        if self.settings_menu_open {
            self.settings_menu_open = false;
            self.settings_menu.clear();
            cx.notify();
        }
    }

    /// 设置弹层条目：组标题「音乐库目录」+ 分隔线 + 当前目录只读行 + 「选择目录…」。
    fn settings_menu_items(&self, weak: &gpui::WeakEntity<Self>) -> Vec<ui::menu::PopupMenuItem> {
        let mut items = Vec::with_capacity(4);
        items.push(ui::menu::PopupMenuItem::element(|_, _cx| {
            div()
                .px(px(2.))
                .text_color(theme::text3())
                .child("音乐库目录")
                .debug_selector(|| "music-settings-title".into())
                .into_any_element()
        }));
        items.push(ui::menu::PopupMenuItem::separator());
        items.push(Self::settings_dir_row_item(weak.clone()));
        items.push(Self::pick_music_dir_item(weak.clone()));
        items
    }

    /// 当前音乐库目录只读行：显示 `player.dir()`（已提交扫描目录；尚未装载 → 占位文案）。
    fn settings_dir_row_item(weak: gpui::WeakEntity<Self>) -> ui::menu::PopupMenuItem {
        ui::menu::PopupMenuItem::element(move |_, cx| {
            let dir = weak
                .upgrade()
                .and_then(|e| {
                    let e = e.read(cx);
                    e.player.read(cx).dir().map(|d| d.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "（未载入）".to_string());
            div()
                .px(px(2.))
                .max_w(px(320.))
                .text_color(theme::text2())
                .child(SharedString::from(dir))
                .debug_selector(|| "music-settings-dir".into())
                .into_any_element()
        })
    }

    /// 「选择目录…」项：非 keep_open（点击后菜单关闭）；handler 内 `#[cfg(not(test))]` 弹
    /// 原生文件夹对话框（K167：`rfd::AsyncFileDialog` 后台异步 + `window.spawn` 回主线程
    /// 落地，禁同步阻塞）。测试构建不弹框（弱柄参数不消费，无副作用）——测试直喂 PathBuf
    /// 调 [`Self::apply_music_dir`]。
    fn pick_music_dir_item(_weak: gpui::WeakEntity<Self>) -> ui::menu::PopupMenuItem {
        ui::menu::PopupMenuItem::element(move |_, _cx| {
            div()
                .px(px(2.))
                .text_color(theme::text())
                .child("选择目录…")
                .debug_selector(|| "music-settings-pick-dir".into())
                .into_any_element()
        })
        .on_click(move |_, _window, _app| {
            #[cfg(not(test))]
            {
                let weak = _weak.clone();
                _window
                    .spawn(_app, async move |cx| {
                        let Some(dir) = rfd::AsyncFileDialog::new()
                            .set_title("选择音乐库目录")
                            .pick_folder()
                            .await
                        else {
                            return; // 取消：无操作
                        };
                        let path = dir.path().to_path_buf();
                        if let Some(view) = weak.upgrade() {
                            let _ = cx.update_window_entity(&view, |this, _window, cx| {
                                this.apply_music_dir(path, cx);
                            });
                        }
                    })
                    .detach();
            }
        })
    }

    /// 应用新音乐库目录（设置弹层「选择目录…」选定后 / 测试直喂 PathBuf 调用）：立即
    /// 重扫替换音乐库（不打断播放、`scan_gen` 防竞态）+ 持久化偏好（`flush_prefs` 即时
    /// 落盘，下次启动读回）+ notify。原生对话框只负责拿 PathBuf（K167），纯落地逻辑在
    /// 本函数、可 headless 测试。
    pub fn apply_music_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.player.update(cx, |p, cx| {
            p.set_music_dir(dir.clone());
            p.flush_prefs();
            p.load_dir(&dir, cx);
        });
        self.toast_msg(format!("音乐库目录已切换：{}", dir.display()), cx);
        cx.notify();
    }

    /// 设置弹层（root 末尾子元素 → deferred 独立层，绘制在内容最上；同换肤弹层姿势）。
    fn render_settings_menu(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.settings_menu.entity.clone() else {
            return div().into_any_element();
        };
        let Some(pos) = self.settings_menu.pos else {
            return div().into_any_element();
        };
        ui::menu::popup_overlay(pos, menu, ui::menu::MENU_EDGE_MARGIN).into_any_element()
    }

    /// 换肤子菜单弹层（root 末尾子元素 → deferred 独立层，绘制在内容最上）。
    /// `ui::menu::popup_overlay` 已含点击外关闭与左键按下拦截（K15：弹层内按下不穿透到
    /// 下层播放器/列表——`PopupMenu` items 列的 `stop_propagation` 由 ui 组件保证）。
    fn render_skin_menu(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.skin_menu.entity.clone() else {
            return div().into_any_element();
        };
        let Some(pos) = self.skin_menu.pos else {
            return div().into_any_element();
        };
        ui::menu::popup_overlay(pos, menu, ui::menu::MENU_EDGE_MARGIN).into_any_element()
    }

    /// 载入默认音乐目录（shell 集成入口）：先读 `UserPrefs::music_dir`（未设置/空 →
    /// [`config::limits::DEFAULT_MUSIC_DIR`] 兜底），随后 `MusicPlayer::load_dir`。
    /// 同时把上次音乐偏好接线进播放器（音量 → 立即应用；上次曲目/进度 → 首个库装配后
    /// 恢复选中，不自动播放）。目录不存在/为空 → 库为空（UI 显示空态），不报错。
    /// 仅「首次打开音乐模式」经 shell 的 `dir().is_none()` 守卫调用一次——恢复天然只执行一次。
    pub fn load_default_dir(&mut self, cx: &mut Context<Self>) {
        // music 自身测试构建不读真实配置（config 依赖编译不受其 cfg!(test) 门控 → 这里按
        // 本 crate 测试态屏蔽，防读真实 `%APPDATA%` 配置污染测试，K8）。
        let prefs = if cfg!(test) {
            config::user::UserPrefs::default()
        } else {
            config::user::UserPrefs::load()
        };
        let dir = prefs
            .music_dir
            .clone()
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(config::limits::DEFAULT_MUSIC_DIR));
        self.player.update(cx, |p, cx| {
            p.apply_saved_prefs(&prefs, cx);
            p.load_dir(dir, cx);
        });
    }

    // ---- 播放器接线（view → player，均极薄转发） ----
    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |p, cx| p.toggle(cx));
    }

    pub fn handle_play_idx(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.player.read(cx).library().len() {
            return;
        }
        self.player.update(cx, |p, cx| p.play_track(idx, cx));
        if let Some(t) = self.player.read(cx).current_track() {
            self.toast_msg(format!("正在播放：{} - {}", t.title, t.artist), cx);
        }
    }

    pub fn toggle_like(&mut self, idx: usize, cx: &mut Context<Self>) {
        let was = self.player.read(cx).is_liked(idx);
        self.player.update(cx, |p, cx| p.toggle_like(idx, cx));
        self.toast_msg(if was { "取消收藏" } else { "已收藏" }, cx);
    }

    /// 收藏/取消收藏当前播放曲目（右侧面板「收藏」钮 / 底栏回父入口）。
    pub(super) fn like_current(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.player.read(cx).current() {
            self.toggle_like(i, cx);
        }
    }

    /// 分享当前播放曲目：把「{title} - {artist}」写系统剪贴板 + toast 反馈。
    /// 剪贴板走 `App::write_to_clipboard`（`Context` 直接解引用到 `App` 即得，无需 window；
    /// 参照 editor `Context::copy` 同款姿势）；无当前曲 → 只提示、不写剪贴板。
    pub(super) fn share_current(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .player
            .read(cx)
            .current_track()
            .map(|t| format!("{} - {}", t.title, t.artist));
        match text {
            Some(t) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(t.clone()));
                self.toast_msg(format!("已复制：{t}"), cx);
            }
            None => self.toast_msg("暂无正在播放的歌曲", cx),
        }
    }

    /// 加入队列（作用于当前播放曲）：全库即队列 + 去重，`play_track` 已把当前曲入队，
    /// `add_to_queue_next` 对 `idx == current` 是内在 no-op（去重下无「再插自身」语义）——
    /// 因此只诚实地提示「已在队列」，不再谎报「已加入下一首」；真实加入下一首由行级
    /// [`Self::add_to_queue_row`]（任意行入口）承担。
    pub(super) fn add_to_queue_current(&mut self, cx: &mut Context<Self>) {
        match self.player.read(cx).current() {
            Some(_) => self.toast_msg("当前歌曲已在播放队列中", cx),
            None => self.toast_msg("暂无正在播放的歌曲", cx),
        }
    }

    /// 加入队列（作用于**任意指定曲**，行级「下一首播放」入口）：`idx` 越界 → 空操作；
    /// 否则 `add_to_queue_next`（非当前曲 = 去重插到 `current` 之后 / 队首，当前曲 = no-op）。
    pub(super) fn add_to_queue_row(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.player.read(cx).library().len() {
            return;
        }
        self.player.update(cx, |p, cx| p.add_to_queue_next(idx, cx));
        self.toast_msg("已加入队列（下一首播放）", cx);
    }

    /// 在系统文件管理器中定位当前播放曲目文件（打开所在文件夹）。
    /// `explorer`/`open` 启动为 ~ms 级、`Command::spawn` 非阻塞（参照 shell
    /// `file_tree_ops` 先例，不做后台线程）；目标文件已不存在（被删/换库残留）或启动
    /// 失败 → toast 提示、绝不 panic，也不开 Explorer 空窗。
    pub(super) fn reveal_current(&mut self, cx: &mut Context<Self>) {
        let path = self.player.read(cx).current_track().map(|t| t.path.clone());
        match path {
            Some(p) => {
                // 先验存在再 spawn：对不存在路径直接走错误提示（确定性、无侧效），
                // 与 tester 判别式「注入不存在路径 → 仅 toast、不 panic」对齐。
                if !p.exists() {
                    self.toast_msg("无法在资源管理器中显示：文件不存在", cx);
                    return;
                }
                match reveal_in_folder(&p) {
                    Ok(()) => self.toast_msg("已在资源管理器中显示", cx),
                    Err(e) => self.toast_msg(format!("无法在资源管理器中显示：{e}"), cx),
                }
            }
            None => self.toast_msg("暂无正在播放的歌曲", cx),
        }
    }

    pub fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        let next = match self.player.read(cx).repeat() {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        self.player.update(cx, |p, cx| p.set_repeat(next, cx));
    }

    pub fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |p, cx| p.toggle_shuffle(cx));
    }

    /// 退出全屏（中心化清理）：关 `fs_open` 并清空全屏元素悬停残留的提示/高亮。
    ///
    /// 全屏浮层整体从树上移除后其 hover-leave 事件不再分发——若不清 `tip`/`tip_box`/
    /// `fs_hover`，`render_tooltip`（共享提示层、不按 `fs_open` 门控）会让「退出全屏」
    /// 之类的 tooltip 永远挂在屏幕上（其它按钮的 hover-leave 按文案匹配清不掉它，动鼠标
    /// 也无济于事）。三条退出路径（Esc / fs-close 点击 / `toggle_fs`）统一走本方法。
    pub(super) fn exit_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.state.fs_open = false;
        // 清全屏元素悬停提示/高亮：浮层被移除后其 hover-leave 不再分发，残留 tip 会让
        // tooltip 永挂屏幕（render_tooltip 未按 fs_open 门控）。
        self.tip = None;
        self.tip_box = None;
        self.fs_hover = None;
        cx.notify();
    }

    pub fn toggle_fs(&mut self, cx: &mut Context<Self>) {
        // 全屏切换：双歌词实例复位跟随/手动态（换渲染上下文从自动跟随重新开始）。
        self.lyrics_right.update(cx, |lv, _| lv.reset_follow());
        self.lyrics_fs.update(cx, |lv, _| lv.reset_follow());
        if self.state.fs_open {
            // 处于全屏 → 中心化退出（顺带清全屏元素悬停残留 tip/高亮）。
            self.exit_fullscreen(cx);
        } else {
            self.state.fs_open = true;
            cx.notify();
        }
    }

    /// 切换主导航分区：电台漏斗——离开 `Radio` → `player.stop_radio()`；进入 `Radio` 且
    /// 未开播 → `player.start_radio(cx)`（先读旧分区再切换，防借用顺序冲突）。
    fn set_section(&mut self, section: MainSection, cx: &mut Context<Self>) {
        let leaving_radio = self.state.section == MainSection::Radio && section != MainSection::Radio;
        if leaving_radio {
            self.player.update(cx, |p, _| p.stop_radio());
        }
        self.state.section = section;
        if section == MainSection::Radio && !self.player.read(cx).radio() {
            self.player.update(cx, |p, cx| p.start_radio(cx));
        }
        cx.notify();
    }

    /// 切右侧面板 tab（右栏 header / 底栏回父入口共用）。
    pub(super) fn set_right_tab(&mut self, tab: RightTab, cx: &mut Context<Self>) {
        self.state.right_tab = tab;
        // 面板「歌词」tab 重进：双歌词实例复位跟随/手动态（进入即从自动跟随当前句开始）。
        self.lyrics_right.update(cx, |lv, _| lv.reset_follow());
        self.lyrics_fs.update(cx, |lv, _| lv.reset_follow());
        cx.notify();
    }

    /// 拖拽收尾：若最终落点尚未真实 seek（节流窗口内直接松手）→ 补发最后一次精确
    /// 提交；否则（已 seek 过同落点）只退出拖拽态，不重复 seek（无杂音）。
    fn end_strip_scrub(&mut self, cx: &mut Context<Self>) {
        if !self.state.scrubbing {
            return;
        }
        let target = self.state.scrub_target;
        self.state.scrubbing = false;
        // 先解锁播放器显示基准（拖拽钉扎解除），再按最终落点提交真实 seek。
        self.player.update(cx, |p, cx| p.set_scrubbing(false, cx));
        if self.state.scrub_seeked != Some(target) {
            self.state.scrub_seeked = Some(target);
            self.player.update(cx, |p, cx| p.seek(target, cx));
        }
        cx.notify();
    }

    /// 把进度条分数应用为 seek 落点：`force=true`（点按/松手收尾）无条件真实 seek；
    /// `false`（拖动）走 [`SCRUB_RETARGET_MS`] 节流——节流窗口内只更新显示基准
    /// （`set_seek_base`，显示由 seek_base 即时跟手，不依赖 worker）。
    fn seek_to_fraction(&mut self, f: f32, force: bool, cx: &mut Context<Self>) {
        let dur = self.player.read(cx).duration();
        let target = dur * f as f64;
        self.state.scrub_target = target;
        if force {
            self.state.last_scrub_retarget = Some(Instant::now());
            self.state.scrub_seeked = Some(target);
            self.player.update(cx, |p, cx| p.seek(target, cx));
        } else {
            let due = match self.state.last_scrub_retarget {
                Some(t) => t.elapsed() >= Duration::from_millis(SCRUB_RETARGET_MS),
                None => true,
            };
            if due {
                self.state.last_scrub_retarget = Some(Instant::now());
                self.state.scrub_seeked = Some(target);
                self.player.update(cx, |p, cx| p.seek(target, cx));
            } else {
                // 节流窗口内：显示仍逐 move 实时跟手（仅更新显示基准，不发 worker seek）。
                self.player.update(cx, |p, cx| p.set_seek_base(target, cx));
            }
        }
        // 拖动/点按跟手不寄生动画/刻度（tick）：音频动画已降频（eq/vinyl `with_max_fps(15.)`）
        // 且暂停态无任何 tick——进度/音量视觉必须由**本视图**自己 notify 驱动重绘。
        // （player 实体 notify 只通知该实体，不等价于重绘本视图；这里补一次幂等通知。）
        cx.notify();
    }

    /// 应用拖拽比例（点按/音量共用入口）：进度 → 立即真实 seek(f×duration) 并进拖拽态
    /// 状态由调用方先置好；音量 → set_volume(f)。拖拽路径统一补视图 notify（见
    /// [`Self::seek_to_fraction`] 注释）——音量分支在此补，seek 分支内已 notify。
    fn apply_strip(&mut self, is_seek: bool, f: f32, cx: &mut Context<Self>) {
        if is_seek {
            self.seek_to_fraction(f, true, cx);
        } else {
            self.player.update(cx, |p, cx| p.set_volume(f, cx));
            // 音量视觉同进度：视图自身 notify，点/拖即时刷新、不寄生动画/tick 帧。
            cx.notify();
        }
    }

    /// 底部播放栏（B 段）：整块已拆成独立 [`bottom::BottomBarView`] 子视图——进度心跳/
    /// 拖拽/按钮/tooltip 全在子视图内，父树只嵌入它（子视图 notify 不带动父整树）。
    pub(super) fn render_bottom(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> AnyElement {
        self.bottom_bar.clone().into_any_element()
    }

    // ---- toast 浮层 ----
    fn render_toast(&mut self) -> AnyElement {
        let Some((msg, _)) = &self.toast else {
            return div().into_any_element();
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                // 去手绘：走 ui::glass_card 纯壳——Solid(theme::glass()) 底、accent 边框（经
                // border 覆盖参数）、Xl 圆角(12px) + PxPy(28,12) = 原 px_7/py_3、无影；14px 文案
                // 与外层居中宿主定位留在原位。本卡 Solid+无影+border 覆盖 → card_shell 的
                // surface/border/card_shadow 三色全未消费，传任意 ColorScheme 仅满足签名
                // （③-2：底 glass 音乐局部、accent/text 随音乐皮肤；假 ColorScheme::light()
                // 只落在被 Solid/覆盖边框盖住的表面，保留不改为改而改）。
                ui::glass_card(
                    &ui::theme::ColorScheme::light(),
                    false,
                    ui::GlassCardBg::Solid(theme::glass()),
                    ui::CardShellShadow::None,
                    ui::CardShellRadius::Xl,
                    ui::CardShellPad::PxPy(px(28.), px(12.)),
                    Some(theme::accent()),
                )
                .text_size(px(14.))
                .text_color(theme::text())
                .child(msg.clone()),
            )
            .into_any_element()
    }
}

impl Focusable for MusicView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<MusicEvent> for MusicView {}

impl Render for MusicView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // toast 到期：render 侧兜底清理（tick 正常时已清，这里防万一）。时钟同 tick 用
        // background_executor（测试 advance_clock 可控；生产即真实时钟）。
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, at)| cx.background_executor().now().duration_since(*at) >= TOAST_MS)
        {
            self.toast = None;
        }
        // ③-2 follow 跟随全局主题：全局主题变化（明暗切换/换预设/改重点色）经 `Theme::apply`
        // → `cx.refresh_windows()` 触发窗级整帧重绘 → 本 render 在此重入（shell 侧
        // `refresh_theme_ui` 每次 apply 即自然带动）。当前皮肤为 "follow" 时每次 render 从
        // 新全局 theme 重取调色板（写进程级缓存），保证全部取色函数读到最新全局值；
        // 仅 "follow" 触发写，其余皮肤 render 零额外开销。
        if theme::MusicSkin::is_follow() {
            theme::MusicSkin::set("follow", cx);
        }
        // 子视图可见性门控（powered by 父现有状态——每次父 render 都刷新，结构切换后
        // 心跳立即对树上/离树实例正确取舍）：离树实例心跳空转（不跑跟随、不 notify）。
        // 右栏歌词仅「非全屏 + 歌词 tab」、全屏歌词仅 fs_open、右栏 np 进度仅「非全屏 +
        // 歌曲 tab」时上树且可见。
        self.lyrics_right.update(
            cx,
            |lv, _| lv.visible = !self.state.fs_open && self.state.right_tab == RightTab::Lyrics,
        );
        self.lyrics_fs.update(cx, |lv, _| lv.visible = self.state.fs_open);
        self.np_bar.update(
            cx,
            |lv, _| lv.visible = !self.state.fs_open && self.state.right_tab == RightTab::Song,
        );
        let mut root = div()
            .id("music-view")
            .debug_selector(|| "music-view".into())
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(theme::bg_deep()) // ③-2：随音乐皮肤（music/ocean/…/follow），无需改动
            .text_color(theme::text())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_root_mouse_down));
        // 主界面顶层：Windows 风格标题栏（左「← 返回」、中拖动区、右三钮；返回右侧已不渲染
        // logo 与标题），真实作用于应用窗口（`window_control_area` 原生最小化/最大化/关闭 +
        // 拖动/双击切换）。
        root = root
            .child(titlebar::render(window, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_sidebar(window, cx))
                    .child(self.render_main(window, cx))
                    .child(self.render_right(window, cx)),
            )
            .child(self.render_bottom(window, cx));
        // 全屏浮层：最后子元素 → 绘制/命中最上层（覆盖三栏 + 底栏）。
        if self.state.fs_open {
            root = root.child(self.render_fullscreen(window, cx));
        }
        // toast 最顶层，其后是共享悬停提示浮层（最上）。
        root = root.child(self.render_toast());
        root = root.child(self.render_tooltip(window, cx));
        // 换肤子菜单（独立 deferred 层，priority 100）—在 tooltip(120) 之下、内容之上。
        root = root.child(self.render_skin_menu(window, cx));
        // 独立「设置」弹层（音乐库目录设置；与换肤在同一 deferred 层语义）。
        root = root.child(self.render_settings_menu(window, cx));
        root
    }
}

// ⚠️ 旧自绘搜索输入机制（IME 落点 `ime_replace`、utf16 换算辅助、`impl
// EntityInputHandler for MusicView`、`main.rs` 的 `on_search_key`/`canvas_ime_handler`）
// **已整体删除**：已被 `ui::input::InputState` 取代（R1 迁移，2026-11-17）。删除理由：
// ① 功能被 InputState 完全覆盖（IME 由 `InputElement` paint 期挂 `window.handle_input`
// + `ImeTextHost` 适配层收口，中文组合更新天然替换旧 marked 不追加）；② 旧实现
// `selected_text_range` 恒返回末尾、`paste` 键盘不可达，属缺陷路径；③ 保留会连带维持
// `search_focus`/`search_marked` 陈旧字段与不可达代码。若需回退请从 git 历史恢复。

/// 主区搜索过滤纯函数：标题/艺术家大小写不敏感任一命中；空查询返回全部。
/// 拆出便于单测（`main.rs::tests`）。
pub fn filter_tracks_by_query(tracks: &[Track], q: &str) -> Vec<usize> {
    let ql = q.trim().to_lowercase();
    if ql.is_empty() {
        return (0..tracks.len()).collect();
    }
    tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.title.to_lowercase().contains(&ql) || t.artist.to_lowercase().contains(&ql)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Windows 在资源管理器中定位文件（不复刻 tray 依赖；同 `tray::reveal_in_explorer_command`
/// 同款姿势：只构造并 spawn 命令，失败由调用方 toast 兜底）。平台定制：
/// - Windows：`explorer /select,<绝对路径>`（选中该文件/目录的资源管理器窗口）；
/// - macOS：`open -R <绝对路径>`（Finder 中选中该文件/目录）；
/// - 其它平台：`xdg-open <所在父目录>`（打开所在目录；缺 `xdg-open` 时 spawn 失败由
///   调用方提示，符合既有容错面）。
fn reveal_in_folder(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.to_string_lossy()))
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("-R").arg(path).spawn().map(|_| ())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let dir = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open").arg(dir).spawn().map(|_| ())
    }
}

/// 列表空态：标题 + 副文案居中（主区 Library/Liked 空库提示）。
pub(super) fn empty_state(title: &str, sub: &str) -> AnyElement {
    div()
        .w_full()
        .py_10()
        .flex()
        .flex_col()
        .items_center()
        .text_color(theme::text2())
        .child(
            div()
                .text_size(px(15.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::text2())
                .child(title.to_string()),
        )
        .child(
            div()
                .pt_1()
                .text_size(px(12.))
                .text_color(theme::text3())
                .child(sub.to_string()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests;
