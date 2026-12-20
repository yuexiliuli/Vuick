//! 预览 / WYSIWYG 渲染元素。
//!
//! 统一 `md_wy` WyEditor 右栏/全屏宿主（`md_wy_host_children` + 占位）、WYSIWYG 活区
//! 左面板宿主（`render_live_area` / `drive_wy_host`）、编辑区/预览区共用 Ctrl+滚轮缩放
//! 叠层（`zoom_overlay`，宿主缩放入口的唯一转发点）与输入拦截层。两个滚动预览面的
//! 「滚动容器 + 自绘纵向滚动条叠层」统一收敛到 `ui::scroll_panel::ScrollPanelBuilder`（对齐
//! shell_sidebar），活区经构建器 `on_container_mouse_down` 注入容器级点击事件。媒体/
//! PDF 查看器元素（`preview_element`）供 shell 的媒体渲染分支复用。
//!
//! 主题色（`panel_bg` / `text_primary` / `text_minor`）由宿主 chrome 提供、经参数传入
//! （域不直读宿主 `EditorApp`）；`zoom_overlay` / `on_drop` 的宿主副作用经
//! [`crate::host::PreviewHost`] 反调。

// 预览渲染逐参数传参 → 放行
#![allow(clippy::too_many_arguments)]

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    div, px, Context, ExternalPaths, Hsla, InteractiveElement, IntoElement, ParentElement,
    ScrollDelta, ScrollHandle, ScrollWheelEvent, Styled, Window,
};
use markdown_wysiwyg::WyEditor;
use shell_core::{AppModel, EditorTab, MediaReader, LIVE_BODY_PAD_Y};

use crate::sticky::sticky_overlay;
use crate::PreviewHost;

/// 当前选项卡的预览视图：图片选项卡用 `ImageViewer`（自处理滚轮），
/// 视频选项卡用 `VideoViewer`（M1 首帧静态阅读），PDF 选项卡用 `PdfViewer`
///（整页原样），其余（MD / EPUB）用统一 WyEditor 只读宿主（M5-B5 P4-2：
/// `MarkdownPreview` 已删）。预览未创建 → 空元素兜底。
pub fn preview_element(tab: &EditorTab) -> gpui::AnyElement {
    match &tab.payload.reader {
        MediaReader::Image(img) => img.clone().into_any_element(),
        #[cfg(feature = "video")]
        MediaReader::Video(vid) => vid.clone().into_any_element(),
        MediaReader::Pdf(pdf) => pdf.clone().into_any_element(),
        MediaReader::None => tab
            .payload.md_wy
            .clone()
            .map(|w| w.into_any_element())
            .unwrap_or_else(|| gpui::div().into_any_element()),
    }
}

/// 是否开启本覆盖层滚轮的诊断探针（`VUICK_WHEEL=1`，进程内缓存一次）：与 PDF
/// 侧 `[VIEW-WHEEL]` 探针（`VUICK_PDF_TIMING=1`）对位，两处日志确认 Ctrl+滚轮
/// 的修饰键命中（ev_ctrl / win_ctrl）与事件是否到达查看器。
fn wheel_probe() -> bool {
    static EN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *EN.get_or_init(|| {
        std::env::var_os("VUICK_WHEEL").is_some_and(|v| v == "1" || v == "true")
    })
}

/// 编辑区 / 预览区共用的 Ctrl+滚轮缩放覆盖层（Ctrl+滚轮改全局字号；普通滚轮透传）。
/// 挂在整个内容区之上（最后绘制、命中测试最靠前），让编辑区与预览区都以同一个
/// `preview_change_font_size` 为唯一缩放入口，三处（编辑/预览/WYSIWYG）字号保持一致。
/// ⚠️ 只挂在「不自处理滚轮的文本宿主」之上：PDF / 图片 / 视频 等自带阅读器一律不挂
/// （见 shell `render_preview_pane` / `render_fullscreen_preview`）——否则本层作为最靠前
/// 命中在 Ctrl+滚轮时先消费并 stop_propagation，媒体自身缩放失效。
pub fn zoom_overlay<H: PreviewHost>(cx: &mut Context<H>) -> gpui::AnyElement {
    div()
        .id("zoom-overlay")
        .debug_selector(|| "zoom-overlay".into())
        .absolute()
        .left(px(0.))
        .right(px(0.))
        .top(px(0.))
        .bottom(px(0.))
        .on_scroll_wheel(cx.listener(
            |this: &mut H,
             event: &ScrollWheelEvent,
             window: &mut Window,
             cx| {
                if wheel_probe() {
                    eprintln!(
                        "[SHELL-WHEEL] zoom_overlay ev_ctrl={} win_ctrl={}",
                        event.modifiers.control,
                        window.modifiers().control,
                    );
                }
                if !event.modifiers.control {
                    return;
                }
                let delta_y = match event.delta {
                    ScrollDelta::Lines(lines) => lines.y,
                    ScrollDelta::Pixels(pixels) => f32::from(pixels.y),
                };
                // 实测本平台：向上滚动 delta.y>0 → 放大；向下滚动 delta.y<0 → 缩小
                let step = delta_y.clamp(-1.0, 1.0);
                if step != 0.0 {
                    this.preview_change_font_size(step, cx);
                }
                cx.stop_propagation();
            },
        ))
        .into_any_element()
}

/// 大 Markdown 异步打开且 `md_wy` 尚未就绪时的全宽加载占位（默认 live2 首帧：
/// `live_edit=true` 的 `app-live-body` 内，不渲染源码/分屏/分割线）。文案「正在打开
/// Markdown…」；样式走主题 token（`panel_bg` / `text_minor`）。
pub fn live_open_pending_placeholder(panel_bg: Hsla, text_minor: Hsla) -> gpui::AnyElement {
    div()
        .id("editor-area")
        .debug_selector(|| "editor-area".into())
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .bg(panel_bg)
        .overflow_hidden()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("live-open-pending-label")
                .debug_selector(|| "live-open-pending-label".into())
                .text_color(text_minor)
                .text_size(px(13.))
                .child("正在打开 Markdown…"),
        )
        .into_any_element()
}

/// live2 未就绪期间的全区域**透明输入拦截层**（形态对齐 [`zoom_overlay`]）：absolute
/// inset_0 透明层 + `.occlude()`（GPUI 原生遮挡：阻断其下所有鼠标交互，含滚轮）
/// ——不画任何视觉（样式零散落，全走宿主父容器底色）。鼠标被整块吞掉，
/// 键盘焦点在 toggle ON 时已移给 live2 空壳（不达源码编辑区）。
pub fn live_pending_input_overlay() -> gpui::AnyElement {
    div()
        .id("live-pending-input-overlay")
        .debug_selector(|| "live-pending-input-overlay".into())
        .absolute()
        .inset_0()
        .occlude()
        .into_any_element()
}

/// 统一 WyEditor 宿主驱动（live2 左面板 / 右栏预览 / 全屏预览共用）：渲染期注入
/// 宿主滚动句柄 + 内容顶部内衬，推入当前视口顶部（元素局部 y = 滚动偏移 − 顶部
/// 内衬），再 `prepare_font_zoom`——字号变化时 WyEditor 在 render 期按新字号重建帧
/// 并把锚点块的精确位置写回宿主滚动句柄（prepaint 读偏移之前完成），
/// Ctrl+滚轮缩放**无缝**、不带动滚动位置（收敛自驱动在 WyEditor 元素 prepaint）。
///
/// **Sticky Scroll pad 链审计（设计 E2 / A2，最高风险面）**：先以**当前帧**宿主偏移
/// 算 `local_top`（**base pad 语义** = `LIVE_BODY_PAD_Y`，它是「内容坐标」视口顶，
/// 供链判定/锚点）调 `sync_sticky` 得 `sticky_px`；随后写宿主的偏移写入 pad 恒为
/// **base**（`set_host_scroll(…, LIVE_BODY_PAD_Y)`）——「写宿主 offset 用的 pad」与
/// local_top 的 base pad 二者各司其职；**视觉下移 `sticky_px` 完全交给宿主滚动容器
/// `#*-body` 的顶部内衬 `pt(LIVE_BODY_PAD_Y + sticky_px)` 承载（底部 `pb` 钉底不变）**。
/// 校验：`scroll_to_line` / `advance_zoom_restore` 以 base pad 写回 → 目标「内容顶」落到
/// band 之下（无 ±sticky 漂移，见设计 C1#4/#7）；底部最大滚动 offset 只多 sticky_px
/// （C1#5）；若把含 sticky pad 塞进 offset 写入路径，目标会落到 band 后面（视觉 y=0）
/// 且滚动同步键偏移 sticky_px——故**不改 offset 写入 pad**。
pub fn drive_wy_host<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    ed: &gpui::Entity<WyEditor>,
    vhand: &ScrollHandle,
    window: &mut Window,
    cx: &mut Context<H>,
) {
    let fs = model.borrow().font_size;
    // 「阅读面钉标题」门控：关 = 不调 `sync_sticky`（band 不渲染、内容 pad 回
    // `LIVE_BODY_PAD_Y`），开 = 现有 A2 行为（每帧重算链 + 缓存 sticky_px）。
    let md_sticky_scroll = model.borrow().md_sticky_scroll;
    let local_top = (-vhand.offset().y).max(gpui::px(0.)).as_f32() - LIVE_BODY_PAD_Y;
    // cap 用的可视高优先取**滚动容器真实视口高**（`vhand.bounds()` 上一帧 paint 写）——
    // 对齐 editor `sticky_cap`（≤25% 视口）；未就绪（首帧 bounds=0）回退窗口高。
    let view_h = if vhand.bounds().size.height > gpui::px(0.) {
        vhand.bounds().size.height.as_f32()
    } else {
        window.viewport_size().height.as_f32()
    };
    ed.update(cx, |ed, _| {
        if md_sticky_scroll {
            ed.sync_sticky(local_top, view_h);
        }
        ed.set_host_scroll(Some(vhand.clone()), LIVE_BODY_PAD_Y);
        ed.set_viewport_top(local_top); // 用缩放前旧顶捕捉锚点
        ed.prepare_font_zoom(gpui::px(fs), window);
    });
}

/// WYSIWYG（live2）左面板：宿主滚动容器 + 自绘纵向滚动条 + Ctrl+滚轮缩放。
/// 渲染期把全局字号推进到 WYSIWYG，并做**缩放视口锚定**（对齐 view / editor）：
/// 注入宿主滚动句柄 + 内容顶部内衬，推入当前视口顶部（元素局部 y = scroll 偏移 −
/// 顶部内衬），再 `prepare_font_zoom`——字号变化时 WyEditor 在 render 期按新字号
/// 重建帧并把锚点块的精确位置写回宿主滚动句柄（prepaint 读偏移之前完成），
/// Ctrl+滚轮缩放**无缝**、不带动滚动位置。
pub fn render_live_area<H: PreviewHost>(
    model: &Rc<RefCell<AppModel>>,
    ed: &gpui::Entity<WyEditor>,
    window: &mut Window,
    grow: f32,
    cx: &mut Context<H>,
    panel_bg: Hsla,
    text_primary: Hsla,
) -> gpui::AnyElement {
    let active = model.borrow().active_tab;
    let vhand = model.borrow().tabs[active].live_vscroll.clone();
    drive_wy_host(model, ed, &vhand, window, cx);
    let live_any = ed.clone().into_any_element();
    // 场景 B 转发句柄：`#live-scroll` 容器点击命中 WyEditor 下方空白 → 光标钳到
    // 内容末尾 + 聚焦（等效于点末尾后）。命中在 WyEditor 元素内 → 不转发（元素自身
    // `on_mouse_down` 走普通命中路径）；`#live-scroll` 覆盖 auto-grow 元素之下的整片
    // 可见空区（素材：元素高=内容高，底部空白在元素之外容器之内，普通点击到不了
    // WyEditor），选容器挂即覆盖。逻辑经 `ScrollPanelBuilder::on_container_mouse_down`
    // 整体搬进滚动容器（行为逐字，见 preview.rs 命中测试）。
    let live_ed = ed.clone();
    let text_color = text_primary;
    let fs = model.borrow().font_size;
    // Sticky Scroll（设计 A2）：内容下移 `sticky_px`（D3）——顶 pad =
    // `LIVE_BODY_PAD_Y + sticky_px`（`drive_wy_host` 已先 sync_sticky，链/占高为本帧）。
    // band 叠层见容器子件（`sticky_overlay`，位于 zoom_overlay 之下）。
    // 「阅读面钉标题」门控：关 = 不渲染 band + 内容 pad 回 `LIVE_BODY_PAD_Y`
    // （`drive_wy_host` 同步不调 `sync_sticky`，此处也不再读旧 sticky_px）。
    let md_sticky_scroll = model.borrow().md_sticky_scroll;
    let sticky_px = if md_sticky_scroll { ed.read(cx).sticky_px() } else { 0.0 };
    // 纵向滚动句柄（跨帧稳定）：`#live-scroll` 原生 `overflow_y_scroll` 在此
    // GPUI 不绘制可见滚动条，右侧 `Scrollbar::vertical` 自绘跟随它。
    let vhand = model.borrow().tabs[active].live_vscroll.clone();
    let live_scroll = ui::scroll_panel::ScrollPanelBuilder::new("live-scroll", vhand)
        .bar_id("live-vscrollbar-overlay")
        .on_container_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |_: &mut H,
                         ev: &gpui::MouseDownEvent,
                         window: &mut Window,
                         cx: &mut Context<H>| {
                // 仅处理严格落在 WyEditor 元素底下的空白（元素内点击由元素自身
                // on_mouse_down 消费，这里再放行不发重复转发——K15 冒泡不误触）。
                let Some(b) = live_ed.read(cx).last_bounds() else {
                    return;
                };
                if ev.position.y <= b.bottom() {
                    return;
                }
                // 光标立即钳到内容末尾；聚焦放到**本次鼠标派发之后**（`window.defer`）——
                // 实测同一次 mouse_down 派发链里存在把焦点抢走的监听（当场 `focus()` 会被
                // 后续监听覆盖成别的句柄），派发结束后的 defer 再断言一次才稳定
                //（headless 实测：defer 后窗口聚焦恒为 live2）。
                let fwd = live_ed.clone();
                live_ed.update(cx, |e, e_cx| e.move_caret_to_doc_end_focused(window, e_cx));
                window.defer(cx, move |window, cx| {
                    fwd.update(cx, |e, e_cx| {
                        e.move_caret_to_doc_end_focused(window, e_cx)
                    });
                });
                cx.notify();
            }),
        )
        .build(
            div()
                .id("live-body")
                .debug_selector(|| "live-body".into())
                .w_full()
                .px(px(12.))
                // 内容下移 sticky_px 只加**顶部**内衬（`pt(P+S)`），**底部保持 base**
                // （`pb(P)`，对齐 editor「bottom 钉底不变」）→ 底部最大滚动 offset 只多
                // sticky_px（C1#5），而非对称 py 的 +2×（底部会多出无关留白）。
                .pt(px(LIVE_BODY_PAD_Y + sticky_px))
                .pb(px(LIVE_BODY_PAD_Y))
                .text_size(px(fs))
                .text_color(text_color)
                .child(live_any),
        )
        .into_any_element();
    // 「阅读面钉标题」门控：关 = 不挂 band 叠层（空元素占位，零绘制/零命中），
    // 开 = 现有 A2 band。
    let sticky = if md_sticky_scroll {
        sticky_overlay(&ed, panel_bg, text_primary)
    } else {
        div().into_any_element()
    };
    div()
        .id("editor-area")
        .debug_selector(|| "editor-area".into())
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .flex_grow(grow)
        .min_w(px(0.))
        .min_h(px(0.))
        .bg(panel_bg)
        .overflow_hidden()
        .child(live_scroll)
        .child(sticky)
        .child(zoom_overlay::<H>(cx))
        .into_any_element()
}

/// A2：MD 右栏/全屏 WyEditor 预览宿主（对齐左栏活区 `render_live_area` 结构）：
/// 单一外层容器（`.overflow_hidden()`）+ 直接子件二件套（`ui::scroll_panel` 滚动面板
/// ［滚动容器 + 自绘纵向滚动条叠层］+ Ctrl+滚轮缩放叠层）。渲染期推进全局字号并做
/// **缩放视口锚定**（同左面板 `render_live_area`）：注入宿主滚动句柄 + 顶部内衬，推入
/// 当前视口顶部（元素局部 y），再 `prepare_font_zoom`——字号变化在 render 期按新字号
/// 重建帧并把锚点块精确位置写回 `ScrollHandle`。
pub fn md_wy_host_children<H: PreviewHost>(
    model: &Rc<RefCell<AppModel>>,
    window: &mut Window,
    cx: &mut Context<H>,
    fullscreen: bool,
    grow: f32,
    panel_bg: Hsla,
    text_primary: Hsla,
    text_minor: Hsla,
) -> gpui::AnyElement {
    let ed = crate::mdwy::md_wy_preview(&model.borrow()).expect("调用方已判定走 WyEditor 预览");
    // Step2：大文档异步整篇解析在途（`md_wy` 空壳尚未 `install_open`）→ 渲染
    // 「正在排版 Markdown 预览…」占位——打开一瞬间右栏即有视觉内容，不再全白
    // 等整篇 Doc::open。解析一完成（`is_loaded()==true`）下一帧自动切回正式宿主。
    if !ed.read(cx).is_loaded() {
        return md_wy_pending_placeholder(fullscreen, grow, panel_bg, text_minor);
    }
    let active = model.borrow().active_tab;
    let vhand = model.borrow().tabs[active].payload.md_wy_vscroll.clone();
    drive_wy_host(model, &ed, &vhand, window, cx);
    let fs = model.borrow().font_size;
    let any = ed.clone().into_any_element();
    let text_color = text_primary;
    // Sticky Scroll（设计 A2）：内容下移 `sticky_px`（D3）——顶 pad =
    // `LIVE_BODY_PAD_Y + sticky_px`（`drive_wy_host` 已先 sync_sticky）。band 叠层见
    // 容器子件（`sticky_overlay`，位于 zoom_overlay 之下）。
    // 「阅读面钉标题」门控：关 = 不渲染 band + 内容 pad 回 `LIVE_BODY_PAD_Y`。
    let md_sticky_scroll = model.borrow().md_sticky_scroll;
    let sticky_px = if md_sticky_scroll { ed.read(cx).sticky_px() } else { 0.0 };
    // 滚动面板收敛到 ui::scroll_panel::ScrollPanelBuilder（wrap/bar id 用原值，测试按
    // 这些 id 断言调试 bounds）；无容器事件钩子（md-wy 面无容器级点击处理）。
    let scroll = ui::scroll_panel::ScrollPanelBuilder::new("md-wy-scroll", vhand)
        .wrap_id("md-wy-scroll-wrap")
        .bar_id("md-wy-vscrollbar-overlay")
        .build(
            div()
                .id("md-wy-body")
                .debug_selector(|| "md-wy-body".into())
                .w_full()
                // 宿主水平内衬 = 预览内容列留白**单一来源** `PREVIEW_SIDE_GAP_PX`
                // （与 `markdown::view` 同源）：右侧留出肉眼可见间距，标题/正文最右字
                // 不贴右缘、不被自绘滚动条带盖住；滚动条叠层贴外层右缘，gap 在其内侧。
                .px(px(config::markdown::PREVIEW_SIDE_GAP_PX))
                .pt(px(LIVE_BODY_PAD_Y + sticky_px))
                .pb(px(LIVE_BODY_PAD_Y))
                .text_size(px(fs))
                .text_color(text_color)
                .child(any),
        )
        .into_any_element();
    // 「阅读面钉标题」门控：关 = 不挂 band 叠层（空元素占位，零绘制/零命中）。
    let sticky = if md_sticky_scroll {
        sticky_overlay(&ed, panel_bg, text_primary)
    } else {
        div().into_any_element()
    };
    let zoom_overlay = zoom_overlay::<H>(cx);
    if fullscreen {
        return div()
            .id("fullscreen-preview")
            .debug_selector(|| "fullscreen-preview".into())
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(panel_bg)
            .overflow_hidden()
            .child(scroll)
            .child(sticky)
            .child(zoom_overlay)
            .into_any_element();
    }
    let drop_paths = cx.listener(
        |this: &mut H, paths: &ExternalPaths, window: &mut Window, cx| {
            this.preview_open_dropped_paths(paths, window, cx);
        },
    );
    div()
        .id("preview-md-wy")
        .debug_selector(|| "preview-md-wy".into())
        .relative()
        .flex()
        .flex_col()
        // grow = 预览区占宽比例（与旧预览/左编辑区同为 flex 项：basis 0 + shrink 1）
        .flex_grow(grow)
        .flex_shrink_1()
        .flex_basis(px(0.))
        .min_w(px(0.))
        .bg(panel_bg)
        .overflow_hidden()
        // 预览区也可接收文件拖放
        .can_drop(|drag: &dyn Any, _w, _c| drag.downcast_ref::<ExternalPaths>().is_some())
        .on_drop(drop_paths)
        .child(scroll)
        .child(sticky)
        .child(zoom_overlay)
        .into_any_element()
}/// Step2：右栏 `md_wy` 未就绪（大文档后台整篇解析在途）时的「正在排版」占位。
/// 布局对齐旧 shell `render_editor_pending`（flex 居中 + 主题 muted 文字）；**容器**形态
/// 对齐 [`md_wy_host_children`] 外层（同一 `preview-md-wy` / `fullscreen-preview` 容器 id
/// 与 `flex_grow/shrink/basis/min_w` 参数），占位→内容切换不改变窗口列宽布局。样式全走
/// 主题 token（`panel_bg` / `text_minor`），禁止散落 rgba。
pub fn md_wy_pending_placeholder(
    fullscreen: bool,
    grow: f32,
    panel_bg: Hsla,
    text_minor: Hsla,
) -> gpui::AnyElement {
    let label = div()
        .id("md-wy-pending-label")
        .debug_selector(|| "md-wy-pending-label".into())
        .text_color(text_minor)
        .text_size(px(13.))
        .child("正在排版 Markdown 预览…");
    if fullscreen {
        return div()
            .id("fullscreen-preview")
            .debug_selector(|| "fullscreen-preview".into())
            .size_full()
            .relative()
            .bg(panel_bg)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(label)
            .into_any_element();
    }
    div()
        .id("preview-md-wy")
        .debug_selector(|| "preview-md-wy".into())
        .relative()
        .flex_grow(grow)
        .flex_shrink_1()
        .flex_basis(px(0.))
        .min_w(px(0.))
        .bg(panel_bg)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Render, StatefulInteractiveElement as _, TestAppContext,
        VisualTestContext, point, size,
    };

    /// md 门控测试宿主：渲染期调**真实生产函数** `drive_wy_host` + 镜像生产 pad/band
    /// 装配（同 `md_wy_host_children` 的 pad 门控语义），只读模型 `md_sticky_scroll`
    /// 决定 body `pt` 与 band 是否挂载。`last_gated_sticky_px` 记录本帧渲染实际使用的
    /// 门控后 sticky 高（= 生产 pad 的 `sticky_px` 变量），供测试断言「关 = pad 回 base」。
    struct MdStickyGateHost {
        model: Rc<RefCell<AppModel>>,
        ed: gpui::Entity<WyEditor>,
        vhand: gpui::ScrollHandle,
        panel_bg: Hsla,
        text_fg: Hsla,
        last_gated_sticky_px: f32,
    }
    impl Render for MdStickyGateHost {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> impl gpui::IntoElement {
            drive_wy_host(&self.model, &self.ed, &self.vhand, window, cx);
            let md_sticky = self.model.borrow().md_sticky_scroll;
            let sticky_px = if md_sticky { self.ed.read(cx).sticky_px() } else { 0.0 };
            self.last_gated_sticky_px = sticky_px;
            let body = div()
                .id("md-gate-body")
                .w_full()
                .h_full()
                .overflow_y_scroll()
                .track_scroll(&self.vhand)
                .child(
                    div()
                        .id("md-gate-content")
                        .w_full()
                        .pt(px(LIVE_BODY_PAD_Y + sticky_px))
                        .pb(px(LIVE_BODY_PAD_Y))
                        .child(self.ed.clone()),
                );
            let band = if md_sticky {
                sticky_overlay(&self.ed, self.panel_bg, self.text_fg)
            } else {
                div().into_any_element()
            };
            div()
                .id("md-gate-root")
                .size_full()
                .relative()
                .overflow_hidden()
                .bg(self.panel_bg)
                .child(body)
                .child(band)
        }
    }

    fn gate_mount<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        md_sticky: bool,
    ) -> (
        gpui::Entity<MdStickyGateHost>,
        gpui::Entity<WyEditor>,
        gpui::ScrollHandle,
        &'a mut VisualTestContext,
        Rc<RefCell<AppModel>>,
    ) {
        let scheme = ui::theme::ColorScheme::light();
        let panel_bg = scheme.surface.into();
        let text_fg = scheme.fg.into();
        let model = Rc::new(RefCell::new(AppModel::default()));
        model.borrow_mut().md_sticky_scroll = md_sticky;
        // 正文字号给真实默认值（AppModel::default 为 0.0；drive_wy_host 经
        // prepare_font_zoom 用 font_size 建帧——0 会把内容坍缩，滚动量程失效）。
        model.borrow_mut().font_size = config::layout::DEFAULT_FONT_SIZE;
        let vhand = gpui::ScrollHandle::new();
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
            MdStickyGateHost {
                model: model.clone(),
                ed,
                vhand: vhand.clone(),
                panel_bg,
                text_fg,
                last_gated_sticky_px: 0.0,
            }
        });
        let ed = host.read_with(vcx, |h, _| h.ed.clone());
        (host, ed, vhand, vcx, model)
    }

    fn long_body_gate(n: usize, tag: &str) -> String {
        (0..n)
            .map(|i| format!("段落 {tag}-{i}：这是第 {i} 段的正文内容，用于让章节有足够的块深度。\n"))
            .collect()
    }

    /// 「阅读面钉标题」门控判别（撤 `if md_sticky_scroll` = 红）：`drive_wy_host` 在
    /// 模型 `md_sticky_scroll=false` 时不调 `sync_sticky` → 滚入深层 body（否则链会激活）
    /// 后 raw `sticky_px()` 恒 0 / 链空；翻转 true 后照常算链恢复 band；再翻回 false →
    /// 即便 chain 缓存残留，渲染门控 pad 仍回 base（band 不渲染）。
    #[gpui::test]
    fn drive_wy_host_skips_sync_sticky_when_md_sticky_off(cx: &mut TestAppContext) {
        let text = String::from("# 甲 顶层\n") + &long_body_gate(2, "甲") + "## 乙 中层\n"
            + &long_body_gate(2, "乙") + "### 丙 底层\n" + &long_body_gate(40, "丙");
        let (host, ed, vhand, vcx, model) = gate_mount(cx, &text, false);
        vcx.simulate_resize(size(px(620.), px(400.)));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // 滚入深层 body（丙）——若 gate 被撤（drive 恒调 sync_sticky），链应激活。
        vhand.set_offset(point(px(0.), px(-360.)));
        for _ in 0..3 {
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let (px_off, chain_off) =
            ed.read_with(vcx, |e, _| (e.sticky_px(), e.sticky_chain().len()));
        assert_eq!(px_off, 0.0, "关：raw sticky_px 恒 0（drive 未调 sync_sticky）");
        assert_eq!(chain_off, 0, "关：链恒空（band 不渲染）");
        assert_eq!(
            host.read_with(vcx, |h, _| h.last_gated_sticky_px),
            0.0,
            "关：渲染门控 pad 回 base"
        );
        // 开 → 恢复：下一帧 drive 照常算链，渲染 pad = sticky_px。
        model.borrow_mut().md_sticky_scroll = true;
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (px_on, chain_on) =
            ed.read_with(vcx, |e, _| (e.sticky_px(), e.sticky_chain().len()));
        assert!(px_on > 0.0, "开：sticky_px 恢复 >0（px_on={px_on}）");
        assert!(chain_on >= 1, "开：链恢复（chain={chain_on}）");
        assert!(
            host.read_with(vcx, |h, _| h.last_gated_sticky_px) > 0.0,
            "开：渲染 pad 恢复 sticky_px"
        );
        // 关 → 开→关幂等：即便 editor internal chain 缓存残留（drive 不调 sync_sticky），
        // 渲染门控 pad 仍强制回 base（band 不渲染）——撤 render 的 `else { 0.0 }` = 红。
        model.borrow_mut().md_sticky_scroll = false;
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            host.read_with(vcx, |h, _| h.last_gated_sticky_px),
            0.0,
            "关→开→关：渲染门控 pad 回归 base"
        );
    }

    /// 默认关判别（撤 `AppModel::default()` 默认断言 = 红）：全新模型（无任何 prefs）经
    /// 单一真值 `config::markdown::STICKY_SCROLL` 落 `md_sticky_scroll=false` →
    /// `drive_wy_host` 不调 `sync_sticky` → 滚入深层 body 链恒空、渲染 pad 回 base、band
    /// 不渲染（default 链路 const → model → 宿主门控 全链默认关）。
    #[gpui::test]
    fn drive_wy_host_default_is_sticky_off_no_band(cx: &mut TestAppContext) {
        assert!(
            !AppModel::default().md_sticky_scroll,
            "默认链路：AppModel::default().md_sticky_scroll 默认为关（单一真值 \
             config::markdown::STICKY_SCROLL）"
        );
        let text = String::from("# 甲 顶层\n") + &long_body_gate(2, "甲") + "## 乙 中层\n"
            + &long_body_gate(2, "乙") + "### 丙 底层\n" + &long_body_gate(40, "丙");
        let (host, ed, vhand, vcx, _model) =
            gate_mount(cx, &text, AppModel::default().md_sticky_scroll);
        vcx.simulate_resize(size(px(620.), px(400.)));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // 滚入深层 body（丙）——若默认被翻回开（门控失效），链应激活 → 红。
        vhand.set_offset(point(px(0.), px(-360.)));
        for _ in 0..3 {
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let (px_off, chain_off) =
            ed.read_with(vcx, |e, _| (e.sticky_px(), e.sticky_chain().len()));
        assert_eq!(px_off, 0.0, "默认关：raw sticky_px 恒 0（drive 未调 sync_sticky）");
        assert_eq!(chain_off, 0, "默认关：链恒空（band 不渲染）");
        assert_eq!(
            host.read_with(vcx, |h, _| h.last_gated_sticky_px),
            0.0,
            "默认关：渲染门控 pad 回 base"
        );
    }
}
