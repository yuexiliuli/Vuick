//! 通用文档目录（TOC）：与文档类型无关的树折叠/可见性纯函数 + 单条目录行的渲染。
//!
//! 目录统一由**侧边栏**提供（见 [`crate::app::sidebar`]），Markdown 标题与 PDF 书签都走
//! 这套公共实现；未来任何阅读器（EPUB、PDF…）只需喂入「层级序列」即可复用：
//!
//! - [`toc_node_has_child`] / [`toc_visibility`]：pre-order 树折叠可见性（无副作用、可单测）
//! - [`toc_item_frame`]：单条目录行可视件（hover 左指示条 + 折叠箭头 + 圆点 + 标题 + 页码），
//!   选择/折叠行为由调用方注入回调

use std::collections::HashSet;

use gpui::{
    div, px, App, ClickEvent, CursorStyle, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
};
use ui::icon::{Icon, IconName};

/// 单条目录行的固定高（px）：与条目自然布局高度一致（shell 侧边栏实测 31px），
/// 侧边栏 TOC 虚拟化按此做等高滚动间距（可视带 + 上下 spacer 严格对齐）。
pub const TOC_ROW_H: f32 = 31.0;

/// 纯层级判定：当前项层级 `level`、紧邻下一项层级 `next` 时是否有下级。
/// 仅看相邻下一项（`next > level`）——无需全量 `levels` 投影（TOC 侧栏 Slice 0：
/// 渲染/折叠路径零每帧 `Vec<usize>` 分配）。
pub fn toc_node_has_child_next(level: usize, next: Option<usize>) -> bool {
    next.is_some_and(|n| n > level)
}

/// 断言 pre-order 条目 `idx` 是否有下级（可折叠）：紧邻下一项层级更深即有子项。
pub fn toc_node_has_child(levels: &[usize], idx: usize) -> bool {
    // `idx` 越界时「当前项不存在」→ 无下级（旧实现经 `levels.get(idx+1)` 同为 false）。
    levels
        .get(idx)
        .is_some_and(|&level| toc_node_has_child_next(level, levels.get(idx + 1).copied()))
}

/// 目录折叠可见性：按 pre-order 条目判断每个下标是否应显示。
///
/// 语义：
/// - 条目本身可见，除非它处于某个**已折叠祖先**之下（祖先 index ∈ `collapsed`）。
///   `collapsed` 只含「有下级的条目」。折叠即隐藏全部后代。
/// - 祖先链判定：pre-order 下，条目 i 的祖先 = 在其之前、层级严格递增且未被其后更浅
///   条目截断的那些条目；采用「层级递减栈」维护。任一祖先折叠 → 本条隐藏。
///
/// 纯函数、无副作用，便于单测。
pub fn toc_visibility(levels: &[usize], collapsed: &HashSet<usize>) -> Vec<bool> {
    let n = levels.len();
    let mut visible = vec![true; n];
    // 祖先栈：保存“截至当前位置仍处于祖先链上的条目下标”（层级严格递增）。
    let mut stack: Vec<usize> = Vec::with_capacity(n.min(64));
    for i in 0..n {
        let lvl = levels[i];
        // 弹出层级 >= 当前条的祖先（它们不再是 lvl 的后代链成员）
        while let Some(&top) = stack.last() {
            if levels[top] >= lvl {
                stack.pop();
            } else {
                break;
            }
        }
        // 祖先链上任一成员折叠 → 本条被隐藏
        let any_collapsed = stack.iter().any(|&a| collapsed.contains(&a));
        visible[i] = !any_collapsed;
        stack.push(i);
    }
    visible
}

/// 单条目录行可视件：组 hover 左侧指示条 + 折叠箭头列 + 圆点 + 标题 + 右侧页码；
/// **整行可点跳转**（`on_select`），折叠箭头只折叠/展开（`on_toggle_collapse`，仅
/// `has_child` 时生效）。`top_accent`：顶级条目用强调色圆点；`page_label`：右侧页码
/// 文本（PDF 用页+1，Markdown 无页传 `None`）。
#[allow(clippy::too_many_arguments)]
pub fn toc_item_frame(
    row_id: String,
    caret_id: String,
    level: usize,
    title: String,
    has_child: bool,
    is_collapsed: bool,
    top_accent: bool,
    page_label: Option<String>,
    fg: Hsla,
    muted: Hsla,
    hover_bg: Hsla,
    accent: Hsla,
    window: &mut Window,
    cx: &mut App,
    on_select: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_toggle_collapse: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let id2 = row_id.clone();
    let row_key = row_id.clone();
    // P2-10：hover 状态跨帧记录 → 行背景与左侧指示条淡入。
    let hover = window.use_keyed_state(format!("toc-{row_key}"), cx, |_, _| false);
    let hovered = *hover.read(cx);
    let view_id = window.current_view();
    let mut row = div()
        .id(SharedString::from(row_id))
        .debug_selector(move || id2.clone())
        .pl(px(6. + level as f32 * 14.))
        .pr(px(8.))
        .py(px(5.))
        .h(px(TOC_ROW_H))
        .w_full()
        .relative()
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor(CursorStyle::PointingHand)
        .group("toc-item")
        .rounded(px(4.))
        // hover 时的文字同色常驻（原 hover 把文字提到 fg，此处恒等消除闪变）
        .text_color(fg)
        .on_hover({
            let st = hover.clone();
            move |h, _w, cx| {
                st.update(cx, |v, _| *v = *h);
                cx.notify(view_id);
            }
        })
        .active(|style| style.bg(hover_bg).opacity(0.85));

    // 左侧当前项指示条（hover 时瞬时亮起，统一强调蓝）
    let indicator = div()
        .absolute()
        .top(px(5.))
        .bottom(px(5.))
        .left(px(2.))
        .w(px(2.))
        .rounded_full()
        .bg(accent)
        .opacity(if hovered { 1.0 } else { 0.0 });
    row = row.child(indicator);

    // 折叠箭头（有下级时）：点击只折叠/展开，不跳转
    if has_child {
        let chevron = if is_collapsed {
            Icon::new(IconName::ChevronRight)
        } else {
            Icon::new(IconName::ChevronDown)
        }
        .size(px(12.))
        .text_color(muted);
        let caret_id2 = caret_id.clone();
        let caret = div()
            .id(SharedString::from(caret_id))
            .debug_selector(move || caret_id2.clone())
            .w(px(16.))
            .h(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .text_color(muted)
            .group_hover("toc-item", |style| style.text_color(fg))
            .hover(|style| style.bg(hover_bg))
            .on_click(on_toggle_collapse)
            .child(chevron);
        row = row.child(caret);
    } else {
        // 无子项：占位宽度对齐箭头列
        row = row.child(div().w(px(16.)));
    }

    row = row
        .child(
            div()
                .w(px(5.))
                .h(px(5.))
                .rounded_full()
                .flex_shrink_0()
                .bg(if top_accent {
                    accent
                } else {
                    muted
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(13.))
                // 收窄目录超出条目宽度时，以 … 提示后面还有内容（配合 overflow_hidden）
                .text_overflow(gpui::TextOverflow::Truncate("…".into()))
                .text_color(fg)
                .group_hover("toc-item", |style| style.text_color(fg))
                .child(title),
        );

    // 右侧页码（PDF 书签）：灰色小号页码
    if let Some(page) = page_label {
        row = row.child(
            div()
                .flex_shrink_0()
                .pl_2()
                .text_size(px(10.5))
                .text_color(muted)
                .child(page),
        );
    }

    row.on_click(on_select)
        // P4-2：hover 瞬时高亮（原弹簧 60-75ms 淡入反馈迟缓 → 直接落端点）。
        .bg(if hovered { hover_bg } else { hover_bg.opacity(0.) })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toc_visibility_all_visible_when_nothing_collapsed() {
        // 默认（未折叠）→ 全部可见
        let levels = vec![0, 1, 2, 1, 0, 1];
        let collapsed = HashSet::new();
        let v = toc_visibility(&levels, &collapsed);
        assert!(v.into_iter().all(|x| x), "未折叠时应全部可见");
    }

    #[test]
    fn toc_visibility_hides_descendants_of_collapsed_parent() {
        // 0: L0  ├1: L1  │└2: L2  ├3: L1  │└4: L2  └5: L1
        let levels = vec![0, 1, 2, 1, 2, 1];
        let mut collapsed = HashSet::new();
        // 折叠第 0 项（L0）→ 全部后代(1..=5)隐藏，仅第 0 项可见
        collapsed.insert(0);
        let v = toc_visibility(&levels, &collapsed);
        assert_eq!(
            v,
            vec![true, false, false, false, false, false],
            "折叠 L0 应隐藏其后全部后代"
        );

        // 折叠第 1 项（L1，父 0 未折叠）→ 只隐藏它的直系后代 2；3/4/5 不受影响
        let collapsed = HashSet::from([1usize]);
        let v = toc_visibility(&levels, &collapsed);
        assert_eq!(
            v,
            vec![true, true, false, true, true, true],
            "折叠 L1(1) 只应隐藏其后代 2"
        );

        // 折叠第 3 项（L1 的第二个子树）→ 隐藏 4
        let collapsed = HashSet::from([3usize]);
        let v = toc_visibility(&levels, &collapsed);
        assert_eq!(
            v,
            vec![true, true, true, true, false, true],
            "折叠 L1(3) 只应隐藏其后代 4"
        );

        // 同时折叠 0 与 3 → 全部后代都隐藏
        let collapsed = HashSet::from([0usize, 3usize]);
        let v = toc_visibility(&levels, &collapsed);
        assert_eq!(
            v,
            vec![true, false, false, false, false, false],
            "折叠 L0 后 3 及其后代 4 均被 L0 遮蔽"
        );

        // 折叠一个无子项的条目（没有下级）→ 无效果
        let collapsed = HashSet::from([2usize]); // L2，下一项 L1 < L2 → 无子项
        let v = toc_visibility(&levels, &collapsed);
        assert!(
            v.into_iter().all(|x| x),
            "无子项的条目在折叠集合中也不应影响任何可见性"
        );
    }

    #[test]
    fn toc_visibility_nested_sibling_boundary() {
        // 兄弟边界：折叠第 1 项(L1) 后，第 3 项(L1，为 0 的第二子)应仍可见。
        let levels = vec![0, 1, 2, 1, 0, 1];
        let collapsed = HashSet::from([1usize]);
        let v = toc_visibility(&levels, &collapsed);
        assert_eq!(
            v,
            vec![true, true, false, true, true, true],
            "折叠第一个 L1 不应影响第 0 的第二个孩子 L1(3)"
        );
    }

    #[test]
    fn toc_node_has_child_only_for_nodes_with_deeper_next() {
        // 直接测真实判定 helper：有下级（下一项更深）才可折叠
        let levels = vec![0usize, 1, 1, 0, 1];
        assert!(toc_node_has_child(&levels, 0), "L0(0) 下一项 L1 更深");
        assert!(!toc_node_has_child(&levels, 1), "L1(1) 下一项同级 → 无子项");
        assert!(!toc_node_has_child(&levels, 2), "L1(2) 下一项更浅 → 无子项");
        assert!(toc_node_has_child(&levels, 3), "L0(3) 下一项 L1 更深");
        assert!(!toc_node_has_child(&levels, 4), "末项无子项");
    }

    #[test]
    fn toc_node_has_child_next_matches_legacy_full_projection_all_sequences() {
        // 旧实现（全量 levels 投影 + 查 idx/idx+1）——作为语义 oracle。
        fn legacy(levels: &[usize], idx: usize) -> bool {
            levels.get(idx + 1).is_some_and(|&next| next > levels[idx])
        }
        let sequences: &[&[usize]] = &[
            &[],
            &[0],
            &[1, 1],
            &[0, 1],
            &[1, 0],
            &[0, 1, 1, 0, 3, 3, 2],
            &[0, 1, 2, 3, 0],
            &[1, 3, 2, 4, 4, 0],
            &[5, 5, 5, 9],
        ];
        for levels in sequences {
            for idx in 0..=levels.len() + 2 {
                let legacy_val = legacy(levels, idx);
                let next = levels.get(idx + 1).copied();
                let got = levels
                    .get(idx)
                    .is_some_and(|&level| toc_node_has_child_next(level, next));
                assert_eq!(
                    got, legacy_val,
                    "levels={levels:?} idx={idx}: toc_node_has_child_next 须与旧投影逐值等价"
                );
                assert_eq!(
                    toc_node_has_child(levels, idx),
                    legacy_val,
                    "levels={levels:?} idx={idx}: toc_node_has_child 签名/语义不变"
                );
            }
        }
        // 跳跃 level（1→3）与虚拟带任意起点：只依赖相邻两项。
        assert!(toc_node_has_child_next(1, Some(3)), "1→3 跳跃更深 → 有下级");
        assert!(!toc_node_has_child_next(3, Some(1)), "3→1 更浅 → 无下级");
        assert!(!toc_node_has_child_next(2, Some(2)), "同 level → 无下级");
        assert!(!toc_node_has_child_next(2, None), "末项 → 无下级");
        assert!(!toc_node_has_child_next(0, None), "空/越界 → 无下级");
        let band = [0usize, 1, 1, 0, 3, 3, 2];
        for start in 0..band.len() {
            let got = toc_node_has_child_next(band[start], band.get(start + 1).copied());
            assert_eq!(got, legacy(&band, start), "任意起点 start={start}");
        }
    }
}
