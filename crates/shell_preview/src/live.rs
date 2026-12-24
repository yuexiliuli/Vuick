//! WYSIWYG 活区（`live2`，本项目 `markdown_wysiwyg::WyEditor`）的**进入**。
//!
//! 即「预览编辑测试」toggle ON 分支：以当前编辑区源快照（O(1) COW Rope）为数据源创建
//! live2 实体（大文档后台解析 / 共享复用右栏已解析 Doc·消双解析），开启编辑日志收集
//! （方案2）并订阅变更 → 行/字/脏计数 + 防抖会话持久化（经宿主
//! [`crate::host::PreviewHost`]）。toggle OFF 分支（`commit_live` 写回）是宿主收尾，留 shell。
//!
//! ⚠️ `EditorApp::toggle_live_test` 的**前置守卫**（`is_markdown_tab` 校验 + 状态栏
//! 文案 + 已开则 `commit_live` 关闭）留在 shell wrapper，此处只实现「未开则进入」。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext, Context, SharedString, Subscription, Window};
use markdown_wysiwyg::{WyEditor, WyEvent};
use shell_core::{AppModel, MdWyEarly};

use crate::PreviewHost;

/// 测试探针：toggle ON 命中**共享复用右栏已解析 Doc** 的次数——大文档切 live2 走
/// `md_wy.doc().clone()` O(1) 复用（消双解析）而非 `open_from_rope` 整篇重解析。
/// 回归测试据此断言「复用路径真的被走上」。
/// 常驻编译（无 `#[cfg(test)]`）：shell 的测试构建把本 crate 当普通依赖编译（`cfg(test)`
/// 恒关），探针须常驻才可被 shell 测试经重导出读取。
#[doc(hidden)]
pub static LIVE_ON_MD_WY_REUSE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// `live2` 变更订阅（`enter_live` 与 `enter_live_pending` 共用）：`WyEvent::Changed`
/// 更新所属 tab 的行/字计数、`live2_dirty`、`dirty` 并防抖持久化，`OpenPage` 写状态栏。
fn subscribe_live2<H: PreviewHost>(
    model: &Rc<RefCell<AppModel>>,
    ed: &gpui::Entity<WyEditor>,
    cx: &mut Context<H>,
) -> Subscription {
    let model_c = model.clone();
    cx.subscribe(ed, move |this, emitter, ev: &WyEvent, cx| {
        match ev {
            WyEvent::Changed => {
                // 命名 RefMut guard + 用完即 drop（借用约束），
                // 否则宿主 `preview_schedule_session_flush` 在 guard 存活期 → E0502。
                let mut model_sub = model_c.borrow_mut();
                let mut changed = false;
                if let Some(tab) = model_sub
                    .tabs
                    .iter_mut()
                    .find(|t| t.live2.as_ref() == Some(&emitter))
                {
                    // **O(1) 增量计数**（`WyEditor::line_count/char_count` 直读
                    // `Doc` 行起始表/增量字符计数，不物化全文），源码编辑区与右侧
                    // Markdown 预览不再做每键/停手整篇镜像（大文档 set_text 级联
                    // 重解析会卡 7-8s）——它们随左面板 WYSIWYG 一起，到退出
                    // `commit_live` 时统一写回。
                    tab.payload.line_count = emitter.read(cx).line_count();
                    tab.payload.char_count = emitter.read(cx).char_count();
                    // 本 live 会话有内容编辑（仅当事件来自 live2 实体——订阅
                    // 只挂在 live2、且上方已按 `live2 == emitter` 过滤，md_wy 右栏
                    // 的 Changed 到不了这里）：切回时据此决定是否整篇写回。
                    tab.live2_dirty = true;
                    if !tab.payload.dirty {
                        tab.payload.dirty = true;
                    }
                    changed = true;
                }
                if changed {
                    // live2 内容变更 → 侧边栏当前文件扫描缓存失效（下帧按新内容重扫）。
                    model_sub.search_scan = None;
                }
                drop(model_sub);
                if changed {
                    cx.notify();
                    // WYSIWYG 内容变更 → 防抖持久化（结构变化则即时，见宿主 session 模块）。
                    this.preview_schedule_session_flush(cx);
                }
            }
            WyEvent::OpenPage(p) => {
                model_c.borrow_mut().status = SharedString::from(format!("WYSIWYG 点击链接：{p}"));
                model_c.borrow_mut().status_ok = true;
            }
        }
    })
}

/// 进入 WYSIWYG 活区（toggle ON 分支；前置守卫由 shell wrapper 完成）：创建 live2
/// WyEditor（编辑日志收集 + 变更订阅），源 = 当前编辑区 Rope 快照。
pub fn enter_live<H: PreviewHost>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
) {
    // 渐进读盘未完（loading_lock，源码仅空/首块 prefix）：手动进入 live 会以空/prefix
    // 创建 loaded live2，EOF 不再更新它 → 拒绝 ON（默认 pending 打开走 enter_live_pending）。
    if model
        .borrow()
        .tabs
        .get(idx)
        .is_none_or(|t| t.payload.loading_lock)
    {
        return;
    }
    // 源快照：O(1) COW Rope。大文档走**后台解析**（与预览的后台 scan_blocks 同构）：
    // UI 线程只做 O(1) 快照 + 空壳编辑器创建 + 完成装配；整篇 O(n) 解析
    // （`Doc::open` 6.4MB 实测 ~200ms）在 `background_executor`。小文档保持同步
    // （无「空白→内容」闪烁）。加载完成前 `is_loaded()==false`，宿主读写文本
    // （保存/退出）回退源码编辑区（`tab_effective_text` / `commit_live` 已守卫）。
    const ASYNC_LOAD_MIN_BYTES: usize = 512 * 1024;
    // 进入 live2 前捕获当前源码视口顶行与光标（字节偏移，选区活动端）：live2 装配/复用
    // 完成后据此设置 `scroll_target` 与光标，避免切到 WYSIWYG 后跳回顶部；选区因
    // WyEditor 现有公开面只有 `set_caret`（无公开选区 setter）按活动端折叠光标映射。
    let (source_top_line, source_caret) = {
        let ed = model.borrow().tabs[idx].payload.editor.read(cx);
        let sel = ed.selection();
        (ed.viewport_top_line(), sel.head())
    };
    let rope = model.borrow().tabs[idx]
        .payload
        .editor
        .read(cx)
        .text()
        .clone();
    let async_load = rope.len() >= ASYNC_LOAD_MIN_BYTES;
    // —— 共享复用右栏已解析 Doc（消双解析、O(1) 即见）——
    // 守卫沿增量桥不变式：`md_wy` 已 loaded（且与编辑区字节等长 → 内容一致）、无
    // 整篇在途（`md_wy_pending`/`md_wy_pending_full` 为 None、`md_wy_early` 非
    // Pending|Failed）。命中 → O(1) 克隆共享右栏已解析结构（`Doc::clone`），后台只
    // 补算首帧预建（~36ms release 的 Pass1 输入）即装配——不再 `open_from_rope`
    // 整篇重解析（原大文档切 live 白屏比解析还久的根因之一）。未命中 → 保留既有
    // 异步 `open_from_rope` 兜底。小文档（`!async_load`）不蹭复用：同步 `with_text`
    // 本就无空白帧、零风险不变行为。
    let reuse = model.borrow().tabs[idx]
        .payload
        .md_wy
        .as_ref()
        .filter(|w| {
            async_load
                && w.read(cx).is_loaded()
                && !w.read(cx).is_loading()
                && model.borrow().tabs[idx]
                    .payload
                    .md_wy_install
                    .pending_full
                    .is_none()
                && !matches!(
                    model.borrow().tabs[idx].payload.md_wy_install.early,
                    Some(MdWyEarly::Pending { .. }) | Some(MdWyEarly::Failed)
                )
                && w.read(cx).len() == rope.len()
        })
        .map(|w| {
            // O(1) Doc 克隆（Arc/rope COW 段共享，不复制数据）；$ / [! 标记计数
            // 克隆自只读 md_wy（与克隆 Doc 同源，编辑前不变式成立）。
            (
                w.read(cx).doc().clone(),
                w.read(cx).math_dollar_cnt(),
                w.read(cx).alert_marker_cnt(),
            )
        });
    if reuse.is_some() {
        LIVE_ON_MD_WY_REUSE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let async_shell = reuse.is_some() || async_load;
    let ed = if async_shell {
        // 异步路径（复用预建 / ≥512KB open_from_rope）：加载窗口内为**只读空壳**——
        // 模型级 editable=false 拦截输入/粘贴（不产生 op、不置脏），安装成功后再解锁。
        cx.new(|cx| {
            let mut ed = WyEditor::new(window, cx);
            ed.set_editable(false);
            ed
        })
    } else {
        let text = SharedString::from(rope.to_string());
        cx.new(|cx| WyEditor::new(window, cx).with_text(text.as_ref()))
    };
    // 同步全局字号（新建即套用；WY 字号由编辑器自持，measure/prepaint 一致）
    let fs = model.borrow().font_size;
    ed.update(cx, |ed, _| ed.set_font_size(gpui::px(fs)));
    // 图片相对路径基于文件所在目录解析（与预览一致）
    let base_dir = model.borrow().tabs[idx]
        .payload.file_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.to_path_buf());
    ed.update(cx, |ed, _| ed.set_base_dir(base_dir));
    // 开启编辑日志收集（方案2）：仅本 live2 实例缴存 op（右栏 `md_wy` 等不开启）。
    // 大文档后台加载的 `install_open` 会清空加载窗口内的陈旧 op（收集开关保留）。
    ed.update(cx, |ed, _| ed.capture_live_ops());
    // 同步路径（`with_text` 已 loaded）：立即把源码视口/光标迁入 live2（阅读进度目标
    // `live2_restore` 优先，由 advance_live2_restore 随后消费；此处先钉同一目标防闪顶）。
    if !async_shell {
        let initial_top = model
            .borrow()
            .tabs
            .get(idx)
            .and_then(|t| t.payload.live2_restore)
            .unwrap_or(source_top_line);
        ed.update(cx, |ed, _| {
            ed.set_caret(source_caret);
            if initial_top > 0 {
                ed.set_scroll_target(initial_top);
            }
        });
    }
    let ed_sub = subscribe_live2(model, &ed, cx);
    let source_editor = model.borrow().tabs[idx].payload.editor.clone();
    let mut m = model.borrow_mut();
    m.search_scan = None; // 有效可见面切换为 live2 → 搜索缓存失效
    let tab = &mut m.tabs[idx];
    tab.live2 = Some(ed.clone());
    tab._live2_sub = Some(ed_sub);
    tab.live_edit = true;
    // 进入 live2 可见面：隐藏的右栏预览不再参与阅读进度收敛（由 live2_restore 负责）。
    tab.payload.md_restore_pending = None;
    // 新 live 会话从「源快照」起，本会话编辑标记清 false（仅编辑才置位）。
    tab.live2_dirty = false;
    tab.live_focus_restore = false;
    tab.live_focus_restore_old_live2 = None;
    tab.live_focus_restore_old_md_wy = None;
    // 源编辑区即将被 WYSIWYG 取代（隐藏/切离）：在此「被隐藏」生命周期点复位
    // 其鼠标拖选态（与 `commit_live` 同用 `cancel_mouse_drag` 统一钩子）。菜单
    // 点击漏进的 MouseDown 恰在切离前把 `dragging` 置位过（见 `commit_live` 注释），
    // 若不在此刻清掉，隐藏期的残留会在切回后仅移动鼠标时把选区从 anchor 拉长。
    tab.payload
        .editor
        .update(cx, |ed, _| ed.cancel_mouse_drag());
    if let Some((doc_clone, math_dollar, alert_marker)) = reuse {
        let ed_install = ed.clone();
        let model_a = model.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // 复用路径：零拷贝复用右栏已解析 Doc，只补算首帧 Pass1 预建
                    // （纯 doc 依赖量、无窗口/主题）——首帧经 `pass1_from_prebuild`
                    // 轻量物化 + arm 冷开保温（prebuild=Some），不丢冷开路径设施。
                    let prebuild = markdown_wysiwyg::frame::build_prebuild_pass1(&doc_clone);
                    markdown_wysiwyg::WyEditor::open_result_from_doc(
                        doc_clone,
                        math_dollar,
                        alert_marker,
                        Some(prebuild),
                    )
                })
                .await;
            let _ = this.update(cx, |_this, cx| {
                // 后台完成期间可能关闭前序 tab / 重排：按 live2 实体重新定位当前下标，
                // 绝不按旧 idx 读写；实体已不在（切换/退出）→ 丢弃结果。
                let Some(cur_idx) = model_a
                    .borrow()
                    .tabs
                    .iter()
                    .position(|t| t.live2.as_ref() == Some(&ed_install))
                else {
                    return;
                };
                // 源码进入快照 + 阅读进度目标（若有）：装配完成即把 live2 钉到该顶行并
                // 放置光标，避免安装完成瞬间跳回顶部。
                let restore_top = model_a
                    .borrow()
                    .tabs
                    .get(cur_idx)
                    .and_then(|t| t.payload.live2_restore)
                    .unwrap_or(source_top_line);
                ed_install.update(cx, |ed, _| {
                    ed.install_open(result);
                    ed.set_editable(true);
                    ed.set_caret(source_caret);
                    if restore_top > 0 {
                        ed.set_scroll_target(restore_top);
                    }
                });
                let mut m = model_a.borrow_mut();
                let Some(tab) = m.tabs.get_mut(cur_idx) else {
                    return;
                };
                tab.payload.line_count = ed_install.read(cx).line_count();
                tab.payload.char_count = ed_install.read(cx).char_count();
                // 安装完成：允许下一帧把仍在源码/根/旧空壳上的焦点归还 live2
                // （`advance_live_focus_restore`，不抢用户已移到其它独立面的焦点）。
                tab.live_focus_restore = true;
                tab.live_focus_restore_old_live2 = None;
                tab.live_focus_restore_old_md_wy = None;
                cx.notify();
            });
        })
        .detach();
    } else if async_load {
        let ed_install = ed.clone();
        let model_a = model.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { markdown_wysiwyg::WyEditor::open_from_rope(rope) })
                .await;
            let _ = this.update(cx, |_this, cx| {
                // 后台完成期间可能关闭前序 tab / 重排：按 live2 实体重新定位当前下标，
                // 绝不按旧 idx 读写；实体已不在（切换/退出）→ 丢弃结果。
                let Some(cur_idx) = model_a
                    .borrow()
                    .tabs
                    .iter()
                    .position(|t| t.live2.as_ref() == Some(&ed_install))
                else {
                    return;
                };
                let restore_top = model_a
                    .borrow()
                    .tabs
                    .get(cur_idx)
                    .and_then(|t| t.payload.live2_restore)
                    .unwrap_or(source_top_line);
                ed_install.update(cx, |ed, _| {
                    ed.install_open(result);
                    ed.set_editable(true);
                    ed.set_caret(source_caret);
                    if restore_top > 0 {
                        ed.set_scroll_target(restore_top);
                    }
                });
                let mut m = model_a.borrow_mut();
                let Some(tab) = m.tabs.get_mut(cur_idx) else {
                    return;
                };
                tab.payload.line_count = ed_install.read(cx).line_count();
                tab.payload.char_count = ed_install.read(cx).char_count();
                tab.live_focus_restore = true;
                tab.live_focus_restore_old_live2 = None;
                tab.live_focus_restore_old_md_wy = None;
                cx.notify();
            });
        })
        .detach();
    }
    m.status = SharedString::from("预览编辑测试：开（本项目 Doc 管线 WYSIWYG，初步实现）");
    m.status_ok = true;
    if async_shell {
        // 加载窗口内焦点保持源码编辑区（不送进未装空壳）；安装成功后由
        // `live_focus_restore` 下一帧聚焦 live2。
        let source_fh = {
            let app: &gpui::App = cx;
            gpui::Focusable::focus_handle(source_editor.read(app), app)
        };
        window.focus(&source_fh, cx);
    } else {
        let focus = gpui::Focusable::focus_handle(ed.read(cx), cx);
        window.focus(&focus, cx);
    }
    drop(m);
    // live_edit=true 后隐藏源码保持只读（source_editor_readonly 纳入 live_edit）。
    sync_source_editor_readonly(model, idx, cx);
}

/// 大 Markdown 异步打开（>128KB）的**默认 live2 待装空壳**：在 `spawn_progressive_open`
/// 起点同步建立，`live_edit=true` 使首帧即走全宽 WYSIWYG 宿主（`app-live-body`），不再
/// 闪「源码 + 预览分屏」。空壳未 loaded 且模型级 `editable=false`（防 pending 期输入）；
/// 真正的正文由 EOF 全文就绪 + `md_wy` 全文装好后经
/// [`try_install_pending_live_from_md_wy`] 复用同一 `Doc` 克隆安装（再 `editable=true`）。
pub fn enter_live_pending<H: PreviewHost>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
) {
    if model.borrow().tabs.get(idx).is_none() {
        return;
    }
    let fs = model.borrow().font_size;
    let base_dir = model.borrow().tabs[idx]
        .payload
        .file_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.to_path_buf());
    let ed = cx.new(|cx| WyEditor::new(window, cx));
    ed.update(cx, |ed, _| {
        ed.set_editable(false); // pending 空壳：模型级只读，最终安装完成后才解锁
        ed.set_font_size(gpui::px(fs));
        ed.set_base_dir(base_dir);
        ed.capture_live_ops();
    });
    let ed_sub = subscribe_live2(model, &ed, cx);
    {
        let mut m = model.borrow_mut();
        m.search_scan = None; // 进入 pending live 占位/只读面 → 搜索缓存失效
        let Some(tab) = m.tabs.get_mut(idx) else {
            return;
        };
        tab.cancel_live_open_pending();
        tab.live2 = Some(ed.clone());
        tab._live2_sub = Some(ed_sub);
        tab.live_edit = true;
        tab.payload.md_restore_pending = None;
        tab.live2_dirty = false;
        tab.live_focus_restore = false;
        tab.begin_live_open_pending();
        tab.payload
            .editor
            .update(cx, |ed, _| ed.cancel_mouse_drag());
    }
    // live_edit=true 后隐藏源码保持只读（pending 期间 loading_lock 之外也不解锁）。
    sync_source_editor_readonly(model, idx, cx);
    cx.notify();
}

/// 同步源码编辑区只读标志（渐进加载锁 / 只读预览 / pending live2 待装）。
/// shell 与 shell_preview 共用：任何 pending 建立/清除、加载锁起落都调用此入口，
/// 避免 EOF 解锁到 live2 安装完成之间的空档把隐藏源码提前放成可写。
pub fn sync_source_editor_readonly<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    cx: &mut Context<H>,
) {
    let (editor, readonly) = {
        let m = model.borrow();
        let Some(tab) = m.tabs.get(idx) else {
            return;
        };
        (tab.payload.editor.clone(), tab.source_editor_readonly())
    };
    editor.update(cx, |ed, _| ed.set_readonly(readonly));
}

/// 取消/失败时退出 pending live 到源码态（保留已读 prefix 可继续查看/编辑）：
/// 清 pending + 推进代次（迟到后台结果作废），若 live2 仍为未 loaded 空壳则取走并直接
/// 释放、`live_edit=false`；已 loaded 的 live2 不动（失败前已装好则保持 live）。
pub fn abort_pending_live<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    cx: &mut Context<H>,
) {
    let l2 = {
        let mut m = model.borrow_mut();
        // 仅处理 pending 中的 tab：`report_open_failure` 会对所有同路径 tab 调用，
        // 非 pending 既有 tab 的恢复目标/搜索缓存不得被误清（无 pending 即 no-op）。
        if !m.tabs.get(idx).is_some_and(|t| t.live_open_pending.is_some()) {
            return;
        }
        m.search_scan = None; // pending 取消/失败退出 → 搜索缓存失效
        let Some(tab) = m.tabs.get_mut(idx) else {
            return;
        };
        tab.cancel_live_open_pending();
        // 退出 pending 后 live2 阅读恢复目标不再适用；清掉两字段避免悬挂。
        tab.payload.live2_restore = None;
        tab.payload.md_restore_pending = None;
        // 本 tab 可能正持有 pending 只读面（md_wy/空壳）焦点：请求宿主下一帧按
        // 焦点归属条件把焦点归还 live2（仍 live）或源码编辑区（已退回源码）。
        tab.live_focus_restore = true;
        if tab.live_edit
            && let Some(ed) = tab.live2.clone()
            && !ed.read(cx).is_loaded()
        {
            // 记录将被移除的空壳句柄直到宿主下一帧消费焦点请求（否则当前焦点若正
            // 落在该空壳上，宿主已无法按当前 live2 识别旧焦点）；消费即清、不长期持有。
            tab.live_focus_restore_old_live2 = Some(ed.clone());
            tab.live_edit = false;
            tab.live2 = None;
            tab._live2_sub = None;
            tab.live2_dirty = false;
            Some(ed)
        } else {
            None
        }
    };
    if let Some(l2) = l2 {
        l2.update(cx, |ed, _| ed.end_selection());
        // 未 loaded 的 pending 空壳从未进入渲染面，直接释放（不推 retired_live2：
        // 该队列只在 commit_live 由宿主 on_next_frame 排空，重复失败会累积泄漏）。
        drop(l2);
    }
    // pending 已清 → 按 loading_lock / readonly_preview 重新计算源码只读并释放。
    sync_source_editor_readonly(model, idx, cx);
    cx.notify();
}

/// 大 md 默认 live2 的**最终安装**（EOF 全文就绪 + `md_wy` 已装全文时触发；可在 EOF
/// 收尾或 `md_wy` 全文安装成功回调里重复调用）：守卫 `source_ready` + `md_wy` loaded &
/// 长度 == 源码 rope 长度（O(1)，防 prefix 被误装）+ tab 仍挂同一 live2 实体/代次 →
/// `md_wy.doc().clone()` O(1) 共享 + 后台 `build_prebuild_pass1` + `open_result_from_doc`
/// 装配到 live2，然后清 pending、解锁可编辑、按阅读锚点/`live2_restore` 钉滚动目标、
/// 更新行/字计数并重绘。迟到结果按 live2 实体 + pending 代次双守卫丢弃。
pub fn try_install_pending_live_from_md_wy<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    cx: &mut Context<H>,
) {
    let mut refeed = None;
    let ready = {
        let mut m = model.borrow_mut();
        let Some(tab) = m.tabs.get_mut(idx) else {
            return;
        };
        let Some(pending) = tab.live_open_pending.as_mut() else {
            return;
        };
        if !pending.source_ready || pending.install_started || !tab.live_edit {
            return;
        }
        let Some(ed) = tab.live2.clone() else {
            return;
        };
        if ed.read(cx).is_loaded() {
            return; // 已安装（含普通 toggle ON 路径，不重复装）
        }
        let source_rope = tab.payload.editor.read(cx).rope().clone();
        let source_len = source_rope.len();
        let source_edit_version = tab.payload.edit_version;
        let Some(wy) = tab.payload.md_wy.as_ref().cloned() else {
            return;
        };
        let (wy_loaded, wy_loading, wy_len) = {
            let w = wy.read(cx);
            (w.is_loaded(), w.is_loading(), w.len())
        };
        if !wy_loaded || wy_loading {
            return;
        }
        if wy_len != source_len {
            // 提前整篇（early）已装但长度与 EOF 源码不一致（文件在两次读盘间变化等）：
            // 长度相等守卫永不满足 → pending live2 永不收尾。只有 early 已 Done/None
            // 且无整篇重喂在途时才接管；early Pending 时 prefix 与全文不等属正常，等其
            // 全文回调（Done）后再在此校验。重喂用当前编辑区全文 Rope（带装配代号守卫），
            // 完成回调会再次调用本函数并以同长进入最终安装。
            let early_pending = matches!(
                tab.payload.md_wy_install.early,
                Some(MdWyEarly::Pending { .. })
            );
            if early_pending || tab.payload.md_wy_install.pending_full.is_some() {
                return;
            }
            tab.payload.md_wy_install.early = None;
            tab.payload.md_wy_install.pending_full = None;
            refeed = Some((ed.clone(), source_rope));
            None
        } else {
            let generation = pending.generation;
            pending.install_started = true;
            Some((generation, ed, wy, source_edit_version, source_len))
        }
    };
    if let Some((ed_refeed, rope)) = refeed {
        let Some(cur_idx) = model
            .borrow()
            .tabs
            .iter()
            .position(|t| t.live2.as_ref() == Some(&ed_refeed))
        else {
            return;
        };
        crate::mdwy::md_wy_feed_full_rope(model, cur_idx, rope, cx);
        return;
    }
    let Some((generation, ed, wy, install_edit_version, install_source_len)) = ready else {
        return;
    };
    let (doc_clone, math_dollar, alert_marker) = {
        let w = wy.read(cx);
        (w.doc().clone(), w.math_dollar_cnt(), w.alert_marker_cnt())
    };
    LIVE_ON_MD_WY_REUSE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let model_a = model.clone();
    let ed_install = ed.clone();
    let wy_guard = wy.clone();
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                let prebuild = markdown_wysiwyg::frame::build_prebuild_pass1(&doc_clone);
                markdown_wysiwyg::WyEditor::open_result_from_doc(
                    doc_clone,
                    math_dollar,
                    alert_marker,
                    Some(prebuild),
                )
            })
            .await;
        let _ = this.update(cx, |_this, cx| {
            // 完成期守卫（短借用）：按 live2 实体重新定位当前下标（后台安装期间可能
            // 关闭前序 tab / 重排），再校验代次 + live2 实体 + pending 仍源就绪且匹配。
            let Some(idx) = model_a
                .borrow()
                .tabs
                .iter()
                .position(|t| t.live2.as_ref() == Some(&ed_install))
            else {
                return;
            };
            let mut source_drifted = false;
            let install_ctx = {
                let m = model_a.borrow();
                let Some(tab) = m.tabs.get(idx) else {
                    return;
                };
                if tab.live_open_gen != generation || tab.live2.as_ref() != Some(&ed_install) {
                    return;
                }
                let Some(pending) = tab.live_open_pending.as_ref() else {
                    return;
                };
                if pending.generation != generation || !pending.source_ready {
                    return;
                }
                // 安装完成前若源码被编辑/换装（edit_version 或长度变化），或 md_wy 已换代/
                // 长度失步 → 不得把旧 doc 预建结果装进 live2；复位 install_started 并强制
                // 以最新源码重喂 md_wy（同长编辑也走重喂，不靠长度相等误判）。
                let source_len_now = tab.payload.editor.read(cx).rope().len();
                let source_ver_now = tab.payload.edit_version;
                let wy_ok = tab.payload.md_wy.as_ref() == Some(&wy_guard) && {
                    let w = wy_guard.read(cx);
                    w.is_loaded() && w.len() == install_source_len
                };
                if source_ver_now != install_edit_version
                    || source_len_now != install_source_len
                    || !wy_ok
                {
                    source_drifted = true;
                    None
                } else {
                    let md_anchor = tab
                        .payload
                        .md_wy
                        .as_ref()
                        .and_then(|w| w.read(cx).top_source_line());
                    // pending 空壳在首块挂载前创建时 file_path 尚未回填 → base_dir 为 None；
                    // 最终安装/解锁前按当前路径补齐，保证相对图片路径解析正确。
                    let base_dir = tab
                        .payload
                        .file_path
                        .as_ref()
                        .and_then(|p| p.parent())
                        .map(|d| d.to_path_buf());
                    Some((tab.payload.live2_restore, md_anchor, base_dir, m.font_size))
                }
            };
            if source_drifted {
                let rope = {
                    let m = model_a.borrow();
                    let Some(tab) = m.tabs.get(idx) else {
                        return;
                    };
                    tab.payload.editor.read(cx).rope().clone()
                };
                {
                    let mut m = model_a.borrow_mut();
                    let Some(tab) = m.tabs.get_mut(idx) else {
                        return;
                    };
                    tab.payload.md_wy_install.early = None;
                    tab.payload.md_wy_install.pending_full = None;
                    if let Some(pending) = tab.live_open_pending.as_mut()
                        && pending.generation == generation
                    {
                        pending.install_started = false;
                    }
                }
                crate::mdwy::md_wy_feed_full_rope(&model_a, idx, rope, cx);
                cx.notify();
                return;
            }
            let Some((restore_top, md_anchor, base_dir, font_size)) = install_ctx else {
                return;
            };
            let target = restore_top.or(md_anchor);
            ed_install.update(cx, |ed, _| {
                ed.set_base_dir(base_dir);
                ed.set_font_size(gpui::px(font_size));
                ed.install_open(result);
                ed.set_editable(true);
                if let Some(top) = target {
                    ed.set_scroll_target(top);
                }
            });
            let installed = {
                let mut m = model_a.borrow_mut();
                let Some(tab) = m.tabs.get_mut(idx) else {
                    return;
                };
                if tab.live_open_gen != generation || tab.live2.as_ref() != Some(&ed_install) {
                    return;
                }
                if !matches!(tab.live_open_pending.as_ref(), Some(p) if p.generation == generation)
                {
                    return;
                }
                tab.payload.live2_restore = None;
                tab.payload.md_restore_pending = None;
                tab.cancel_live_open_pending();
                tab.live_focus_restore = true;
                tab.live2_dirty = false;
                tab.payload.line_count = ed_install.read(cx).line_count();
                tab.payload.char_count = ed_install.read(cx).char_count();
                // pending 最终安装完成 → 内容/可见面切换，搜索缓存失效。
                m.search_scan = None;
                true
            };
            if installed {
                // pending 已清 → 同步解除隐藏源码的 pending 只读位（加载锁/只读预览另计）。
                sync_source_editor_readonly(&model_a, idx, cx);
                cx.notify();
            }
        });
    })
    .detach();
}
