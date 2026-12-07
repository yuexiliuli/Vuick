//! 布局 / 几何 / 字号等面值常量：px 尺寸、分栏比例、侧栏宽、字号上下限、滚动条几何。

use gpui::{px, Pixels};

/// 默认正文字号（px，用户可在「查看」菜单 / Ctrl+滚轮 调节）。
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
/// 字号可调下限（px）。
pub const FONT_MIN: f32 = 10.0;
/// 字号可调上限（px）。
pub const FONT_MAX: f32 = 28.0;
/// 顶部菜单栏高度。
pub const MENU_BAR_H: Pixels = px(26.);
/// 编辑区 / 预览区分屏比例下限（编辑区宽占内容区宽比例）。
pub const SPLIT_RATIO_MIN: f32 = 0.2;
/// 编辑区 / 预览区分屏比例上限。
pub const SPLIT_RATIO_MAX: f32 = 0.8;
/// 侧边栏默认宽度（px）。
pub const SIDEBAR_WIDTH: f32 = 240.0;
/// 侧边栏「活动栏」窄条宽度（px，收起时只留活动栏）。
pub const SIDEBAR_ACTIVITY_W: f32 = 46.0;
/// 侧边栏宽度下限（px）。
pub const SIDEBAR_WIDTH_MIN: f32 = 160.0;
/// 侧边栏宽度上限（px）。
pub const SIDEBAR_WIDTH_MAX: f32 = 480.0;
/// 横向滚动条滑块距轨道两端的间距（px）。
pub const HSCROLL_GAP_RIGHT: Pixels = px(3.);
/// 横向滚动条滑块最小尺寸（px）。
pub const HSCROLL_THUMB_MIN: Pixels = px(26.);
/// WYSIWYG 代码块底部横向滚动条：可交互带高（px，覆在末空白带上，不盖文字）。
/// 与 view 的 gpui-component 滚动条同款：轨道厚 16、内衬 4、滑块 8 高、最小 48 宽。
pub const CODE_HSCROLL_BAND: f32 = 16.0;
/// WYSIWYG 代码块底部横向滚动条：滑块高（px，轨道内内衬对称）。
pub const CODE_HSCROLL_THUMB_H: f32 = 8.0;
/// WYSIWYG 代码块底部横向滚动条：滑块最小宽（px，对齐 view 的 MIN_THUMB_SIZE=48）。
pub const CODE_HSCROLL_THUMB_MIN: f32 = 48.0;
/// 编辑器垂直标尺（margin guide）的列位置（宽度单位列：CJK=2 格），多列升序。
/// **默认置空（不画）**：用户真正需要的是「括号标尺」（见 view.rs bracket guides），
/// 这条第 80 列的长竖线会显得多余。如需启用显式填列（如 `&[80, 100]`）。
pub const EDITOR_RULER_COLUMNS: &[usize] = &[];

// ---------------------------------------------------------------------------
// 长文档阅读导航（2026-12-04：概览标尺 + Sticky Scroll）编译期布尔开关。
// 对齐 `BRACKET_GUIDES_MODE` / `EDITOR_RULER_COLUMNS` 的「config 常量」先例：
// 编译期翻转为默认既有渲染路径共存/回退的原子开关，不起运行时配置链路。
// ---------------------------------------------------------------------------

/// 概览标尺（overview ruler）：编辑器右侧竖向滚动条**轨道内**的命中标记（VSCode 同款，
/// 画在轨道内、拇指之下；不再有滚动条左侧独立细竖带），把**全文搜索命中行**按文档
/// 位置占比映射进轨道（见 editor 视图 `overview_markers` / ui `Scrollbar::track_markers`）。
/// 默认开。运行时开关经 `CodeEditor.overview_ruler`（查看菜单「概览标尺」+ UserPrefs
/// 持久化）控制，本 const 只作默认种子 / 单一真值。
pub const OVERVIEW_RULER: bool = true;

/// Sticky Scroll：纵向滚动时把当前所在「括号/缩进推断的块头行」钉在编辑器顶部，
/// 钉头占用视口顶部一段高度（内容下移 `sticky_px`、滚动最大量程同步扣除）。默认开。
pub const STICKY_SCROLL: bool = true;

/// Sticky Scroll 钉头**祖先链**的最大条数（Monaco `stickyScroll.maxLineCount` 直移植，
/// 默认 5、可取 1..=20；消费方 `min(本值, 视口高 25% 圈整行数)`，超出**保留外层**、截断
/// 更深层）。只影响链条上限，不影响既有滚动量程口径。
pub const STICKY_SCROLL_MAX_LINES: usize = 5;

// ---------------------------------------------------------------------------
// 括号标尺（bracket guides）竖线端点微调（× line_height 行高系数）
// ---------------------------------------------------------------------------

/// 竖线**底部**伸入闭行的行高系数：0 = 停在闭行顶部（底部留约半行空档）；
/// 1 = 画满整个闭行（穿过 `}` 字形）。取 0.0 ≈ 贴 `}` 字形顶端、与顶部距离一致。
pub const BRACKET_GUIDE_CLOSE_TAIL_LINES: f32 = 0.0;

/// 竖线**顶部**相对首覆盖行（开行下一行）上缘的行高系数：0 = 顶部恰接触行（开行
/// 底缘，见用户口径）；>0 = 向体内缩进（顶部与开行底缘留空隙）；<0 = 向上伸入开行、
/// 直抵 `{` 字形（不美观）。取 0 ≈ 顶部接触行、不抵字形；与底部
/// [`BRACKET_GUIDE_CLOSE_TAIL_LINES`] 配成「顶部贴行、底部留小空隙」的观感。
pub const BRACKET_GUIDE_OPEN_HEAD_LINES: f32 = 0.0;

/// 括号标尺竖线宽度（px）：普通（未点亮）竖线。
pub const BRACKET_GUIDE_WIDTH: f32 = 1.0;

/// 括号标尺**当前块**竖线宽度（px）：光标（selection.head）实时派生所在最内层括号块
/// 的体并高亮该块竖线（2026-11-14 块体模型，非点击写路径）。
/// 与普通竖线等宽（1px），高亮仅靠强调色区分，不额外加粗、不喧宾夺主。
pub const BRACKET_GUIDE_ACTIVE_WIDTH: f32 = 1.0;

/// 底部状态栏高度（px）。
pub const STATUS_BAR_H: f32 = 23.0;

// ---------------------------------------------------------------------------
// 缩进引导线（indentation guides，§8 视觉主源）/ 括号竖线可选叠加开关
// ---------------------------------------------------------------------------

/// 缩进引导线（VS Code indentation guides）的 indentSize：`level = ceil(缩进units/is)`，
/// 竖线画在 0,is,2is,…（1-based c1、c1+is、…）0-based 列。单源常量，未来按
/// buffer/settings 配置时只换此一处（换算公式不变）。行首空格=1、Tab=4 与
/// tabSize=4 一致（`leading_indent().units()`），换算零歧义。
pub const INDENT_GUIDE_INDENT_SIZE: usize = 4;

/// 括号竖线（bracket guides）渲染模式，对齐 VS Code `editor.guides.bracketPairs`：
/// - [`BracketGuidesMode::Off`]（默认）= **不画括对彩色竖线**，只保留横向钩线
///   （`ce-bracket-hook-open/-close`，`bracketPairsHorizontal:'active'` 口径、仅严格含
///   光标的活动括对）；缩进引导线（灰/active）全量回显、不受括对抑制。用户真机口径
///   （2026-11-14）：彩色「全部括对竖线」（且跨度含开行）盖在缩进 active 高亮之上是
///   错乱之源，默认关闭；
/// - [`BracketGuidesMode::Active`] = **仅活动括对**产彩色竖线 + 钩线，其余括对不产线、
///   其所在列灰缩进线正常显示/共存（VSCode `bracketPairs:'active'`，可留作中间态比较）；
/// - [`BracketGuidesMode::All`] = 全部括对产线（VSCode `bracketPairs:'always'`，对比用）。
///
/// 括号配对段扫描与纯函数测试全部保留（历史规范见 docs/bracket-guide-redesign.md §8.4；
/// 终稿块体口径见 editor 侧 active_pair / active_guide_group doc，2026-11-14 用户实测）。
/// 常量翻转即还原，行为零丢。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BracketGuidesMode {
    /// 不画括对彩色竖线（只留横向钩线与全量灰/active 缩进引导线）。
    Off,
    /// 仅活动括对渲染（VSCode `bracketPairs:'active'` 口径，中间态）。
    Active,
    /// 所有括对渲染（VSCode `bracketPairs:'always'`，对比用）。
    All,
}
pub const BRACKET_GUIDES_MODE: BracketGuidesMode = BracketGuidesMode::Off;
