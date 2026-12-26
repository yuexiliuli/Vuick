//! tabs：选项卡栏的**宿主薄适配**（渲染/交互/右键菜单项构建在 shell_tabs 的 `TabBar` 实体）。
//!
//! 本模块只保留 `EditorApp` 的宿主侧内容：
//!
//! - **生命周期动作 glue**：`make_tab` / `new_tab` / `activate_tab` / `remove_tab` /
//!   `reorder_tab` / `tab_close_*` / `tab_move/copy_*` —— 动作体在 `shell_core::AppModel`
//!   （经 `AppHost` 反调宿主），此处保留薄转发（`app/tests` 与 shell 其它模块经此面调用）。
//! - **关闭保存流程**：`close_tab`（脏/未命名弹原生确认框异步等待）+ `save_unnamed_and_close`
//!   （另存为对话框）——宿主文件保存副作用，留在宿主。
//! - **tab_drag 相关入口**：`reorder_tab`（排序落地
//!   动作体在 `AppModel`，glue 转发）；`tab_insert_index` / `tab_drag_over_row`（栏内
//!   排序命中）在 `shell_tabs::drag` 纯函数（宿主 `tab_bounds` 快照以参数传入），
//!   layout.rs `on_drag_move` 直调域函数。
//! - **横向滚动条宿主面**：`poke_tab_hscroll`（宿主字段 `tab_bar_hscroll` + 计时
//!   `tab_hscroll_delay`）。
//! - **渲染 facade**：`render_tab_bar` 经 `tab_bar_view` 实体渲染（宿主预取派生数据传入）；
//!   `render_tab_bar_menu` 读宿主 `tab_bar_menu` 槽位（槽位仍属宿主：测试直读 +
//!   media/pdf 前置弹窗互关直清，实体经 `TabsHost` 落地）。

use super::*;
use config::timing::TAB_HSCROLL_HIDE_MS;
use futures::channel::oneshot;
use gpui::AsyncWindowContext;

/// 逐 tab「确认并关闭」的结果（`close_tab` 共享核心与关窗确认流共用）：
/// - [`TabCloseOutcome::Closed`]：该 tab 已确认关闭——干净直关 / 保存或不保存后移除，
///   或发起后已被其它路径关闭（同 P1-33 语义视为已关），关窗流程可继续。
/// - [`TabCloseOutcome::Cancelled`]：用户取消（确认框「cancel」/ 未命名另存为取消 /
///   保存失败）→ 该 tab 保持打开，关窗流程应中止。
pub(super) enum TabCloseOutcome {
    Closed,
    Cancelled,
}

impl EditorApp {
    /// 动作体在 `AppModel::make_tab`（shell_core::actions）。此处 glue 转发。
    #[doc(hidden)]
    pub fn make_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> usize {
        // 新建选项卡成为活动（含打开视频文件）→ 重新武装视频自动隐藏：手动打开覆盖复位，
        // 保证「每次视频激活都从隐藏开始」。
        self.sidebar.video_hide_override = false;
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().make_tab(host, cx)
    }

    /// 动作体在 `AppModel::new_tab`。glue 转发。
    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().new_tab(host, window, cx);
    }

    /// 栏内拖拽排序落地：把当前下标 `from` 的选项卡移动到「插入下标」`target`
    /// （`shell_tabs::drag::tab_insert_index` 输出，相对当前 `tabs`；`tabs.len()` = 末尾）。
    /// 插回原位 / 原相邻位（顺序不变）→ 不动作；单选项卡天然不动作。活动下标随移动
    /// 校正；各选项卡内容/脏点/路径不变；结构变化即时持久化。
    /// 动作体在 `AppModel::reorder_tab`。glue 转发。
    pub(super) fn reorder_tab(&mut self, from: usize, target: usize, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().reorder_tab(host, from, target, cx);
    }

    /// 动作体在 `AppModel::activate_tab`。glue 转发。
    #[doc(hidden)]
    pub fn activate_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        // 活动选项卡**真正切换**（idx != 现活动）→ 重新武装视频自动隐藏：手动打开覆盖
        // 复位（每次切到视频都从隐藏开始）。相同下标重复点击不重置（避免误关已手动打开的
        // 侧边栏）。
        let switching = self.model.borrow().active_tab != idx;
        if switching {
            self.sidebar.video_hide_override = false;
        }
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().activate_tab(host, idx, window, cx);
    }

    /// 对话框 await 返回后的下标复验：按「发起时的选项卡身份（CodeEditor 实体 id）」
    /// 在当前 `tabs` 里找其当前下标。await 期间用户可能拖拽重排 / 经其它路径关闭
    /// 选项卡，`idx` 已不可靠——按下标操作会误关/误存错选项卡（P1-33）。
    /// 返回 `None` = 该身份已不在（已被其它路径关闭），调用方应放弃。
    pub(super) fn tab_index_for_editor_id(&self, editor_id: gpui::EntityId) -> Option<usize> {
        self.model
            .borrow()
            .tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == editor_id)
    }

    /// 关闭选项卡：干净命名文件夹闭直通 `remove_tab`；脏 / 未命名（空内容同样在盘上有
    /// 会话槽位）→ 弹原生任务对话框异步等待用户选择（是=另存为转正 / 否=删临时槽位 /
    /// 取消=留在应用）。宿主文件保存副作用收在此（PDF 走待保存模型 save 流程）。
    /// 确认框（原生任务对话框）必须在**当前调用帧同步创建**（既有测试断言 `close_tab`
    /// 返回后 pending prompt 即刻成立），receiver 随后交给共享异步核心
    /// [`Self::confirm_close_tab`]（与关窗确认流同一份实现，Ctrl+W 行为字节等价）。
    #[doc(hidden)]
    pub fn close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if idx >= self.model.borrow().tabs.len() {
            return;
        }
        // 发起时记录选项卡身份：确认框异步等待期间用户可能拖拽重排 / 另路关闭选项卡，
        // 下标不可靠，await 返回后须按身份复验再操作（P1-33）。
        let tab_id = self.model.borrow().tabs[idx].payload.editor.entity_id();
        // 未命名选项卡（无论脏与否：空内容同样在盘上有会话槽位）→ 一律弹确认
        // （是=另存为转正、否=删除临时槽位、取消=留在应用）；命名文件仅当脏（有
        // 未落盘修改）才询问，干净直通关闭。
        if self.model.borrow().tabs[idx].payload.file_path.is_some()
            && !self.model.borrow().tabs[idx].payload.dirty
        {
            self.remove_tab(idx, window, cx);
            return;
        }
        // 未保存 / 未命名 → 弹原生任务对话框，异步等待用户选择。
        let entity = cx.entity();
        let answer = window.prompt(
            PromptLevel::Warning,
            "未保存的更改",
            Some("此文件尚未保存，关闭前要保存吗？"),
            &["保存", "不保存", "cancel"],
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                let _ = Self::confirm_close_tab(cx, &entity, tab_id, answer).await;
            })
            .detach();
    }

    /// 逐 tab「确认并关闭」的共享异步核心：`close_tab`（Ctrl+W）与关窗确认流共用同一份
    /// 实现，保证两端行为一致。调用方已**同步创建**确认框（receiver 传入，保持 Ctrl+W
    /// 的 pending-prompt 即刻语义）；本方法 await 答案 → P1-33 按「发起时选项卡身份
    /// （CodeEditor 实体 id）」复验下标 → 三分支（PDF 走待保存模型 save / 命名文本写盘 /
    /// 未命名另存为）→ 关闭或保持。返回 [`TabCloseOutcome`]。
    async fn confirm_close_tab(
        cx: &mut AsyncWindowContext,
        app: &gpui::Entity<Self>,
        tab_id: gpui::EntityId,
        answer: oneshot::Receiver<usize>,
    ) -> TabCloseOutcome {
        // oneshot 通道被取消视为"取消"
        let idx_ans = answer.await.unwrap_or(2);
        // P1-33：await 期间用户可能拖拽重排 / 经其它路径关闭选项卡，原 `idx` 已不可靠。
        // 按「发起时的选项卡身份（CodeEditor 实体 id）」复验当前下标；已不在（被其它
        // 路径关闭）→ 放弃本次关闭（不误删/误存错选项卡），视为已关闭。
        let Some(idx) = cx
            .update_window_entity(app, |this, _w, _cx| {
                this.tab_index_for_editor_id(tab_id)
            })
            .unwrap_or(None)
        else {
            return TabCloseOutcome::Closed;
        };
        let should_close = match idx_ans {
            0 => {
                // PDF 选项卡：走待保存模型——触发 PdfViewer::save，等完成信号；
                // 保存成功（或本就无待存）才关，失败保留标签（observe 已 toast）。
                let is_pdf = cx
                    .update_window_entity(app, |this, _w, _cx| {
                        this.model.borrow().tabs
                            .get(idx)
                            .is_some_and(|t| matches!(t.payload.reader, MediaReader::Pdf(_)))
                    })
                    .unwrap_or(false);
                if is_pdf {
                    // 触发 PdfViewer::save（fire-and-forget，成功清 dirty + notify）；
                    // 随后在**前台**用 timer 轮询 dirty 是否清（save 成功即清）。不在
                    // 后台做阻塞 recv / 长自旋——与 save 自身的 worker 任务零竞争
                    // （后台线程池被阻塞 recv 占住会让 save 的 worker 任务饿死）。
                    let started = cx
                        .update_window_entity(app, |this, _w, cx| {
                            let p = this
                                .model.borrow().tabs
                                .get(idx)
                                .and_then(|t| match &t.payload.reader {
                                    MediaReader::Pdf(p) => Some(p.clone()),
                                    _ => None,
                                });
                            p.map(|p| p.update(cx, |v, cx| v.save(cx)))
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if !started {
                        true // 无待存 → 直接关
                    } else {
                        // 等 save 完成（dirty 清）：200 × 25ms = 5s 上限；
                        // save 失败 → dirty 保持 → 超时返回 false → 保留标签。
                        let mut saved = false;
                        for _ in 0..200 {
                            let clean = cx
                                .update_window_entity(app, |this, _w, cx| {
                                    this.model.borrow().tabs
                                        .get(idx)
                                        .map(|t| match &t.payload.reader {
                                            MediaReader::Pdf(p) => {
                                                !p.read(cx).is_dirty()
                                            }
                                            _ => true,
                                        })
                                        .unwrap_or(true)
                                })
                                .unwrap_or(true);
                            if clean {
                                saved = true;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(25))
                                .await;
                        }
                        saved
                    }
                } else {
                    let (saved, need_dialog) = cx
                        .update_window_entity(app, |this, _window, cx| {
                            // 渐进加载未完成：关闭确认选「保存」时不得把空/prefix 写盘；
                            // 拒绝保存并保持标签打开（按取消处理）。
                            if this.model.borrow().tab_loading_locked(idx) {
                                this.model.borrow_mut().status =
                                    SharedString::from("正在打开大文档，加载完成前无法保存");
                                this.model.borrow_mut().status_ok = false;
                                cx.notify();
                                return (Some(false), false);
                            }
                            // 先取出 path（owned）再 match，避免 `match` 掮获 `borrow()`
                            // 临时 Ref 跨过块内 `&mut self` 调用（E0502 / 借用约束收窄）。
                            let path = this
                                .model.borrow().tabs
                                .get(idx)
                                .and_then(|t| t.payload.file_path.clone());
                            match path {
                                Some(p) => {
                                    // 按目标身份 + 内容版本写下当前有效文本（write_to_path
                                    // 内部重定位并重读 live2/WyEditor 实时内容）。
                                    let saved = match this.tab_save_target(idx, cx) {
                                        Some(target) => this.write_to_path(target, &p, cx),
                                        None => false,
                                    };
                                    (Some(saved), false)
                                }
                                None => (None, true),
                            }
                        })
                        .unwrap_or((None, false));
                    if need_dialog {
                        // 未命名：另存为对话框 await 完成（内部按需移除该 tab / 保持），
                        // 当前不在此移除；结果直接映射为本次确认结果并提前返回。
                        return if Self::save_unnamed_and_close_async(cx, app, tab_id).await {
                            TabCloseOutcome::Closed
                        } else {
                            TabCloseOutcome::Cancelled
                        };
                    } else {
                        saved.unwrap_or(false)
                    }
                }
            }
            1 => true,
            _ => false,
        };
        if should_close {
            let _ = cx.update_window_entity(app, |this, window, cx| {
                // 移除前再按身份复验一次（不按早期 `idx` 误删重排后的别的 tab）。
                if let Some(cur_idx) = this.tab_index_for_editor_id(tab_id) {
                    this.remove_tab(cur_idx, window, cx);
                }
            });
            TabCloseOutcome::Closed
        } else {
            TabCloseOutcome::Cancelled
        }
    }

    /// 关窗确认流（`on_window_should_close` 拦截后 spawn 里跑）：快照当前「需确认 tab」
    /// （脏 / 未命名，口径同 [`Self::has_tabs_needing_confirm`]）的实体 id 集合 → 逐 id
    /// 同步弹一个原生任务对话框（复用 `close_tab` 文案与按钮）调共享确认核心；任一
    /// 「取消」→ 中止流、保持窗口；全部关闭 → 复位重入守卫并真正退出
    /// （`tray::shutdown` + `cx.quit`，绕过 should_close——与菜单「退出」同旁路）。
    /// 结束（取消 / 全部关闭任一路径）都复位 [`EditorApp::window_close_pending`] 守卫。
    pub(super) async fn run_window_close_confirmation(
        cx: &mut AsyncWindowContext,
        app: &gpui::Entity<Self>,
    ) {
        // 快照此刻「需确认 tab」的实体 id（逐 id 处理；确认框等待期间用户不能操作主
        // 窗口，但每个 tab 处理前仍按 id 现查一次，防另路关闭/转干净，稳过 P1-33 语义）。
        let pending_ids: Vec<gpui::EntityId> = cx
            .update_window_entity(app, |this, _w, _cx| {
                this.model
                    .borrow()
                    .tabs
                    .iter()
                    .filter(|t| t.payload.file_path.is_none() || t.payload.dirty)
                    .map(|t| t.payload.editor.entity_id())
                    .collect()
            })
            .unwrap_or_default();
        let mut aborted = false;
        for tab_id in pending_ids {
            // ① 按 id 现查：已不在（另路关闭）→ 跳过；无需确认（已转干净）→ 直关；
            //    仍需确认 → 进入弹框流程。
            let needs_confirm = cx
                .update_window_entity(app, |this, window, cx| {
                    match this.tab_index_for_editor_id(tab_id) {
                        None => false,
                        Some(idx) => {
                            // 先提纯「干净」判定（owned）再分支：条件里的 `borrow()`
                            // 临时 Ref 跨过块内 `&mut self` 调用（E0502 / 借用约束收窄），
                            // 与 close_tab 同款姿势。
                            let clean = {
                                let t = &this.model.borrow().tabs[idx].payload;
                                t.file_path.is_some() && !t.dirty
                            };
                            if clean {
                                this.remove_tab(idx, window, cx);
                                false
                            } else {
                                true
                            }
                        }
                    }
                })
                .unwrap_or(false);
            if !needs_confirm {
                continue;
            }
            // ② 同步创建原生任务对话框（逐 tab，沿用 close_tab 文案与按钮）。
            let answer = cx
                .update_window_entity(app, |_this, window, cx| {
                    window.prompt(
                        PromptLevel::Warning,
                        "未保存的更改",
                        Some("此文件尚未保存，关闭前要保存吗？"),
                        &["保存", "不保存", "cancel"],
                        cx,
                    )
                })
                .unwrap_or_else(|_| oneshot::channel().1);
            // ③ 共享核心流确认；「取消」→ 中止整个关窗（保持窗口、不误关剩余 tab）。
            if let TabCloseOutcome::Cancelled =
                Self::confirm_close_tab(cx, app, tab_id, answer).await
            {
                aborted = true;
                break;
            }
        }
        // 任何路径结束都复位重入守卫/模式（取消 → 窗口保持、可再点 ×；全部关闭 → 收尾）。
        let force_quit = cx
            .update_window_entity(app, |this, _w, _cx| {
                this.window_close_pending = false;
                let force_quit = this.window_close_force_quit;
                this.window_close_force_quit = false;
                force_quit
            })
            .unwrap_or(false);
        if aborted {
            return;
        }
        if force_quit {
            // 托盘「退出」强制模式：整应用退出（不转正/不 remove 后留存 app；test 平台
            // `quit` 为 no-op，`quit_requests` 供可观测断言）。
            let _ = cx.update_window_entity(app, |this, _window, cx| {
                if this.is_primary() {
                    this.save_session_before_close(cx);
                }
                tray::shutdown();
                this.request_app_quit(cx);
            });
            return;
        }
        // 普通关窗：全部确认关闭 → 仅移除本窗口；其它窗口转正/托盘撤销由
        // `on_window_closed` → reconcile 接手（最后窗口由 gpui 自动退出）。
        let _ = cx.update_window_entity(app, |this, window, cx| {
            if this.is_primary() {
                this.save_session_before_close(cx);
            }
            window.remove_window();
        });
    }

    /// 关窗拦截判定：是否存在任何「需确认 tab」（脏或未命名）。口径与 `close_tab` 的
    /// 弹框判定完全一致（`on_window_should_close` 回调只读此谓词，不弹框）。
    pub(super) fn has_tabs_needing_confirm(&self) -> bool {
        self.model
            .borrow()
            .tabs
            .iter()
            .any(|t| t.payload.file_path.is_none() || t.payload.dirty)
    }

    /// 未命名选项卡关闭「保存（另存为）」→ 系统另存为对话框，成功转正后关闭该选项卡。
    /// 返回 `true` = 已另存为并关闭；`false` = 用户在另存为对话框取消（或该 tab 已被
    /// 其它路径关闭 / 写入失败）→ 该 tab 保持打开（不误关）。
    /// await 前后都按「发起时选项卡身份」复验（P1-33：对话框异步等待期间可能拖拽重排 /
    /// 另路关闭，await 返回后须按身份复验再操作）。
    /// 未命名关闭「另存为」await 前快照：按发起时实体身份取默认文件名 + 目标身份/内容
    /// 版本（不预取文本快照——等待期间的新编辑须在返回后重新读取落盘）。加载未完成时
    /// 拒绝另存为并保持标签（不弹对话框、不写出空/prefix 文件）。
    pub(super) fn begin_save_unnamed_and_close(
        &mut self,
        tab_id: gpui::EntityId,
        cx: &mut Context<Self>,
    ) -> Option<(String, super::file_ops::SaveTarget)> {
        let idx = self.tab_index_for_editor_id(tab_id)?;
        if self.model.borrow().tab_loading_locked(idx) {
            self.model.borrow_mut().status =
                SharedString::from("正在打开大文档，加载完成前无法另存为");
            self.model.borrow_mut().status_ok = false;
            cx.notify();
            return None;
        }
        let file_name = self.tab_file_name(idx);
        let target = self.tab_save_target(idx, cx)?;
        Some((file_name, target))
    }

    /// 未命名关闭路径「另存为对话框返回后的落地核心」（生产异步回调与测试注入共用）：
    /// 按 `target` 身份重定位并写当前有效文本；仅在版本未变（等待期间未再编辑）而清
    /// dirty 后才关闭该 tab。身份已不在 / 写失败 / 期间被编辑（保留 dirty）→ 不关闭，
    /// 返回 false（安全中止，不误关含未保存态/别家 tab）。
    pub(super) fn finish_save_unnamed_and_close(
        &mut self,
        target: super::file_ops::SaveTarget,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.write_to_path(target, path, cx) {
            return false;
        }
        // 写盘成功后再按身份复验：仅在 dirty 已清（版本未变、无新编辑）时移除该 tab。
        let Some(cur_idx) = self.tab_index_for_editor_id(target.tab_id) else {
            return false;
        };
        let clean = self
            .model
            .borrow()
            .tabs
            .get(cur_idx)
            .is_some_and(|t| !t.payload.dirty);
        if !clean {
            return false;
        }
        self.remove_tab(cur_idx, window, cx);
        true
    }

    async fn save_unnamed_and_close_async(
        cx: &mut AsyncWindowContext,
        app: &gpui::Entity<Self>,
        tab_id: gpui::EntityId,
    ) -> bool {
        // await 另存为对话框前按身份取快照（文件名 + 目标身份/内容版本）；对话框异步
        // 期间不能持 `&mut self`，先按身份取 owned 值。加载未完成时拒绝另存为并保持
        // 标签（不弹对话框、不写出空/prefix 文件）。
        let Some((file_name, target)) = cx
            .update_window_entity(app, |this, _w, cx| {
                this.begin_save_unnamed_and_close(tab_id, cx)
            })
            .unwrap_or(None)
        else {
            return false;
        };
        let Some(file) = rfd::AsyncFileDialog::new()
            .set_title("保存文件")
            .set_file_name(&file_name)
            .save_file()
            .await
        else {
            return false; // 另存为对话框取消 → 取消关闭
        };
        let file = file.path().to_path_buf();
        // 对话框 await 返回后按身份重定位 + 重读最新文本 + 版本/脏守卫（见 finish 核心）。
        cx.update_window_entity(app, |this, window, cx| {
            this.finish_save_unnamed_and_close(target, &file, window, cx)
        })
        .unwrap_or(false)
    }

    /// 动作体在 `AppModel::remove_tab`。glue 转发。
    #[doc(hidden)]
    pub fn remove_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        // 关闭的正是活动选项卡 → 活动下标变化（域内选中新活动，不经本 activate_tab glue）
        // → 重新武装视频自动隐藏：手动打开覆盖复位（落回文本/另一视频都从隐藏开始）。
        // 移除非活动选项卡不扰动（仍在同一视频 tab 上，保留用户手动打开）。
        let removing_active = self.model.borrow().active_tab == idx;
        if removing_active {
            self.sidebar.video_hide_override = false;
        }
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().remove_tab(host, idx, window, cx);
    }

    /// 标记“选项卡栏最近在滚动”：横向滚动条立即可见，并重启自动隐藏计时
    /// （[`TAB_HSCROLL_HIDE_MS`] 后无新滚动则隐藏）。`SeqAfter` 代序作废旧定时器，
    /// 旧定时器到点不误清新滚动。`TabBar` 实体滚轮回调经 `TabsHost` 反调本方法。
    pub(super) fn poke_tab_hscroll(&mut self, cx: &mut Context<Self>) {
        *self.tab_bar_hscroll.visible.borrow_mut() = true;
        cx.notify();
        let weak = cx.weak_entity();
        self.tab_hscroll_delay.after(
            cx,
            std::time::Duration::from_millis(TAB_HSCROLL_HIDE_MS),
            move |app| {
                let _ = weak.update(app, |app, cx| {
                    *app.tab_bar_hscroll.visible.borrow_mut() = false;
                    cx.notify();
                });
            },
        );
    }

    /// 选项卡栏渲染**宿主 facade**（逻辑迁 shell_tabs `TabBar` 实体）：宿主渲染期把
    /// `&mut self.tab_bounds`（拖拽命中槽，实体重建 + 记录器写回）/ `&self.tab_bar_hscroll`
    /// 与按模型预取的派生布尔（眼睛钮可见性 = 活动 tab 是否 Markdown、当前是否开预览）
    /// 传入域实体渲染。——渲染期禁入宿主（宿主正被 render 借用），派生数据以参数预取。
    pub(super) fn render_tab_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let active_is_md = self
            .model
            .borrow()
            .tabs
            .get(self.model.borrow().active_tab)
            .and_then(|t| t.payload.file_path.as_ref())
            .map(|p| Self::is_markdown_path(p))
            .unwrap_or(false);
        let preview_on = self.show_preview();
        // 渲染期预取派生布尔：已打开文件夹（`files.root` 非空）→ 菜单「Reveal in
        // Explorer View」启用判定（未开文件夹 → 文件树无可定位目标，禁用）。
        let files_root_open = self.sidebar.files.root.is_some();
        self.tab_bar_view.update(cx, |tb, cx| {
            tb.render_tab_bar(
                &mut self.tab_bounds,
                &self.tab_bar_hscroll,
                active_is_md,
                preview_on,
                files_root_open,
                window,
                cx,
            )
        })
    }

    /// 选项卡栏右键菜单 Overlay：按右键时记录的**窗口坐标**定位
    /// （`AnchoredPositionMode::Window` + `position(pos)`——`position()` 才是 gpui 语义里
    /// 「窗口坐标」入参；旧的 `offset(pos)` 缺 `position()` 时会被当作「相对锚定元素自身
    /// 静态布局位置的偏移」，而本菜单包在 `#tab-bar-menu` 外壳 flex 流内、静态位在窗口
    /// 底部 → 菜单被推出窗口再被 `snap_to_window_with_margin` 钳回底部（沉底 bug）。
    /// 媒体右键菜单因直接作为外壳 flex 直子、静态位恰为 (0,0) 才表现出正常而已，同隐患。
    /// 菜单槽位（pos/实体/订阅）留宿主（测试直读 + 前置弹窗互关直清），`TabBar` 实体
    /// 经 `TabsHost` 落地。
    pub(super) fn render_tab_bar_menu(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(pos) = self.tab_bar_menu.pos else {
            return div().into_any_element();
        };
        let Some(menu) = self.tab_bar_menu.entity.clone() else {
            return div().into_any_element();
        };
        div()
            .id("tab-bar-menu")
            .debug_selector(|| "tab-bar-menu".into())
            .child(ui::menu::popup_overlay(pos, menu, ui::menu::MENU_EDGE_MARGIN))
            .into_any_element()
    }

    // -----------------------------------------------------------------
        // 批量关闭 + 移入/复制新窗口（动作体在 AppModel，glue 转发）
    // -----------------------------------------------------------------

    /// 批量关闭动作体在 `AppModel`（tab_close_guard/others/right/all/saved）。
    /// 「关闭其他」：关闭除 `idx` 外全部；任一受影响脏/未命名 → 中止一个都不关。
    pub(super) fn tab_close_others(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().tab_close_others(host, idx, window, cx);
    }

    /// 「关闭右侧」：关闭 `idx` 右侧全部；任一受影响脏/未命名 → 中止一个都不关。
    pub(super) fn tab_close_right(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().tab_close_right(host, idx, window, cx);
    }

    /// 「关闭全部」：关闭全部；任一脏/未命名 → 中止一个都不关。
    pub(super) fn tab_close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().tab_close_all(host, window, cx);
    }

    /// 「关闭已保存」：只关 `有路径 && !dirty` 的选项卡（定义如此，无中止语义）；
    /// 脏 / 未命名 / 无路径空选项卡保留。
    pub(super) fn tab_close_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().tab_close_saved(host, window, cx);
    }

    /// 「移入新窗口」：取载荷 → 拆进新独立窗口（级联偏移 = 源窗口左上 + (24,24)）。
    /// 源窗口剩零选项卡 → 现行为回欢迎页；detached 窗口同样可再拆。
    pub(super) fn tab_move_to_new_window(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.model.borrow().tabs.len() {
            return;
        }
        let Some(payload) = self.commit_live_and_take_tab_payload(idx, window, cx) else {
            return;
        };
        self.split_tab_to_new_window(payload, Point::new(px(24.), px(24.)), window, cx);
    }

    /// 「复制到新窗口」：源选项卡**保留原状**；文本类 = 内容快照副本（独立编辑器缓冲，
    /// 可独立编辑）；媒体类 = 新窗口按原路径重新打开（文件不可变，路径即快照）。
    pub(super) fn tab_copy_to_new_window(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.model.borrow().tabs.len() {
            return;
        }
        // 先提纯 reader_none / media_path（owned）再分支，避免 `if` 条件里的 `borrow()`
        // 临时 Ref 跨过块内 `&mut self` 调用（E0502 / 借用约束收窄）。
        let reader_none = self.model.borrow().tabs[idx].payload.reader.is_none();
        let media_path = self.model.borrow().tabs[idx].payload.file_path.clone();
        if reader_none {
            self.tab_copy_text_to_new_window(idx, window, cx);
        } else if let Some(p) = media_path {
            // 媒体（PDF/图片/视频）：文件型不可变 → 新窗口按路径重开（路径即快照）。
            self.tab_copy_media_to_new_window(&p, window, cx);
        }
    }

    /// 文本类「复制到新窗口」：先 `make_tab` 得到空 EditorTab（免手抄 25 字段）→
    /// 用新的独立 CodeEditor 种子（有效文本/语言/光标）→ 回填元数据（路径/dirty/
    /// 预览等）→ `take_tab_payload` 转 DetachedTab → `split_tab_to_new_window`。
    /// 副本不共享源编辑器实体（独立缓冲）；源选项卡不动。复制期间源的编辑事件订阅会
    /// 置脏/刷新缓存，故**先喂编辑器、后回填元数据**（覆盖事件副作用，保 dirty 语义）。
    fn tab_copy_text_to_new_window(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 加载未完成：有效文本只有空/首块 prefix，复制会得到截断副本 → 拒绝且不建新窗。
        if self.model.borrow().tab_loading_locked(idx) {
            self.model.borrow_mut().status =
                SharedString::from("正在打开大文档，加载完成前无法复制到新窗口");
            self.model.borrow_mut().status_ok = false;
            cx.notify();
            return;
        }
        let (text, path, dirty, preview_on, readonly_preview, cursor_row, cursor_col, line_count, char_count, src_enc) = {
            let model = self.model.borrow();
            let t = &model.tabs[idx];
            (
                model.tab_effective_text(idx, cx),
                t.payload.file_path.clone(),
                t.payload.dirty,
                t.payload.preview_on,
                t.payload.readonly_preview,
                t.payload.cursor_row,
                t.payload.cursor_col,
                t.payload.line_count,
                t.payload.char_count,
                t.payload.source_encoding, // 复制 → 编码随文档走（保存回写不丢）
            )
        };
        let lang = path.as_ref().map(|p| Self::language_id(p));
        // 复制前记下源窗口活动选项卡：`make_tab` 把 `active_tab` 指到瞬态副本、
        // `take_tab_payload` 拔出副本后又把它改到末位选项卡——复制「非末位」选项卡时
        // 源窗口活动会跳到最后一个选项卡（可见闪烁）。取下后还原到复制前活动。
        let kept_active = self.model.borrow().active_tab;
        let new_idx = self.make_tab(window, cx);
        // ① 先喂独立编辑器（新实体，不共享源缓冲）：内容 / 语言沿用 / 光标保留。
        self.model.borrow().tabs[new_idx].payload.editor.update(cx, |ed, _cx| {
            ed.set_text(&text);
            if let Some(l) = lang {
                ed.set_language(Some(l));
            }
            ed.set_caret_to(ed.offset_for_line_col(cursor_row, cursor_col));
        });
        // ② 后回填元数据（覆盖 set_text 触发的编辑事件副作用，保 dirty/preview 语义）。
        {
            let mut model = self.model.borrow_mut();
            let t = &mut model.tabs[new_idx];
            t.payload.file_path = path.clone();
            t.payload.source_encoding = src_enc;
            t.payload.dirty = dirty;
            t.payload.content = SharedString::default();
            t.payload.line_count = line_count;
            t.payload.char_count = char_count;
            t.payload.cursor_row = cursor_row;
            t.payload.cursor_col = cursor_col;
            t.payload.preview_on = preview_on;
            t.payload.readonly_preview = readonly_preview;
        }
        let Some(payload) = self.take_tab_payload(new_idx) else {
            return;
        };
        // 还原源窗口活动选项卡（瞬态副本已拔出，原下标全部未变）。
        self.model.borrow_mut().active_tab = kept_active;
        // make_tab 期间的会话快照带瞬态副本 tab → 取下后立即补刷（detached 内部早退）。
        self.schedule_session_flush(cx, true);
        self.split_tab_to_new_window(payload, Point::new(px(24.), px(24.)), window, cx);
    }

    /// 媒体类「复制到新窗口」：新开一个 detached 窗口（占位空选项卡）→ 找到该窗口 →
    /// 占位让位于「按原路径重开」媒体（路径即不可变文件的快照，源选项卡保留）。
    fn tab_copy_media_to_new_window(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // ① 记当前已注册窗口句柄 → 开新 detached 窗口（占位空载荷）。
        let before: Vec<AnyWindowHandle> = if cx.has_global::<EditorAppRegistry>() {
            cx.global::<EditorAppRegistry>()
                .windows
                .snapshot()
                .iter()
                .map(|entry| entry.handle)
                .collect()
        } else {
            Vec::new()
        };
        let editor = cx.new(|cx| editor::CodeEditor::new(cx));
        let placeholder = DetachedTab {
            editor,
            reader: MediaReader::None,
            md_wy: None,
            md_wy_vscroll: gpui::ScrollHandle::new(),
            md_wy_install: MdWyInstall::default(),
            epub_images: Default::default(),
            epub_notes: Default::default(),
            file_path: None,
            dirty: false,
            source_encoding: None, // 媒体副本：按原路径重开，编码由新窗口打开时重新探测
            content: SharedString::default(),
            line_count: 1,
            char_count: 0,
            cursor_row: 0,
            cursor_col: 0,
            preview_on: false,
            preview_fullscreen: false,
            readonly_preview: false,
            loading_lock: false,
            edit_version: 0,
            reading_restore: None,
            md_restore_pending: None,
            live2_restore: None,
        };
        self.split_tab_to_new_window(placeholder, Point::new(px(24.), px(24.)), window, cx);
        // ② 找到刚注册的 detached 新窗口实体（不在 before）→ 占位让位、按原路径重开。
        let target = {
            let snapshot = cx.global::<EditorAppRegistry>().windows.snapshot();
            snapshot
                .iter()
                .find(|entry| {
                    !before.contains(&entry.handle)
                        && entry.role == WindowRole::Detached
                        && entry.weak.upgrade().is_some()
                })
                .map(|entry| (entry.weak.clone(), entry.handle))
        };
        let Some((target, wh)) = target else {
            return;
        };
        let reopen = path.to_path_buf();
        let _ = wh.update(cx, |_root, w, cx| {
            let _ = target.update(cx, |app, cx| {
                if !app.model.borrow().tabs.is_empty() {
                    app.remove_tab(0, w, cx); // 占位空选项卡让位
                }
                // 直调 `open_file_here`（而非 `open_file`）：本动作的目标窗口就是刚建的新
                // detached 窗口，若走 `open_file` 的媒体重定向，视频会被再投到媒体窗口、
                // 留下空 detached 窗口（media_window.rs 分流只认 `open_file` 一个入口）。
                // 新窗口不含该路径 → 无需「已开则激活」分支。
                app.open_file_here(&reopen.to_string_lossy(), w, cx);
            });
        });
    }
}
