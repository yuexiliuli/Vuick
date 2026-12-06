//! 动效：全套 hover 淡入/淡出与布局宽度过渡的统一弹簧参数与助手（P2-10）。
//!
//! 全站 hover 背景共用一个临界阻尼弹簧（无过冲——欠阻尼会让 alpha 冲过 1
//! 视觉发白），收敛约 60-75ms；需要动的地方用 [`hover_spring`] 包
//! `with_spring`，不要在调用点自行造参数。`reduce_motion` 由 gpui
//! `with_spring` 自动尊重（直接落端点、不调度帧）。
//!
//! [`hoverable`] 把「`use_keyed_state(..-hover..)` + `on_hover{set+notify(view_id)}` +
//! `hover_bg_fade`」三段式样板收敛为一层接线助手（sidebar 目录/搜索/文件树等列表行、
//! 按钮等 ~20 处同构骨架；shell 轮统一迁移调用点，本轮只新增助手）。

use std::time::Duration;

use gpui::{
    AnimationExt, App, ElementId, Hsla, IntoElement, SpringAnimation, SpringAnimationElement,
    SpringConfig, SpringState, StatefulInteractiveElement, Styled, Window,
};

/// hover 淡入刚度 k：omega≈89 rad/s，临界阻尼下 1% 以内约 75ms
///（P4-2 复盘：原 3200 ≈ 120ms 收敛，侧边栏列表 hover 感知迟缓，提速 2.5×）。
pub(crate) const HOVER_STIFFNESS: f32 = 8000.0;
/// 0..1 透明度收敛容差（≈0.2%，肉眼不可辨）。
pub(crate) const HOVER_EPSILON: f32 = 0.002;

/// 0..1 hover 透明度弹簧（临界阻尼：damping=2√k，mass=1，无过冲）。
pub fn hover_spring(target: f32) -> SpringAnimation<f32> {
    SpringAnimation::new(SpringConfig::new(
        HOVER_STIFFNESS,
        2.0 * HOVER_STIFFNESS.sqrt(),
        1.0,
    ))
    .to(target)
    .with_epsilon(HOVER_EPSILON)
}

/// 最小安全视觉时长（ms）：`from_visual` 输入 ≤0 时钳制到该值，避免除零 / NaN。
///（参照 Springs.cs `FromVisual` 对 ≤0 直接抛异常；本仓 UI 助手走全函数口径，
///  debug 构建用 `debug_assert` 暴露调用 bug，release 回落最小可行值。）
const MIN_VISUAL_DUR_MS: f32 = 1.0;

/// `estimate_settle` 收敛阈值（参照 Arc `EstimateSettle` 默认参数）：从单位位移、静止
/// 出发，位移（离目标）≤ 0.005 且速度 ≤ 0.01 单位/秒视为收敛条件。
const SETTLE_REST_DELTA: f32 = 0.005;
const SETTLE_REST_SPEED: f32 = 0.01;

/// 把「视觉时长 + 回弹量」换算成物理弹簧参数（m=1），供 gpui `with_spring` 消费。
/// 逐字转写自参照 Arc `SpringSpec.FromVisual`（tk_arc Springs.cs:12-22）：
///
/// ```text
/// dur_s = dur_ms / 1000              // 视觉时长（秒）
/// root  = 2π / (1.2 · dur_s)         // 自然角频率 ω₀
/// k     = root²                      // 刚度
/// ζ     = clamp(1 − bounce, 0.05, 1) // 阻尼比
/// c     = 2ζ·√k                      // 阻尼系数
/// ```
///
/// 语义：
/// - `dur_ms`：视觉时长（ms），只决定 ω₀（越长收敛越慢），与任何物理约束无关；
/// - `bounce`：0..1 回弹量。0 = 临界阻尼（不超调，hover 背景类）；>0 = 欠阻尼过冲
///   振荡（图标弹出 / 形状变形类）。`1−bounce` 被 clamp 到 [0.05, 1]：bounce≥0.95
///   仍保留最低 0.05 阻尼，杜绝干净振荡永不收敛。
pub fn from_visual(dur_ms: f32, bounce: f32) -> SpringConfig {
    debug_assert!(dur_ms > 0.0, "from_visual：视觉时长必须为正，收到 {dur_ms}ms");
    let dur_s = dur_ms.max(MIN_VISUAL_DUR_MS) / 1000.0;
    let root = std::f32::consts::TAU / (1.2 * dur_s);
    let k = root * root;
    let zeta = (1.0 - bounce).clamp(0.05, 1.0);
    SpringConfig::new(k, 2.0 * zeta * k.sqrt(), 1.0)
}

/// 估算弹簧从「单位位移 + 静止」收敛到目标所需的时长（闭式解采样）。
/// 语义转写自参照 Arc `SpringSpec.EstimateSettle`（tk_arc Springs.cs:38-58）：
///
/// ```text
/// dt = 1/240s 步长；沿闭式解从 x₀=−1、v₀=0 出发逐点采样；
/// |x| ≤ SETTLE_REST_DELTA 且 |v| ≤ SETTLE_REST_SPEED 并持续 ≥0.25s → 判定收敛，
/// 返回「最后一次还超阈值」的时刻（至少 1 步 = 1/240s）；
/// 恒不收敛（如无损弹簧）→ 扫描到 10s 上限返回 ≈10s（参照 cap 语义，
/// 对应 gpui `settle_time` 的无损 Duration::MAX）。
/// ```
///
/// 位移/速度用 gpui `SpringConfig::step`（与渲染器同一精确闭式解 = 阻尼谐振子解析
/// 传播矩阵，数值等价参照 `SpringSolver.Evaluate`），不在本仓重复推导三区间公式——
/// 本函数对齐的是参照的「阈值 + 0.25s 尾窗」收敛语义。
pub fn estimate_settle(config: SpringConfig) -> Duration {
    const DT: f32 = 1.0 / 240.0;
    const TRAIL: f32 = 0.25;
    const CAP_SECS: f32 = 10.0;
    // 起点：位置 0、目标 1 ⇒ 初始位移（离目标）= −1（单位位移），静止。
    let start = SpringState {
        position: 0.0,
        velocity: 0.0,
    };
    let mut t = 0.0;
    let mut last_outside = 0.0;
    while t < CAP_SECS {
        let s = config.step(start, 1.0, t);
        let (x, v) = ((s.position - 1.0).abs(), s.velocity.abs());
        if x > SETTLE_REST_DELTA || v > SETTLE_REST_SPEED {
            last_outside = t;
        } else if t - last_outside > TRAIL {
            break;
        }
        t += DT;
    }
    Duration::from_secs_f32(last_outside.max(DT))
}

/// 给元素包一层「hover 背景淡入」：悬停时把背景从透明淡入到 `fill`、
/// 移出淡出。`fill` 自带目标 alpha（`opacity` 是乘性，v=1 时即为 `fill` 原色，
/// 视觉语义不变），只动过渡时序。
pub fn hover_bg_fade<E>(
    el: E,
    id: impl Into<ElementId>,
    fill: Hsla,
    hovered: bool,
) -> SpringAnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    el.with_spring(
        id,
        hover_spring(if hovered { 1.0 } else { 0.0 }),
        move |this, v| this.bg(fill.opacity(v)),
    )
}

/// 把 [`ElementId`] 压成可读标签串（生成兄弟 / 派生 id 用：hover 状态键、弹簧键等）。
///
/// `Name` / `NamedInteger` 取回原始串，其余变体退回 `Debug` 表示（只求唯一可读，
/// 不追求还原）。
pub(crate) fn element_id_label(id: &ElementId) -> String {
    match id {
        ElementId::Name(name) => name.to_string(),
        ElementId::NamedInteger(name, n) => format!("{name}-{n}"),
        other => format!("{other:?}"),
    }
}

/// 悬停接线助手：一轮收敛 shell 内 ~20 处「`use_keyed_state(..-hover..)` +
/// `on_hover{set+notify(view_id)}` + `hover_bg_fade`」三段式样板。
///
/// - `id`：调用方元素的键控 id（列表行 / 按钮等；`el` 应为带该 id 的 stateful 元素，
///   GPUI 命中测试需要元素有 id 才能触发 `on_hover`）；
/// - `fill`：悬停背景 target 色（自身 alpha 保留，透明度由弹簧 0..1 调制，语义同
///   [`hover_bg_fade`]）；
/// - `window` / `cx`：渲染期上下文（读/写 keyed 悬停态、`notify` 宿主视图）。
///
/// 内部悬停状态键与弹簧键由 `id` 派生（`{label}-hover` / `{label}-hover-bg`，
/// [`element_id_label`]），避免与元素自身 id 撞键。返回弹簧包装后的元素：
/// 悬停 `true` 时背景淡入 `fill`、移出淡出，收敛曲线与全站统一（[`hover_spring`]），
/// `reduce_motion` 自动尊重。
pub fn hoverable<E>(
    el: E,
    id: impl Into<ElementId>,
    fill: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> SpringAnimationElement<E>
where
    E: IntoElement + StatefulInteractiveElement + Styled + 'static,
{
    let id = id.into();
    let label = element_id_label(&id);
    let hover_key = ElementId::from(format!("{label}-hover"));
    let spring_key = ElementId::from(format!("{label}-hover-bg"));
    let hover = window.use_keyed_state(hover_key, cx, |_, _| false);
    let hovered = *hover.read(cx);
    let view_id = window.current_view();
    let st = hover.clone();
    el.on_hover(move |h, _window, cx| {
        // 只在悬停态**实际翻转**时通知宿主——连续/重复上报同值不白重建一帧
        // （hover 通知命中范围收窄，视觉不变：高亮/弹簧仍按翻转起停）。
        let changed = st.update(cx, |v, _| {
            let old = *v;
            *v = *h;
            old != *h
        });
        if changed {
            cx.notify(view_id);
        }
    })
    .with_spring(
        spring_key,
        hover_spring(if hovered { 1.0 } else { 0.0 }),
        move |this, v| this.bg(fill.opacity(v)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement, Modifiers, Render, TestAppContext, Styled, Window, div, point,
        px,
    };

    /// 悬停接线测试宿主：用共享单元格计数宿主 render 次数——`hoverable` 的
    /// `on_hover → notify(view_id)` 会把每次 hover 切换反映成一次宿主重绘。
    struct Harness {
        render_count: std::rc::Rc<std::cell::Cell<usize>>,
        fill: Hsla,
    }

    impl Render for Harness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.render_count.set(self.render_count.get() + 1);
            let fill = self.fill;
            hoverable(
                div()
                    .id("hover-target")
                    .absolute()
                    .left(px(60.))
                    .top_0()
                    .size(px(40.)),
                "hover-target",
                fill,
                window,
                cx,
            )
        }
    }

    /// hover 切换：模拟鼠标移入目标中心 → 宿主重绘一次（hover=true）；移出 → 再重绘
    /// 一次（hover=false）。两段都驱动（enter + leave 都接线），且整链路无 panic。
    #[gpui::test]
    fn hover_toggles_notify_host_on_enter_and_leave(cx: &mut TestAppContext) {
        let render_count = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let render_count = render_count.clone();
            move |_, _| Harness {
                render_count,
                fill: gpui::hsla(0.60, 0.60, 0.60, 1.0),
            }
        });
        // 目标在 (60..100, 0..40)；初始指针在 (0,0)（窗口左上）在目标外。
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let base = render_count.get();

        // 移入目标中心 (80,20) → hover 过渡在下一拍（重绘推进 `window.defer` 的监听）
        // 触发 on_hover(true) → notify 宿主。
        cx.simulate_mouse_move(point(px(80.), px(20.)), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert!(
            render_count.get() > base,
            "悬停进入应触发宿主重绘（on_hover + notify），base={base} now={}",
            render_count.get()
        );
        let after_enter = render_count.get();

        // 移出到目标外 (200,200)：指针下无元素，悬停过渡靠下一拍重绘（paint 期的
        // defer 监听）触发 on_hover(false) → notify 宿主。
        cx.simulate_mouse_move(point(px(200.), px(200.)), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert!(
            render_count.get() > after_enter,
            "悬停移出应再次触发宿主重绘，after_enter={after_enter} now={}",
            render_count.get()
        );
    }

    /// `from_visual` 与参照公式数值一致（判别：撤掉 from_visual → 本测试红）。
    /// 推导式（参照 `SpringSpec.FromVisual`，tk_arc Springs.cs:12-22）：
    ///   dur_s = dur_ms/1000；root = 2π/(1.2·dur_s)；k = root²；
    ///   ζ = clamp(1−bounce, 0.05, 1)；c = 2ζ·√k。
    #[test]
    fn from_visual_matches_reference_formula() {
        // 独立 f64 实现同一公式作参照（防 f32 精度掩盖公式偏差）。
        fn ref_k_c(dur_ms: f64, bounce: f64) -> (f64, f64) {
            let dur_s = dur_ms / 1000.0;
            let root = std::f64::consts::TAU / (1.2 * dur_s);
            let k = root * root;
            let zeta = (1.0 - bounce).clamp(0.05, 1.0);
            (k, 2.0 * zeta * k.sqrt())
        }
        // Arc 预设 + ζ 钳制边界逐个对拍。
        for (dur_ms, bounce) in [
            (400.0, 0.0),  // Arc Smooth
            (260.0, 0.12), // Arc Snappy
            (420.0, 0.16), // Arc Morph
            (250.0, 0.0),  // Arc Quick
            (330.0, 0.0),  // Arc Settle
            (1000.0, 0.5),
            // ζ 钳制边界：bounce=1.5 → 1−bounce=−0.5 → ζ=0.05；bounce=−0.5 → 1.5 → ζ=1。
            (200.0, 1.5),
            (200.0, -0.5),
        ] {
            let c = from_visual(dur_ms, bounce);
            let (ek, ec) = ref_k_c(dur_ms as f64, bounce as f64);
            assert!(
                (c.stiffness as f64 - ek).abs() <= 1e-3 * ek.max(1.0),
                "k 与参照公式不一致：from_visual({dur_ms}, {bounce}).stiffness={} ≠ {ek}",
                c.stiffness
            );
            assert!(
                (c.damping as f64 - ec).abs() <= 1e-3 * ec.max(1.0),
                "c 与参照公式不一致：from_visual({dur_ms}, {bounce}).damping={} ≠ {ec}",
                c.damping
            );
            assert_eq!(c.mass, 1.0, "m 恒为 1（参照 Mass=1.0 默认）");
        }
        // 手算两个代表性预设做可读快照（推导式同前）：
        // Smooth(400ms,0)：root=2π/(1.2·0.4)=13.08997 → k=13.08997²≈171.35、c=2·13.08997≈26.18。
        let smooth = from_visual(400.0, 0.0);
        assert!(
            (smooth.stiffness - 171.35).abs() < 0.2,
            "Smooth k 应≈171.35：{}",
            smooth.stiffness
        );
        assert!(
            (smooth.damping - 26.18).abs() < 0.2,
            "Smooth c 应≈26.18：{}",
            smooth.damping
        );
        // Quick(250ms,0)：root=2π/(1.2·0.25)=20.94395 → k≈438.65、c≈41.89。
        let quick = from_visual(250.0, 0.0);
        assert!(
            (quick.stiffness - 438.65).abs() < 0.5,
            "Quick k 应≈438.65：{}",
            quick.stiffness
        );
        assert!(
            (quick.damping - 41.89).abs() < 0.2,
            "Quick c 应≈41.89：{}",
            quick.damping
        );
    }

    /// `estimate_settle`「时长可估」：返回时长落在推导区间 + 随视觉时长同向伸缩。
    /// 推导（临界阻尼，x(t)=−e^(−ω₀t)(1+ω₀t)、v(t)=e^(−ω₀t)·ω₀²t）：
    ///   幅值门槛 |x|≤0.005 → e^(−y)(1+y)=0.005 → y≈7.44；
    ///   速度门槛 |v|≤0.01 → e^(−y)·y=0.01/ω₀ → y≈9.4~9.9（主导，更慢）；
    ///   400ms：ω₀=13.09 → t≈0.72s；250ms：ω₀=20.94 → t≈0.47s。
    /// 采样（1/240s 步长 + 0.25s 尾窗）返回「最晚出界时刻」落在两门槛之间。
    #[test]
    fn estimate_settle_scales_with_visual_duration() {
        let s400 = estimate_settle(from_visual(400.0, 0.0)).as_secs_f32();
        assert!(
            (0.55..=0.85).contains(&s400),
            "Smooth(400ms,0) settle 应≈0.72s（推导），实际 {s400}s"
        );
        let s250 = estimate_settle(from_visual(250.0, 0.0)).as_secs_f32();
        assert!(
            (0.34..=0.55).contains(&s250),
            "Quick(250ms,0) settle 应≈0.47s（推导），实际 {s250}s"
        );
        // settle 时长 ∝ dur（时间常数 1/ω₀ ∝ dur）：400/250 = 1.6。
        assert!(s250 < s400, "更短视觉时长应收敛更快：{s250} < {s400}");
        let ratio = s400 / s250;
        assert!(
            (1.2..=1.8).contains(&ratio),
            "settle 比应 ∝ dur（理论 400/250=1.6），实际 {ratio}"
        );
        // 欠阻尼（bounce>0）过冲振荡仍可估，时长同数量级。
        let snappy = estimate_settle(from_visual(260.0, 0.12)).as_secs_f32();
        assert!(
            snappy.is_finite() && (0.2..2.0).contains(&snappy),
            "Snappy(260ms,0.12) settle 可估，实际 {snappy}s"
        );
    }

    /// 无损（damping=0）不收敛 → settle 顶到 10s 上限（参照 cap 语义，对应
    /// gpui `settle_time` 的无损 Duration::MAX）。
    #[test]
    fn estimate_settle_undamped_caps_at_ten_seconds() {
        let d = estimate_settle(SpringConfig::new(100.0, 0.0, 1.0)).as_secs_f32();
        assert!(d >= 9.9, "无损弹簧不收敛，应顶到 10s 上限，实际 {d}s");
    }
}
