//! 预览开关 / 全屏 / 换行的**模型半**。
//!
//! `toggle_preview_for_tab` 的「先激活目标选项卡」是宿主动作（tabs/pane 域），由 shell
//! wrapper 在调用本模块状态函数**之前**执行（`activate_tab` → [`toggle_preview_for_tab_state`]），
//! 顺序与迁移前逐字一致。开关后喂源/装预览走 [`crate::mdwy`]。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Context, Window};
use shell_core::AppModel;

/// 切换指定选项卡的 Markdown 预览（眼睛图标 / 菜单 / 命令面板共用）的**状态半**——
/// 调用方（shell wrapper）已先 `activate_tab(idx, window, cx)` 激活该选项卡，此处只翻转
/// 其 `preview_on` 及随后的喂源/释放。EPUB（`readonly_preview`）：正文只在预览区、
/// 编辑区为空，翻转预览无意义，点击仅重新同步内容（持久保持全屏预览，不会落入空白
/// 编辑区）。
pub fn toggle_preview_for_tab_state<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
) {
    // 零选项卡（欢迎页）下「预览」无对象：菜单/命令面板都可达这里，先兜底返回。
    if model.borrow().tabs.get(idx).is_none() {
        return;
    }
    let readonly = model.borrow().tabs.get(idx).map(|t| t.payload.readonly_preview).unwrap_or(false);
    let preview_on = {
        let mut m = model.borrow_mut();
        let tab = &mut m.tabs[idx];
        if readonly {
            tab.payload.preview_on = true;
            tab.payload.preview_fullscreen = true;
        } else {
            tab.payload.preview_on = !tab.payload.preview_on;
            // 关闭预览时同步退出全屏
            if !tab.payload.preview_on {
                tab.payload.preview_fullscreen = false;
            }
        }
        tab.payload.preview_on
    };
    // 开启预览 → 编辑区强制换行，方便在分屏里编辑 Markdown；
    // 关闭预览 → 恢复默认：Markdown 文件编辑区仍换行（md 默认），其余按全局偏好。
    let is_md = crate::classify::is_markdown_tab(&model.borrow(), idx);
    let wrap = preview_on || is_md || model.borrow().wrap_enabled;
    model.borrow().tabs[idx].payload.editor.update(cx, |ed, _cx| {
        ed.set_soft_wrap(wrap);
    });
    if preview_on {
        // OFF→ON 滚动恢复锚：先取出（`ensure_md_wy` 内部的异步失效会清安装态），
        // 待 `md_wy` 确保/重建后经 `set_scroll_target` 钉回关闭前预览顶行，避免重开跳顶。
        let restore_scroll = if !readonly {
            model
                .borrow_mut()
                .tabs
                .get_mut(idx)
                .and_then(|t| t.payload.md_wy_install.scroll_restore.take())
        } else {
            None
        };
        // 统一预览（M5-B5 P4-2）：所有非只读文本选项卡（MD / 纯文本）→ `ensure_md_wy`
        // 同步喂源；EPUB（只读）→ `ensure_epub_wy`（WyEditor 只读宿主 + 内存图/注记/
        // 引文/页码）。`MarkdownPreview` 后端已删除，无回退分支。
        if !readonly {
            crate::mdwy::ensure_md_wy(model, idx, window, cx, true);
            if let Some(top) = restore_scroll
                && let Some(wy) = model
                    .borrow()
                    .tabs
                    .get(idx)
                    .and_then(|t| t.payload.md_wy.clone())
            {
                wy.update(cx, |w, _| {
                    if top > 0 {
                        w.set_scroll_target(top);
                    }
                });
            }
        } else if crate::classify::is_epub_tab(&model.borrow(), idx) {
            let images = model.borrow().tabs[idx].payload.epub_images.clone();
            let notes = model.borrow().tabs[idx].payload.epub_notes.clone();
            let content = model.borrow().tabs[idx].payload.content.clone();
            crate::mdwy::ensure_epub_wy(model, idx, window, cx, content.as_ref(), &images, &notes);
        }
    } else {
        // 关闭预览前记录 md_wy 实体与焦点归属：随后实体被清，宿主下一帧无法按当前
        // md_wy 句柄识别旧焦点，需把旧实体暂存到 tab 供焦点归还判断（消费即清）。
        let old_md_wy = model.borrow().tabs.get(idx).and_then(|t| t.payload.md_wy.clone());
        let md_wy_focused = old_md_wy.as_ref().is_some_and(|w| {
            let app: &gpui::App = cx;
            let fh = gpui::Focusable::focus_handle(w.read(app), app);
            window.focused(app).as_ref() == Some(&fh)
        });
        // 关闭前保存预览当前顶源码行（帧未就绪回退待落地滚动目标）供 OFF→ON 恢复；
        // 旧恢复锚作为兜底，避免关闭瞬间帧尚未建立时把已有锚丢掉。
        let saved_scroll = {
            let app: &gpui::App = cx;
            old_md_wy
                .as_ref()
                .and_then(|w| {
                    let wy = w.read(app);
                    wy.top_source_line().or_else(|| wy.scroll_target_line())
                })
                .or_else(|| {
                    model
                        .borrow()
                        .tabs
                        .get(idx)
                        .and_then(|t| t.payload.md_wy_install.scroll_restore)
                })
        };
        // 关闭预览：右栏 WyEditor 预览随预览开关释放（整篇解析/测量缓存随之释放，
        // 内存回到基线）。B3：在途后台整篇装配一并作废（实体被丢弃，完成回调按
        // tab 归属/代号不再安装）。
        crate::mdwy::md_wy_invalidate_async(model, idx, cx);
        {
            let mut m = model.borrow_mut();
            let tab = &mut m.tabs[idx];
            tab.payload.md_wy = None;
            tab.payload.md_wy_vscroll = gpui::ScrollHandle::new();
            // 保存 OFF→ON 滚动恢复锚（失步/普通文本同样保留，重开不丢锚）。
            tab.payload.md_wy_install.scroll_restore = saved_scroll;
            // 预览宿主被清 → 以「预览→源码」收敛为目标的恢复守卫一并清位（无预览可收敛）。
            tab.payload.md_restore_pending = None;
        }
        // 大 md 异步打开 pending 期间关闭预览：同时取消 pending / 退出未装 live 空壳回
        // 源码态（推进代次让迟到安装结果作废）；EOF 仍会完成源码全文换装，但不得因
        // md_wy 被清而卡在 pending 占位/等待永不触发的安装源。
        let pending = model
            .borrow()
            .tabs
            .get(idx)
            .is_some_and(|t| t.live_open_pending.is_some());
        if pending {
            if let Some(tab) = model.borrow_mut().tabs.get_mut(idx) {
                tab.live_focus_restore_old_md_wy = old_md_wy;
            }
            crate::live::abort_pending_live(model, idx, cx);
            if md_wy_focused {
                let editor = model.borrow().tabs.get(idx).map(|t| t.payload.editor.clone());
                if let Some(editor) = editor {
                    let fh = {
                        let app: &gpui::App = cx;
                        gpui::Focusable::focus_handle(editor.read(app), app)
                    };
                    window.focus(&fh, cx);
                }
            }
        }
    }
    cx.notify();
}

/// 切换当前选项卡预览是否全屏占满（EPUB 阅读模式）。
/// P4-2：预览统一 WyEditor（恒换行），全屏只影响编辑区/布局，无需再设预览换行。
pub fn toggle_preview_fullscreen<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    cx: &mut Context<H>,
) {
    let idx = model.borrow().active_tab;
    let (fullscreen, editor) = {
        let mut m = model.borrow_mut();
        let Some(tab) = m.tabs.get_mut(idx) else {
            return;
        };
        tab.payload.preview_fullscreen = !tab.payload.preview_fullscreen;
        let fs = tab.payload.preview_fullscreen;
        (fs, tab.payload.editor.clone())
    };
    // 编辑区软换行：进入全屏阅读 → 编辑区强制换行；退出全屏 → 恢复默认。
    let is_md = crate::classify::is_markdown_tab(&model.borrow(), idx);
    let editor_wrap = if fullscreen {
        true
    } else {
        is_md || model.borrow().wrap_enabled
    };
    editor.update(cx, |ed, _cx| {
        ed.set_soft_wrap(editor_wrap);
    });
    cx.notify();
}

/// 切换当前选项卡编辑区的自动换行/不换行，并更新全局编辑器偏好。
/// 只作用于编辑区；Markdown/EPUB 预览始终自动换行，不随此开关变化。
pub fn toggle_wrap<H: 'static>(model: &Rc<RefCell<AppModel>>, cx: &mut Context<H>) {
    let idx = model.borrow().active_tab;
    let wrap_enabled = !model.borrow().wrap_enabled;
    model.borrow_mut().wrap_enabled = wrap_enabled;
    // 全屏阅读模式强制换行，跳过（由全屏切换控制）；否则按编辑器偏好
    if model
        .borrow().tabs
        .get(idx)
        .map(|t| !t.payload.preview_fullscreen)
        .unwrap_or(true)
        && let Some(tab) = model.borrow().tabs.get(idx) {
            tab.payload.editor.update(cx, |ed, _cx| {
                ed.set_soft_wrap(wrap_enabled);
            });
        }
    cx.notify();
}
