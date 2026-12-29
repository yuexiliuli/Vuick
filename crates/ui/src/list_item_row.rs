//! 列表项行（`ListItemRow`）：命令面板 / 下拉菜单等「内容自组装 + 选中态 + 键盘导航」
//! 列表单行的统一行壳。
//!
//! 行壳固定对齐 `palette` 条目行真实形状：`flex + items_center + gap_2 + px_3 + mx_1 +
//! min_h(30) + rounded_md`；选中/悬停背景经 `with_spring(format!("{id}-bg"), hover_spring),
//! bg(accent.opacity(v)))` 淡入（曲线全站统一，`reduce_motion` 自动尊重）。**内容
//! （leading/title/trailing 内层 flex）由调用方组装传入**，本组件不烘文本样式。
//!
//! 交互分两个正交槽：`on_hover_select(hovered)` —— 悬停进入/移出**上抛给宿主**管理
//! `selected`（组件侧不自行写选中、不 notify；选中转而改变 `is_selected` → 弹簧背景
//! target）；`on_activate` —— 点击执行（Enter 由宿主键盘路径触发同一处理器）。返回
//! `ListItemRow` 型组件恒为手型 cursor（对齐 palette 条目行：恒可交互）。

// 列表行控件回调类型较长 → 放行
#![allow(clippy::type_complexity)]

use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, App, ClickEvent, CursorStyle, ElementId, Hsla, InteractiveElement,
    IntoElement, ParentElement, RenderOnce, StatefulInteractiveElement, Styled, ViewElement,
    Window, div, prelude::FluentBuilder as _, px,
};

use crate::ui::motion::{element_id_label, hover_spring};

/// 列表项行：`content` 内层 flex 由调用方组装；选中态驱动弹簧背景 target；
/// 悬停经 `on_hover_select` 上抛、点击经 `on_activate` 上抛。
pub struct ListItemRow {
    id: ElementId,
    /// 弹簧 key 覆盖：默认由 id 派生 `{label}-bg`（每帧 `format!` 一次）；热列表可传
    /// 预构造的 `ElementId`（如 `named_usize`）免字符串分配，弹簧曲线/视觉不变。
    spring_id: Option<ElementId>,
    is_selected: bool,
    /// 选中/悬停背景 target 色（调用方从 theme 取；透明度由弹簧 0..1 调制）。
    accent: Hsla,
    /// 行最小高度（px）覆盖：默认 `None` → 30.0（palette 条目行）。recent_panel 传
    /// ITEM_H=26.0 保持与 PopupMenu 项同款 26px 观感（见 `session_store/recent_panel.rs`
    /// 的 ITEM_H 注释），行壳复用后不因默认 30px 每行 +4px 破坏高度 UX。
    row_height: Option<f32>,
    /// debug_selector 覆盖：默认由 id 派生（`element_id_label`）。既有行壳迁移时
    /// ElementId 与调试名可能需各走独立名（如 recent_panel：ElementId 保持
    /// `recent-line-{index}`、调试名保留 `recent-folder-row-{i}`，shell 测试
    /// `debug_bounds` 依赖该名）。
    debug_selector: Option<Rc<dyn Fn() -> String>>,
    on_hover_select: Option<Rc<dyn Fn(bool, &mut Window, &mut App)>>,
    on_activate: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    /// 被动模式：仅渲染视觉（根元素不挂 id / cursor / hover / click / hitbox /
    /// element-state），命中由面板列表容器统一处理。默认 false 保持原单行交互语义。
    passive: bool,
    /// 被动模式是否挂弹簧背景：只有当前选中行（target=1）与上一选中行（target=0 淡出）
    /// 为 true；其余行不挂 AnimationElement（不建状态/Instant）。默认 true 保持原行为；
    /// 主动模式恒走 with_spring（本字段仅在被动分支生效）。
    animated: bool,
    /// 虚拟化行槽合并：行底外边距（px，None/0 不写样式）；替代逐行 lane wrapper 的
    /// 行后间距，margin 不计入行 debug_bounds 高度，行高/总高口径不变。
    bottom_margin: Option<f32>,
    /// 直接子元素（挂到行根 flex 上，免额外 content 包裹 div）；旧 `content` 也写入此处。
    children: Vec<AnyElement>,
}

impl ListItemRow {
    /// 以调用方指定的 id 构建（debug_selector / 弹簧键随 id 派生，供定位与跨帧隔离）。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            spring_id: None,
            is_selected: false,
            accent: gpui::transparent_black(),
            row_height: None,
            debug_selector: None,
            on_hover_select: None,
            on_activate: None,
            passive: false,
            animated: true,
            bottom_margin: None,
            children: Vec::new(),
        }
    }

    /// 被动模式：行根不注册 id / cursor / hover / click（无 hitbox / element-state），
    /// 仅保留布局样式、选中弹簧背景与 debug_selector；供面板容器级命中架构使用。
    pub fn passive(mut self) -> Self {
        self.passive = true;
        self
    }

    /// 被动模式是否挂弹簧背景（默认 true）。热列表只对 selected/prev_selected 两行
    /// 传 true；其余行传 false → 不挂 AnimationElement。
    pub fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    /// 行底外边距（虚拟化路径替代 lane wrapper 的行后间距；None/0 不写样式）。
    pub fn bottom_margin(mut self, margin: f32) -> Self {
        self.bottom_margin = Some(margin);
        self
    }

    /// 行内容（兼容旧 API：作为单个子元素挂到行根；新调用方用 [`Self::child`] /
    /// [`Self::children`] 直接挂多个子元素，省去内层包裹 div）。
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.children.push(content.into_any_element());
        self
    }

    /// 直接追加一个行根子元素（参与行根 flex 布局，无额外包裹层）。
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    /// 直接追加多个行根子元素（无额外包裹层）。
    pub fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }

    /// 覆盖弹簧 key（默认由 `id` 派生 `{label}-bg`）；用于热列表免每帧格式化分配。
    pub fn spring_id(mut self, id: impl Into<ElementId>) -> Self {
        self.spring_id = Some(id.into());
        self
    }

    /// 选中态（true → 弹簧背景收敛到 `accent` 全显）。
    pub fn selected(mut self, is_selected: bool) -> Self {
        self.is_selected = is_selected;
        self
    }

    /// 选中/悬停背景 target 色（theme 语义色；透明度由 spring 调制）。
    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    /// 行最小高度覆盖（px）。默认 `None` → 30.0（palette 条目行）。recent_panel 传
    /// ITEM_H=26.0，与 PopupMenu 项同款 26px 观感（`session_store/recent_panel.rs` 的
    /// ITEM_H 注释），复用行壳也不破坏默认 30px 的高度 UX。
    pub fn row_height(mut self, height: f32) -> Self {
        self.row_height = Some(height);
        self
    }

    /// debug_selector 覆盖：默认由 id 派生。需 ElementId 与调试名解耦时传入
    /// （如 recent_panel 行 ElementId=`recent-line-{index}`、调试名保留原行名）。
    pub fn debug_selector(mut self, selector: impl Fn() -> String + 'static) -> Self {
        self.debug_selector = Some(Rc::new(selector));
        self
    }

    /// 悬停进入/移出上抛（宿主管理 `selected` 并自行 notify；组件不写选中态）。
    pub fn on_hover_select(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover_select = Some(Rc::new(handler));
        self
    }

    /// 点击执行（Enter 由宿主键盘路径触发同一处理器）。
    pub fn on_activate(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_activate = Some(Rc::new(handler));
        self
    }
}

/// 被动动画行的弹簧 (target, initial)：selected=true → 0→1 淡入；prev_selected
/// （target 0）→ 0→0。真实淡出所需的旧高亮 spring state 本就由上一帧同 id 元素保留，
/// initial 不生效、跨帧从旧值继续收敛；`.from(0.0)` 仅在虚拟化滚出带外再回场重挂载时
/// 生效，避免旧行闪现整块高亮（若为 1.0 会从全亮起跑）。新挂载的弹簧按 gpui
/// `initial.unwrap_or(target)` 起跑，selected 不显式 `.from(0.0)` 会丢掉淡入。
fn passive_spring_spec(is_selected: bool) -> (f32, f32) {
    if is_selected { (1.0, 0.0) } else { (0.0, 0.0) }
}

fn passive_hover_spring(is_selected: bool) -> gpui::SpringAnimation<f32> {
    let (target, initial) = passive_spring_spec(is_selected);
    hover_spring(target).from(initial)
}

impl ListItemRow {
    /// 直接渲染为 `AnyElement`（不经过 `ViewElement` 包装：省去每行 3 次
    /// `with_id(type_name::<ListItemRow>())` 与视图层元素状态往返）。palette / recent
    /// 热列表调用本方法；`RenderOnce`/`IntoElement` 保留给既有单行调用方与单测。
    pub fn render_into(self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        let ListItemRow {
            id,
            spring_id,
            is_selected,
            accent,
            row_height,
            debug_selector: debug_selector_override,
            on_hover_select,
            on_activate,
            passive,
            animated,
            bottom_margin,
            children,
        } = self;
        // 默认弹簧键按 id 派生；热列表可经 `spring_id` 传预构造 ElementId 免每帧格式化。
        let spring_key = match spring_id {
            Some(key) => key,
            None => ElementId::from(format!("{}-bg", element_id_label(&id))),
        };
        let row_height = row_height.unwrap_or(30.);
        // 调试名默认由 id 派生：延迟到 debug_selector 实际调用（调试构建）才格式化，
        // 生产构建 no-op 且不付每行字符串分配。
        let id_for_debug = id.clone();
        let debug_selector = move || match &debug_selector_override {
            Some(sel) => sel(),
            None => element_id_label(&id_for_debug),
        };
        // 被动模式：根仅样式 + debug_selector，不创建交互元素（无 hitbox / element-state /
        // 鼠标监听）。仅 animated（selected/prev_selected 两行）挂弹簧背景；其余行完全不挂
        // AnimationElement（不建状态/Instant），静态透明与弹簧 0 端点视觉一致。
        if passive {
            let mut base = div()
                .debug_selector(debug_selector)
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .mx_1()
                .min_h(px(row_height))
                .rounded_md();
            if let Some(margin) = bottom_margin
                && margin > 0.0
            {
                base = base.mb(px(margin));
            }
            let base = base.children(children);
            if animated {
                return base
                    .with_spring(
                        spring_key,
                        passive_hover_spring(is_selected),
                        move |this, v| this.bg(accent.opacity(v)),
                    )
                    .into_any_element();
            }
            return base.into_any_element();
        }
        let mut root = div()
            .id(id)
            .debug_selector(debug_selector)
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .mx_1()
            .min_h(px(row_height))
            .rounded_md()
            .cursor(CursorStyle::PointingHand);
        if let Some(margin) = bottom_margin
            && margin > 0.0
        {
            root = root.mb(px(margin));
        }
        let root = root.children(children);
        // 悬停上抛（组件只转发；宿主做 selected + notify，不在此处 notify）。
        let root = root.when_some(on_hover_select, |this, cb| {
            this.on_hover(move |h, window, cx| cb(*h, window, cx))
        });
        // 点击执行上抛。
        let root = root.when_some(on_activate, |this, cb| {
            this.on_click(move |event, window, cx| cb(event, window, cx))
        });
        // 选中/悬停背景弹簧：`is_selected` 决定收敛 target，透明度经 `hover_spring` 单调。
        root.with_spring(
            spring_key,
            hover_spring(if is_selected { 1.0 } else { 0.0 }),
            move |this, v| this.bg(accent.opacity(v)),
        )
        .into_any_element()
    }
}

impl RenderOnce for ListItemRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.render_into(window, cx)
    }
}

impl IntoElement for ListItemRow {
    type Element = ViewElement<Self>;

    #[track_caller]
    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext, px};
    use std::{cell::Cell, rc::Rc};

    /// 判别式（P1-1）：选中行必须 `.from(0.0)` 淡入、上一选中行（新挂载）必须
    /// `.from(0.0)` 避免闪现全亮（gpui 新挂载弹簧默认 initial=target）。实际渲染接线：
    /// 仅 selected=true 的首帧未 settle → 请求 1 个动画帧；prev_selected 首帧即已收敛 →
    /// 不请求（撤掉任一 `.from` 分别令计数变 0 或 2 → 红）。
    #[gpui::test]
    fn passive_spring_from_values_start_fade_in_and_fade_out(cx: &mut TestAppContext) {
        assert_eq!(
            passive_spring_spec(true),
            (1.0, 0.0),
            "新选中行弹簧 target=1 必须从 0 淡入"
        );
        assert_eq!(
            passive_spring_spec(false),
            (0.0, 0.0),
            "新挂载上一选中行弹簧 target=0 必须从 0 起跑，避免闪现全亮"
        );

        struct SpringWiringHarness;
        impl Render for SpringWiringHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("spring-wiring-wrap")
                    .w(px(400.))
                    .h(px(200.))
                    .child(
                        ListItemRow::new("li-fade-in")
                            .passive()
                            .animated(true)
                            .selected(true)
                            .accent(gpui::hsla(0.60, 0.60, 0.60, 1.0))
                            .content(div().text_size(px(12.)).child("Fade In"))
                            .render_into(window, cx),
                    )
                    .child(
                        ListItemRow::new("li-fade-out")
                            .passive()
                            .animated(true)
                            .selected(false)
                            .accent(gpui::hsla(0.60, 0.60, 0.60, 1.0))
                            .content(div().text_size(px(12.)).child("Prev"))
                            .render_into(window, cx),
                    )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| SpringWiringHarness);

        let first = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(
            first, 1,
            "仅.selected(true) 行应从 0 淡入并请求动画帧；prev_selected 新挂载应从 0 已收敛"
        );

        let mut frames = 0usize;
        loop {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            if ran == 0 {
                break;
            }
            frames += 1;
            assert!(frames < 300, "淡入弹簧应在合理帧数内收敛");
        }
        assert!(
            frames > 1,
            "选中行淡入应跨多帧推进后才收敛，实际 {frames} 帧"
        );
    }

    /// 测试宿主：同时渲染选中 (`li-row-sel`) 与未选中 (`li-row`) 两行对照，共享
    /// `on_activate` / `on_hover_select` 回调计数。
    struct Harness {
        activations: Rc<Cell<usize>>,
        hover_selects: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let activations = self.activations.clone();
            let hover_selects = self.hover_selects.clone();
            div()
                .id("wrap")
                .w(px(400.))
                .h(px(200.))
                .child(
                    ListItemRow::new("li-row")
                        .accent(gpui::hsla(0.60, 0.60, 0.60, 1.0))
                        .content(div().text_size(px(12.)).child("Item A"))
                        .on_hover_select(move |_, _, _| hover_selects.set(hover_selects.get() + 1))
                        .on_activate(move |_, _, _| activations.set(activations.get() + 1)),
                )
                .child(
                    ListItemRow::new("li-row-sel")
                        .selected(true)
                        .accent(gpui::hsla(0.60, 0.60, 0.60, 1.0))
                        .content(div().text_size(px(12.)).child("Item B")),
                )
        }
    }

    fn harness(
        cx: &mut TestAppContext,
    ) -> (&mut VisualTestContext, Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let activations = Rc::new(Cell::new(0));
        let hover_selects = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let activations = activations.clone();
            let hover_selects = hover_selects.clone();
            move |_, _| Harness {
                activations,
                hover_selects,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        (cx, activations, hover_selects)
    }

    /// 渲染：选中与未选中两行都在场、内容文本参与布局（宽>0）；整链路无 panic
    /// （headless 读不到弹簧背景色，故只断 bounds——选中差异由两级弹簧 rely 真机）。
    #[gpui::test]
    fn selected_and_plain_render(cx: &mut TestAppContext) {
        let (cx, _, _) = harness(cx);
        for id in ["li-row", "li-row-sel"] {
            let row = cx.debug_bounds(id).expect("行应渲染");
            assert!(
                row.size.width.as_f32() > 0.,
                "content 文本应参与布局（宽>0）：{id}"
            );
        }
    }

    /// 点击命中区 → `on_activate` 触发一次。
    #[gpui::test]
    fn click_fires_on_activate(cx: &mut TestAppContext) {
        let (cx, activations, _) = harness(cx);
        let row = cx.debug_bounds("li-row").expect("行应在场");
        cx.simulate_click(row.center(), Modifiers::default());
        assert_eq!(activations.get(), 1, "点击列表项应触发 on_activate");
    }

    /// 悬停进入 → `on_hover_select` 上抛（计数 ≥1）；移出 → 再次上抛（计数增长）。
    #[gpui::test]
    fn hover_invokes_on_hover_select(cx: &mut TestAppContext) {
        let (cx, _, hover_selects) = harness(cx);
        let row = cx.debug_bounds("li-row").expect("行应在场");

        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let after_enter = hover_selects.get();
        assert!(
            after_enter >= 1,
            "悬停进入应调用 on_hover_select，got={after_enter}"
        );

        cx.simulate_mouse_move(gpui::point(px(200.), px(150.)), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert!(
            hover_selects.get() > after_enter,
            "悬停移出应再次调用 on_hover_select，after_enter={after_enter} now={}",
            hover_selects.get()
        );
    }

    /// 被动模式判别式：直接 `render_into` 的行根仍被 `debug_bounds` 记录（无 id 也
    /// 记录）且布局/内容宽 > 0；即使传了 on_hover_select / on_activate 也**不注册**
    /// 任何监听（hover/click 计数恒 0）——证明行已变为纯视觉被动渲染。
    #[gpui::test]
    fn passive_row_renders_without_listeners(cx: &mut TestAppContext) {
        struct PassiveHarness {
            hover: Rc<Cell<usize>>,
            activate: Rc<Cell<usize>>,
        }
        impl Render for PassiveHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let hover = self.hover.clone();
                let activate = self.activate.clone();
                div().id("wrap-passive").w(px(400.)).h(px(200.)).child(
                    ListItemRow::new("li-passive")
                        .passive()
                        .selected(true)
                        .accent(gpui::hsla(0.60, 0.60, 0.60, 1.0))
                        .content(div().text_size(px(12.)).child("Passive Item"))
                        .on_hover_select(move |_, _, _| hover.set(hover.get() + 1))
                        .on_activate(move |_, _, _| activate.set(activate.get() + 1))
                        .render_into(window, cx),
                )
            }
        }
        let hover = Rc::new(Cell::new(0usize));
        let activate = Rc::new(Cell::new(0usize));
        let (_, cx) = cx.add_window_view({
            let hover = hover.clone();
            let activate = activate.clone();
            move |_, _| PassiveHarness { hover, activate }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let row = cx
            .debug_bounds("li-passive")
            .expect("被动行无 id 仍应被 debug_selector 记录");
        assert!(row.size.width.as_f32() > 0., "被动行内容应参与布局");
        assert!(
            (row.size.height.as_f32() - 30.0).abs() <= 1.0,
            "被动行最小高应仍为 30，实际 {}",
            row.size.height.as_f32()
        );
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert_eq!(hover.get(), 0, "被动行不得注册 hover 监听");
        assert_eq!(activate.get(), 0, "被动行不得注册 click 监听");
    }
}
