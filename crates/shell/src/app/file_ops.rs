//! file_ops.

use super::*;
use ui::notification::{Notification, NotificationKind};

use config::limits::EDITOR_WRAP_MAX_LINES;
use editor::DocumentShape;
// file_ops 纯逻辑（prepare_text / prepare_chunk_text / is_large_path / PreparedText /
// set_tab_text）在 shell_core::file_ops，此处收敛为 `use` 引用（见下方 glue 转发）。
use session_store::ReadingProgress;
use shell_core::file_ops::{PreparedText, is_large_path, prepare_chunk_text, prepare_text};

/// [`EditorApp::apply_open_chunk`] 的结果：一块被如何处理（消费者据此决定继续/中止）。
enum ChunkApply {
    /// 首块装配成功，携带「打开瞬间的编辑版本号」（收尾的未编辑守卫）。
    Mounted(u64),
    /// 后续块追加成功（继续收下一块）。
    Appended,
    /// 目标选项卡已不存在 / 下标被换成其它文件（中止本打开流水线）。
    Stale,
}

/// 自包含媒体阅读器类型（PDF / 图片 / 视频）——[`EditorApp::load_media`] 的装配参数；
/// 解析/解码各由对应查看器在后台完成，窗口不阻塞。`pub`（经 `app` 重导出，
/// `tests/pdf.rs` 直接驱动 `load_media` 装配全 media 三态）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// PDF 阅读器（`PdfViewer`）：整页原样 + 侧边栏全文检索 + 页码。
    Pdf,
    /// 图片查看器（`ImageViewer`）：整图展示 + 同文件夹切换 + Ctrl+滚轮缩放。
    Image,
    /// 视频查看器（`VideoViewer`）：M1 首帧静态阅读 + 帧钟/控制键。
    #[cfg(feature = "video")]
    Video,
}

/// 保存 / 另存为异步续体的目标快照：发起时固定选项卡身份（`CodeEditor` 实体 id）与
/// 当前有效文本的内容版本。原生保存对话框 await 返回后据此重新定位并判断「等待期间
/// 是否又被编辑」，绝不按旧下标或旧文本快照盲写（重排 / 关闭 / 新建 tab 竞态）。
#[derive(Clone, Copy, Debug)]
pub(super) struct SaveTarget {
    /// 发起时选项卡的 `CodeEditor` 实体身份（重排后仍可定位原 tab）。
    pub(super) tab_id: gpui::EntityId,
    /// 发起时当前有效文本的内容版本（见 [`tab_content_version_in`]）。
    pub(super) version: u64,
}

/// 选项卡当前有效文本的内容版本（与 `AppModel::tab_effective_text` 同口径）：
/// `readonly_preview` 且 md_wy 已装载 → md_wy `content_gen`；`live_edit` 且 live2 已装载
/// → live2 `content_gen`（WYSIWYG 编辑推进）；其余回退源码编辑区 `CodeEditor::version`
/// （每次缓冲编辑推进；pending/预览滞后均以源码全文为权威）。高 4 位混入面类别
/// （源码 / live2 无文本面），防源码 ↔ live2 切换后两套版本号数值偶合。加载锁期返回 0
/// （保存前置已拒绝，不参与比较）。
fn tab_content_version_in(model: &AppModel, idx: usize, cx: &App) -> u64 {
    let Some(t) = model.tabs.get(idx) else {
        return 0;
    };
    if model.tab_loading_locked(idx) {
        return 0;
    }
    const LIVE_TAG: u64 = 0x8000_0000_0000_0000;
    const VER_MASK: u64 = 0x0FFF_FFFF_FFFF_FFFF;
    if t.payload.readonly_preview {
        if let Some(wy) = &t.payload.md_wy {
            let wy = wy.read(cx);
            if wy.is_loaded() {
                return LIVE_TAG | (wy.content_gen() & VER_MASK);
            }
        }
    }
    if t.live_edit
        && let Some(l2) = &t.live2
        && l2.read(cx).is_loaded()
    {
        return LIVE_TAG | (l2.read(cx).content_gen() & VER_MASK);
    }
    t.payload.editor.read(cx).version() & VER_MASK
}

/// 测试探针（`cfg(test)`）：大文档渐进打开消费者的「统一 notify」次数（= 批数）与
/// 收到/应用的块消息数。P1b 回归断言「批级装配确实把 per-chunk 重绘降为 per-batch」，
/// 且块消息无一丢失（两者相等则每批只收到 1 块的极端时序下也不少于块数）。
#[cfg(test)]
pub(crate) static PROGRESSIVE_OPEN_NOTIFIES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(crate) static PROGRESSIVE_OPEN_CHUNKS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
/// 测试探针（`cfg(test)`）：收到/应用的**进度消息**（`OpenMsg::Progress`）数。P2 回归
/// 断言「状态栏行/字数随读随跳」：进度消息数 ≥ 1（内容消息仍只有首块 1 个），
/// notify = 2（首块挂载 + 收尾）+ ticks（每次进度一跳）。
#[cfg(test)]
pub(crate) static PROGRESSIVE_OPEN_TICKS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
/// 测试探针（`cfg(test)`）：EPUB 后台解析完成/失败回主线程落地回调次数（含目标占位
/// 已关闭的 no-op 路径）——测试据此确定异步回调已执行，不依赖状态文案（no-op 不改状态）。
#[cfg(test)]
pub(crate) static EPUB_ASYNC_RESOLVED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 生产者 → 消费者的消息（大文档分块打开的异步通道）。
enum OpenMsg {
    /// 仅首块（即位挂载：内容瞬时可见）；其余块不再逐块上屏。生产端已在后台把首块
    /// 建好 Rope / 行数 / 字符数 / 行宽统计 / 文档形状，消费端 O(1) 接管（无 UI 重扫）。
    Chunk(PreparedText),
    /// 后续块的后台字节级统计（不携内容，主线程 O(1) 更新）：状态栏行/字数
    /// **随读随跳**——不再是「挂载小计数 → 整篇换装瞬间跳到终值」（P2）。
    Progress {
        /// 已读完整行的累计行数（`hist` 求和，O(块)）。
        lines: usize,
        /// 已读完整行的累计字符数（`TextChunk::chars` 累积，Unicode 标量）。
        chars: usize,
    },
    /// 生产端在后台把整篇归一化文本建成 Rope + 汇总统计，EOF 一次性交给主线程换装
    /// （消除主线程逐块 `Rope::insert` 的 4.5s 冻结）。
    Eof {
        src_len: u64,
        full: ropey::Rope,
        hist: editor::buffer::LineWidthHistogram,
        max_line_chars: usize,
        /// 整篇精确文档形状（后台 `DocumentShape::from_rope` 算好；EOF 换装直接接管，
        /// 不在 UI 线程扫描/估计）。
        shape: DocumentShape,
        /// 本文件探测出的源文本编码（None = 纯 UTF-8），消费端写回选项卡，保存按
        /// 此编码回写（见 [`text_open::encoding`]）。
        src_encoding: Option<&'static encoding_rs::Encoding>,
    },
    Err(std::io::Error),
}

/// 后台分块读盘 + 归一化 + 逐块统计的生产者：`send().await` 背压外推（读满让出），
/// EOF / 出错 / 消费端放弃即收尾关闭通道。
///
/// **P1（消除主线程逐块追加冻结）**：只把**首块**推给主线程作即时挂载（内容瞬时可见）；
/// 其余块全部在后台攒进整篇 String + 汇总统计，EOF 时后台 `Rope::from_str` 建成整篇
/// rope，一次性交回主线程换装（O(1)）。主线程不再逐块 `Rope::insert`（128MB/312万行
/// debug 下每 1MB ~35ms → 免掉 4.5s 冻结）。
async fn read_chunks_async(
    mut prod_tx: futures::channel::mpsc::Sender<OpenMsg>,
    prod_p: std::path::PathBuf,
) {
    use futures::SinkExt as _;
    let t = std::time::Instant::now();
    let mut reader = match text_open::ChunkReader::open(&prod_p) {
        Ok(r) => r,
        Err(e) => {
            let _ = prod_tx.send(OpenMsg::Err(e)).await;
            prod_tx.close_channel();
            return;
        }
    };
    let mut full: String = String::new();
    let mut cum_hist = editor::buffer::LineWidthHistogram::new();
    let mut cum_mx = 0usize;
    let mut cum_lines = 0usize;
    let mut cum_chars = 0usize;
    let mut first_sent = false;
    loop {
        match reader.next_chunk() {
            Ok(Some(chunk)) => {
                // 逐块已在后台算好精确 hist/max → 汇总（EOF 换装用）。
                cum_mx = cum_mx.max(chunk.max_line_chars);
                for (w, c) in chunk.hist.iter() {
                    *cum_hist.entry(*w).or_insert(0) += c;
                }
                // 累计行/字数（字节级统计路径，O(1)/行）——状态栏「数字跳动」用。
                cum_lines += chunk.hist.values().sum::<usize>();
                cum_chars += chunk.chars;
                // 整篇（含首块）都在后台攒进 String —— 首块同时推送主线程作即时挂载，
                // 其余块只进 `full` 不再上主线程逐块 `Rope::insert`（→ 不冻结）。
                full.push_str(&chunk.text);
                if !first_sent {
                    // 首块挂载产物（Rope / 行数 / 字符数 / 形状）在后台一次建好，消费端
                    // 只做所有权接管（消除 UI 线程 `Rope::from` / `lines().count()` /
                    // `chars().count()` / 形状扫描）。
                    let prep = prepare_chunk_text(
                        chunk.text,
                        chunk.hist,
                        chunk.max_line_chars,
                        chunk.chars,
                    );
                    if prod_tx.send(OpenMsg::Chunk(prep)).await.is_err() {
                        return; // 消费端已放弃 → 停止读盘
                    }
                    first_sent = true;
                } else {
                    // 状态栏进度：每块 O(1) 推一次累计行/字（不携内容、不逐块上屏，
                    // 主线程只 O(1) 更新计数 + notify，不重绘整篇）。
                    if prod_tx
                        .send(OpenMsg::Progress {
                            lines: cum_lines,
                            chars: cum_chars,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Ok(None) => {
                if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                    eprintln!(
                        "[MD_OPEN_DEBUG] 后台 分块读盘+归一化+逐块统计 合计: {} ms",
                        t.elapsed().as_millis()
                    );
                }
                let t_rope = std::time::Instant::now();
                let rope = ropey::Rope::from_str(&full);
                drop(full);
                if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                    eprintln!(
                        "[MD_OPEN_DEBUG] 后台 Rope::from_str(整篇) 合计: {} ms",
                        t_rope.elapsed().as_millis()
                    );
                }
                // 整篇文档形状也在后台精确算好（≤4MiB / 23MB+ 均零 UI 扫描）。
                let shape = DocumentShape::from_rope(&rope);
                let _ = prod_tx
                    .send(OpenMsg::Eof {
                        src_len: reader.total_bytes(),
                        full: rope,
                        hist: cum_hist,
                        max_line_chars: cum_mx,
                        shape,
                        src_encoding: reader.source_encoding(),
                    })
                    .await;
                prod_tx.close_channel();
                return;
            }
            Err(e) => {
                let _ = prod_tx.send(OpenMsg::Err(e)).await;
                prod_tx.close_channel();
                return;
            }
        }
    }
}

/// 打开失败通知的 id 类型（配合唯一 key，便于 5 秒后精确移除）。
struct OpenFailureNotification;

impl EditorApp {
    /// 渐进加载锁的唯一写入口：同步 `TabPayload::loading_lock` 与 CodeEditor 的
    /// `readonly` 标志（加载期键盘/IME/Paste/程序化编辑一律被编辑主链拒绝）。
    /// 只读预览保持只读（`readonly_preview` 为真时即使解锁加载锁也不解除只读）。
    fn set_tab_loading_lock(&mut self, idx: usize, locked: bool, cx: &mut Context<Self>) {
        {
            let mut model = self.model.borrow_mut();
            let Some(tab) = model.tabs.get_mut(idx) else {
                return;
            };
            tab.payload.loading_lock = locked;
        }
        self.sync_tab_source_readonly(idx, cx);
    }

    /// 重新同步源码编辑区只读位（loading_lock / readonly_preview / pending live2 未装）。
    pub(super) fn sync_tab_source_readonly(&mut self, idx: usize, cx: &mut Context<Self>) {
        shell_preview::live::sync_source_editor_readonly(&self.model, idx, cx);
    }

    /// 打开失败：状态栏置为失败，并弹出可点击关闭、5 秒后自动消失的通知。
    /// 同时**解锁**该路径选项卡的「加载期锁输入」：大文档分块流水线若在首块已挂载、
    /// EOF 之前读盘出错，`loading_lock` 只在 `finish_file_text` 复位——若失败路径不解锁，
    /// 选项卡将永久停在「已显示首块但不可编辑/滚动」的锁状态。
    /// 失败语义 = 保留已读到的部分内容、可继续查看/编辑（与旧同步失败的「不建 tab」
    /// 不同，这是异步路径的既有取舍）。
    fn report_open_failure(
        &mut self,
        p: &std::path::Path,
        e: &std::io::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matched: Vec<usize> = self
            .model
            .borrow()
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.payload.file_path.as_deref() == Some(p))
            .map(|(i, _)| i)
            .collect();
        for idx in matched {
            self.set_tab_loading_lock(idx, false, cx);
            // 大 md 默认 live pending 失败：清 pending + 推进代次 + 退出未装空壳回源码态，
            // 保留已读 prefix 可继续查看/编辑（不留永久占位/遮罩）。
            self.abort_pending_live_to_source(idx, cx);
        }
        self.show_open_failure_notice(p, e, window, cx);
    }

    /// 显示打开失败状态 + 可关闭通知（自动消失由 `push_notification` 统一调度，5s）。
    /// 调用方已完成目标 tab 的锁/pending 清理；本函数只管全局提示，不按路径匹配任何 tab。
    fn show_open_failure_notice(
        &mut self,
        p: &std::path::Path,
        e: &std::io::Error,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().status = SharedString::from(format!("打开失败：{e}"));
        self.model.borrow_mut().status_ok = false;
        let key = gpui::ElementId::from(SharedString::from(format!(
            "open-fail-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        )));
        self.push_notification(
            Notification::new()
                .id1::<OpenFailureNotification>(key)
                .title("打开失败")
                .message(format!("无法读取文件内容：{}\n{e}", p.display()))
                .with_type(NotificationKind::Error)
                .autohide(true),
            cx,
        );
        cx.notify();
    }

    /// 渐进打开（`spawn_progressive_open`）失败：按**打开时捕获的编辑器实体身份** +
    /// 打开代次定位目标 tab（首块挂载前 `file_path` 仍是 None，按路径匹配会漏），
    /// 解锁该 tab 并取消匹配代次的 pending live；陈旧/已换文件/已关闭的 tab 不受影响。
    fn report_progressive_open_failure(
        &mut self,
        p: &std::path::Path,
        e: &std::io::Error,
        target_editor_id: gpui::EntityId,
        progressive_open_gen: u64,
        live_open_gen: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.tab_index_for_editor_id(target_editor_id) else {
            // 目标 tab 已关闭：无需清理锁/pending；仍给全局失败提示（保留旧口径）。
            self.show_open_failure_notice(p, e, window, cx);
            return;
        };
        let abort_pending;
        {
            let mut model = self.model.borrow_mut();
            let Some(tab) = model.tabs.get_mut(idx) else {
                return;
            };
            if tab.progressive_open_gen != progressive_open_gen {
                return; // 同实体已被新一次打开接管：旧失败回调整段丢弃
            }
            if let Some(fp) = tab.payload.file_path.as_deref()
                && fp != p
            {
                return; // 已换成别的文件：不误伤
            }
            abort_pending = live_open_gen.is_some_and(|g| {
                tab.live_open_pending
                    .is_some_and(|pending| pending.generation == g)
            });
        }
        self.set_tab_loading_lock(idx, false, cx);
        if abort_pending {
            self.abort_pending_live_to_source(idx, cx);
        }
        self.show_open_failure_notice(p, e, window, cx);
    }

    /// 推送一条通知并统一接管自动消失调度（推入后 `cx.notify()`）。
    ///
    /// - 同 `(TypeId, key)` 替换：先移除旧条目及其定时令牌，避免重复卡片与旧 timer
    ///   误删新通知。
    /// - `should_autohide()` 为真 → 挂 5s 定时（[`config::timing::NOTIFICATION_AUTOHIDE_SECS`]），
    ///   到点按 token 比对后仅移除仍是该次推入的条目；为假 → 粘性直到点击/替换/程序移除。
    pub(crate) fn push_notification(&mut self, note: Notification, cx: &mut Context<Self>) {
        let id_type = note.id_type();
        let key = note.key().clone();
        let autohide = note.should_autohide();
        self.remove_notification_raw(id_type, &key);
        self.notifications.push(note);
        if autohide {
            self.notification_autohide_seq = self.notification_autohide_seq.wrapping_add(1);
            let token = self.notification_autohide_seq;
            self.notification_timers.push(NotificationTimerEntry {
                id_type,
                key: key.clone(),
                token,
            });
            let delay = std::time::Duration::from_secs(config::timing::NOTIFICATION_AUTOHIDE_SECS);
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(delay).await;
                let _ = cx.update(|app| {
                    let _ = weak.update(app, |this, ctx| {
                        this.expire_notification(id_type, &key, token, ctx);
                    });
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// 按「类型 + key」移除通知条目及对应定时令牌（不 notify；调用方按需 notify）。
    /// 返回是否确有通知被移除。
    pub(super) fn remove_notification_raw(
        &mut self,
        id_type: std::any::TypeId,
        key: &gpui::ElementId,
    ) -> bool {
        let before = self.notifications.len();
        self.notifications
            .retain(|n| !(n.id_type() == id_type && n.key() == key));
        self.notification_timers
            .retain(|t| !(t.id_type == id_type && &t.key == key));
        self.notifications.len() != before
    }

    /// 点击卡片关闭：只移除被点击的那一条（同 `TypeId + key`），其余并存通知保留；
    /// 移除后 `cx.notify()`。卡片点击与测试共用同一入口。
    pub(super) fn dismiss_notification_by_id(
        &mut self,
        id_type: std::any::TypeId,
        key: &gpui::ElementId,
        cx: &mut Context<Self>,
    ) {
        if self.remove_notification_raw(id_type, key) {
            cx.notify();
        }
    }

    /// 自动消失到点：仅当令牌仍对应当前条目时移除（替换/手动关闭后的旧 timer 为空操作）。
    fn expire_notification(
        &mut self,
        id_type: std::any::TypeId,
        key: &gpui::ElementId,
        token: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.notification_timers.iter().position(|t| t.token == token) else {
            return;
        };
        let entry = &self.notification_timers[idx];
        if entry.id_type != id_type || &entry.key != key {
            return;
        }
        self.notification_timers.remove(idx);
        if self.remove_notification_raw(id_type, key) {
            cx.notify();
        }
    }

    /// 按「类型 + key」精确移除一条通知（供程序移除复用；不 notify）。
    pub(crate) fn remove_notification1<T: 'static>(&mut self, key: gpui::ElementId) {
        let id_type = std::any::TypeId::of::<T>();
        self.remove_notification_raw(id_type, &key);
    }

    /// 记录最近打开的文件：去重置顶 + 截 [`RECENT_MAX`] + 立即持久化。
    /// 「打开最近」副作用集中入口（一次调用内完成「列表更新 + 落盘」，
    /// 消费点只调它，不散点直调 persist）。
    /// 逻辑在 [`AppModel::record_recent_file`]；此处 glue。
    #[doc(hidden)]
    pub fn record_recent_file(&mut self, path: &std::path::Path) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().record_recent_file(host, path);
    }

    /// 记录最近打开的文件夹：去重置顶 + 截 [`RECENT_MAX`] + 立即持久化
    /// （同 [`Self::record_recent_file`] 的副作用集中入口）。
    /// 逻辑在 [`AppModel::record_recent_folder`]；此处 glue。
    #[doc(hidden)]
    pub fn record_recent_folder(&mut self, path: &std::path::Path) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().record_recent_folder(host, path);
    }

    /// 从最近文件列表移除失效路径（点击失效项 → 命中同步路径外移除 + 落盘）：
    /// 状态栏提示，不尝试打开。
    /// 逻辑在 [`AppModel::remove_recent_file`]；此处 glue。
    pub(super) fn remove_recent_file(
        &mut self,
        path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host: &dyn AppHost = &*self;
        self.model
            .borrow_mut()
            .remove_recent_file(host, path, _window, cx);
    }

    /// 从最近文件夹列表移除失效路径（同 [`Self::remove_recent_file`]）。
    /// 逻辑在 [`AppModel::remove_recent_folder`]；此处 glue。
    pub(super) fn remove_recent_folder(
        &mut self,
        path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host: &dyn AppHost = &*self;
        self.model
            .borrow_mut()
            .remove_recent_folder(host, path, _window, cx);
    }

    /// 应用某选项卡的「阅读进度恢复」目标：把 store 值装入 `tab.reading_restore`
    /// （跨窗搬迁随身），再按 kind 分派实际恢复动作：
    /// - markdown/txt：编辑区主导（**首帧后** `scroll_to_line` + `set_caret_to`——编辑区
    ///   挂载但未布局时 `scroll_to_px` 会被 viewport 高 0 clamp 回顶）；预览右栏由既有
    ///   sync 状态机（shell_preview::scroll）自动收敛，**不手动驱动**。
    /// - epub：`md_wy.set_scroll_target`（WY 自钉循环，天生延迟安全、无需 window）。
    /// - pdf：写入 `viewer.restore_anchor`（`apply_loaded` 装配后消费）。
    ///
    /// 开关关 / store 无该路径 → 不动作。**会话恢复期间也套进度**：apply 只读 store
    /// 并设滚动/锚点，**不触发任何写盘**（写盘只走 [`Self::check_reading_progress`] /
    /// `remove_tab` / `save_all_reading_progress`），恢复期安全——用户最常见的「读到中途
    /// → 关 app → 重开 app」（渐进恢复 `restore_step → open_file → load_file_text`）
    /// 必须能套上存档进度，否则恢复出的 tab 停在开头（真机「阅读进度没作用」）。
    ///
    /// 已读进度在恢复**消费后**（文本：首帧滚动完成；epub/pdf：分派后）置
    /// `tab.reading_restore = None`（见 [`Self::apply_text_restore`] 与各匹配臂）。
    fn apply_reading_progress(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.borrow().restore_reading_progress {
            return;
        }
        // 从 store 按规范化路径取出进度（只读借用），随后再装入 `tab.reading_restore`
        // （跨窗搬迁随身）——先取后写，避免同语句双借。
        let (key, saved): (String, Option<ReadingProgress>) = {
            let model = self.model.borrow();
            let Some(tab) = model.tabs.get(idx) else {
                return;
            };
            let Some(path) = tab.payload.file_path.clone() else {
                return; // 未命名选项卡无进度
            };
            let key = session_store::reading_progress::normalize_key(&path);
            (key.clone(), model.reading_progress.get(&key).cloned())
        };
        let Some(saved) = saved else {
            shell_core::rp_diag::diag("apply", &format!("key={key} hit=miss"));
            return;
        };
        let kind = match &saved {
            ReadingProgress::Markdown { .. } => "markdown",
            ReadingProgress::Epub { .. } => "epub",
            ReadingProgress::Pdf { .. } => "pdf",
        };
        shell_core::rp_diag::diag(
            "apply",
            &format!(
                "key={key} hit kind={kind} value={}",
                shell_core::rp_diag::rp_value(&saved)
            ),
        );
        self.model.borrow_mut().tabs[idx].payload.reading_restore = Some(saved.clone());
        match saved {
            ReadingProgress::Markdown { top_line } => {
                shell_core::rp_diag::mark_preview_pending(key);
                let (editor, wy, is_md, live_edit, pending_open, split_preview, live_gen) = {
                    let model = self.model.borrow();
                    let Some(tab) = model.tabs.get(idx) else {
                        return;
                    };
                    (
                        tab.payload.editor.clone(),
                        tab.payload.md_wy.clone(),
                        tab.payload
                            .file_path
                            .as_deref()
                            .is_some_and(Self::is_markdown_path),
                        tab.live_edit,
                        tab.live_open_pending.is_some(),
                        tab.payload.preview_on && !tab.payload.preview_fullscreen,
                        tab.live_open_gen,
                    )
                };
                // Fix A：编辑区恢复之外，**同时**把右栏预览滚到存档块（对齐 EPUB 姿势）。
                // 目标写进 WyEditor `scroll_target` 由其 prepaint 自钉（小文档已同步喂源 →
                // 立即生效）；大文档两段式**空壳装配期**该目标会被 `advance_pending_scroll`
                // 丢弃（空文档 `scroll_to_line_impl` 返 NAN / 宿主未挂载 → 清 scroll_target，
                // markdown_wysiwyg view.rs:123-127/150-154，而 `install_open` 不动 target）、
                // 保底靠 Fix B 的 `md_restore_pending` 护栏兜住「预览→编辑区」回拉。
                // 保留给退出 live 后的右栏预览恢复。
                if let Some(wy) = wy {
                    wy.update(cx, |wy, _| wy.set_scroll_target(top_line));
                }
                {
                    let mut model = self.model.borrow_mut();
                    let Some(tab) = model.tabs.get_mut(idx) else {
                        return;
                    };
                    // live（WYSIWYG）可见面恢复：Markdown 默认打开即 live2，源码编辑区与
                    // 右栏 `md_wy` 均不可见 → 目标行记入 `live2_restore`，宿主逐帧
                    // `advance_live2_restore` 等 live2 装配完成后一次钉到该行并清位。
                    // txt 不走 live2（按路径身份区分，不因存档 variant 同为 Markdown 误设）。
                    if is_md {
                        tab.payload.live2_restore = Some(top_line);
                    } else {
                        tab.payload.live2_restore = None;
                    }
                    // Fix B：`md_restore_pending` 仅给真正需要「预览→源码」同步的分屏/
                    // 预览路径（如 txt 分屏预览、或 pending 已取消后的 md 预览态）；默认
                    // Markdown 打开会进入 live2（小文档 enter_live 在 apply 之后），由
                    // `live2_restore` 负责，不因默认 md live 设置。
                    let needs_md_restore = split_preview
                        && !live_edit
                        && !pending_open
                        && (!is_md || live_gen != 0);
                    tab.payload.md_restore_pending = if needs_md_restore {
                        Some((top_line, 0))
                    } else {
                        None
                    };
                }
                // 回调里按**编辑区实体**重新定位选项卡而非记住的下标——next-frame 到达前
                // 若有其它 tab 被关/开，下标已搬移（回调读旧 idx 会白丢恢复），实体身份
                // 恒可靠；回调体会在选项卡集合里没找到该实体时安全早退（tab 已关/已搬走）。
                cx.on_next_frame(window, move |this, _window, cx| {
                    this.apply_text_restore(&editor, top_line, cx);
                });
            }
            ReadingProgress::Epub { top_line } => {
                let wy = self
                    .model
                    .borrow()
                    .tabs
                    .get(idx)
                    .and_then(|t| t.payload.md_wy.clone());
                if let Some(wy) = wy {
                    wy.update(cx, |wy, _| wy.set_scroll_target(top_line));
                }
                self.model.borrow_mut().tabs[idx].payload.reading_restore = None;
            }
            ReadingProgress::Pdf {
                page_index,
                in_page_frac,
                zoom,
            } => {
                let pv = {
                    let model = self.model.borrow();
                    match model.tabs.get(idx).map(|t| &t.payload.reader) {
                        Some(MediaReader::Pdf(pv)) => Some(pv.clone()),
                        _ => None,
                    }
                };
                if let Some(pv) = pv {
                    pv.update(cx, |v, _| {
                        v.set_restore_anchor(page_index, in_page_frac, zoom)
                    });
                }
                self.model.borrow_mut().tabs[idx].payload.reading_restore = None;
            }
        }
    }

    /// 阅读进度**文本恢复**（`apply_reading_progress` 的 next-frame 回调体）：编辑区主导
    /// 滚到目标源码行 + 光标落该行。此时编辑器已首帧渲染有真实视口，`scroll_to_px` 不再
    /// 被 viewport 高 0 clamp 回顶；目标行夹到当前行数（大文档首块在途时保守下取）。
    /// 恢复消费完成后清 `tab.reading_restore`。
    fn apply_text_restore(
        &mut self,
        editor: &gpui::Entity<editor::CodeEditor>,
        top_line: usize,
        cx: &mut Context<Self>,
    ) {
        let line = {
            let mut model = self.model.borrow_mut();
            // 以编辑区实体重新定位选项卡（关闭/搬移后下标会漂移，实体身份恒可靠）；
            // 已关/被换成其它文件（实体已不在选项卡集合）→ 安全早退。
            let Some(tab) = model.tabs.iter_mut().find(|t| t.payload.editor == *editor) else {
                return; // 选项卡已关/被换成其它文件
            };
            let line = top_line.min(tab.payload.editor.read(cx).line_count().saturating_sub(1));
            tab.payload.reading_restore = None; // 消费完成
            line
        };
        editor.update(cx, |ed, _| {
            let offset = ed.offset_for_line_col(line, 0);
            ed.scroll_to_line(line);
            ed.set_caret_to(offset);
        });
        // 诊断：请求行 / 夹后行 / 调用后实际视口顶（验证是否被 clamp 回顶——候选 d）。
        let after_top = editor.read(cx).viewport_top_line();
        shell_core::rp_diag::diag(
            "apply_text_restore",
            &format!("requested={top_line} clamped={line} after_viewport_top={after_top}"),
        );
        cx.notify();
    }

    /// 把已读取并预处理好的 UTF-8 文本载入指定选项卡，并刷新文件信息与状态。
    ///
    /// `prep`：读盘→归一化→Rope→行宽统计 的产物。同步小文档在 UI 线程现算
    /// （`defer_preview`=false，预览直接全量解析）；大文档由
    /// [`Self::spawn_background_open`] 走**两段式**：先快速挂载编辑器
    /// （`defer_preview`=true，统计为占位、预览延迟），
    /// **内容瞬时可见**；行宽统计与预览索引由后台完成后 `finish_file_text` O(1) 补齐。
    fn load_file_text(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        prep: PreparedText,
        window: &mut Window,
        cx: &mut Context<Self>,
        defer_preview: bool,
    ) {
        self.model.borrow_mut().search_scan = None; // 同一选项卡内容被替换 → 搜索缓存失效
        let mut model = self.model.borrow_mut();
        let Some(tab) = model.tabs.get_mut(idx) else {
            return;
        };
        let lang = Self::language_id(p);
        let PreparedText {
            rope,
            lines,
            chars,
            src_len,
            max_line_chars,
            line_width_histogram,
            shape,
        } = prep;
        if defer_preview {
            self.open_fast_count += 1; // 大文档两段式打开：快段（内容瞬时挂载）
        }
        // Markdown 文件编辑区默认软换行（其他文件默认不换行，见 make_tab 的 wrap_enabled）
        let is_md = Self::is_markdown_path(p);
        tab.payload.editor.update(cx, |ed, _cx| {
            // O(1) 装配：行宽统计与文档形状均在后台算好（直接接管，零 UI 重扫），
            // 不再 UI 线程 recompute_max_line（≈350ms）。
            // 大文档首块（defer_preview=true）：延后折叠/括号扫描到下一帧后台，
            // 首屏零同步重扫（首块 6561 行全行扫描 ≈146ms 挪出首帧临界路径）。
            if defer_preview {
                ed.set_rope_with_stats_defer_with_shape(
                    rope,
                    max_line_chars,
                    line_width_histogram,
                    shape,
                );
            } else {
                ed.set_rope_with_stats_with_shape(
                    rope,
                    max_line_chars,
                    line_width_histogram,
                    shape,
                );
            }
            if is_md && lines <= EDITOR_WRAP_MAX_LINES {
                // 自研编辑器尚不支持软换行（占位，API 一致；大文档无 DisplayMap 布局问题）
                ed.set_soft_wrap(true);
            }
            ed.set_language(Some(lang));
        });
        // 编辑器即刻挂载（大文档不再是「预览优先」：内容瞬时可见优先于预览/滚动条精度）。
        // P4-2：MD 预览统一走 WyEditor（`ensure_md_wy` 下方喂源）——不再为
        // MarkdownPreview 喂源（该后端已删除，M5-B5 P4-2）。txt 无预览，不建。
        tab.payload.file_path = Some(p.to_path_buf());
        // 普通文本/Markdown 选项卡：正文以编辑器 Rope 为准，不再整份镜像到
        // `content`（省一份全文副本，6MB 文件即省 6MB/卡）。EPUB/PDF 这类
        // `readonly_preview`（编辑区为空）才把正文存进 content。
        tab.payload.content = SharedString::default();
        tab.payload.line_count = lines;
        tab.payload.char_count = chars;
        tab.payload.cursor_row = 0;
        tab.payload.cursor_col = 0;
        tab.payload.dirty = false;
        // 运行时内存诊断：`MD_MEM_DEBUG=1 cargo run` 打开文件时输出各份文本副本
        // （定位"同样内容，.md 比 .txt 内存高"到底高在哪；预览解析驻留收进统一组件，
        // 用其内部 Doc 尺寸近似，不再单独读 MarkdownPreview——后端已删）。
        if std::env::var_os("MD_MEM_DEBUG").is_some() {
            let content_len = tab.payload.content.len();
            let editor_len = tab.payload.editor.read(cx).value().len();
            let wy_len = tab
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).len())
                .unwrap_or(0);
            eprintln!(
                "[MD_MEM_DEBUG] 打开 {:?}: 源文件 {} B / {} 行 / {} 字符 → 副本 content={} B + editor={} B + WyEditor Doc={} B",
                p.file_name(),
                src_len,
                lines,
                chars,
                content_len,
                editor_len,
                wy_len,
            );
        }
        if is_md {
            tab.payload.preview_on = true;
        }
        drop(model);
        self.model.borrow_mut().status =
            SharedString::from(if is_md && lines > EDITOR_WRAP_MAX_LINES {
                format!(
                    "已打开：{} · 大文档编辑区已关闭软换行（Ctrl+W 可开，预览保持换行）",
                    p.display()
                )
            } else {
                format!("已打开：{}", p.display())
            });
        self.model.borrow_mut().status_ok = true;
        // A2：MD 选项卡右栏预览统一组件（WyEditor 只读）——创建并喂源。
        //  - 同步小文档：就地 `set_source_text`（小，UI 可承受，与 md_preview.set_source 同）；
        //  - 大文档快速挂载（defer=true）：只建空壳，整篇 `Doc::open` 由后台
        //    `spawn_progressive_open` 算好、`finish_file_text` 里 `install_open`（不占 UI）。
        if is_md {
            self.ensure_md_wy(idx, window, cx, !defer_preview);
        }
        // 阅读进度恢复：文本装载完成 → 按 kind 分派（md/txt 走首帧后滚动；右栏预览由
        // sync 状态机自动收敛）。大文档首块（defer）也在此分派（next-frame 内夹当前行数）。
        self.apply_reading_progress(idx, window, cx);
        // 文件路径就位（make_tab 时机为未命名）→ 立即持久化记成 File 型。
        self.schedule_session_flush(cx, true);
        cx.notify();
    }

    /// 把文本灌入**已建好**的选项卡（会话恢复的未命名选项卡用）：与
    /// [`Self::load_file_text`] 走同一条 O(n) 装配管线（`prepare_text` → Rope +
    /// 行宽统计 + 行/字计数），但不设 `file_path`（保持「未命名」语义）、不建
    /// Markdown 预览（未命名选项卡 = 纯文本）。`make_tab` 已建空编辑器。
    /// 动作体在 [`AppModel::set_tab_text`]（shell_core::file_ops）；此处 glue。
    pub(super) fn set_tab_text(
        &mut self,
        idx: usize,
        text: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host: &dyn AppHost = &*self;
        self.model.borrow_mut().set_tab_text(host, idx, text, cx);
    }

    /// 大文档「先瞬时显示、后台补齐」的收尾段：**P1 起整篇 rope 由生产端在后台建好，
    /// 此处 `set_rope_with_stats` 一次性换装**（O(1)，替换首块的部分 rope；主线程不再
    /// 逐块追加，故打开全程不冻结）。守卫：选项卡仍存、仍是同一文件、且**打开后未编辑**
    /// （已编辑则跳过，让增量同步/编辑自身维护）。换装后 O(1) 修正统计，并给 Markdown
    /// 预览装上预建索引（登记增量基底，后续编辑即可走增量扫描）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_file_text(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        full: Option<ropey::Rope>,
        max_line_chars: usize,
        line_width_histogram: editor::buffer::LineWidthHistogram,
        shape: Option<DocumentShape>,
        md_wy_open: Option<markdown_wysiwyg::WyOpenResult>,
        resume_version: Option<u64>,
        progressive_open_gen: u64,
        live_open_gen: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 打开代次守卫（入口最先）：同实体被新一次渐进打开接管 → 本回调（含 path/
        // resume_version 早退分支）整段丢弃，不得取消/换装新打开。
        if self
            .model
            .borrow()
            .tabs
            .get(idx)
            .is_none_or(|t| t.progressive_open_gen != progressive_open_gen)
        {
            return;
        }
        // B3：文件换源会同步改写右栏 md_wy（install_open）→ 先作废任何在途后台装配
        //（否则旧切回装配在文件打开完成后把新打开的整篇覆盖回去）。仅 markdown 才喂
        // md_wy；此处提前作废不影响「本次 install_open」——它走同步、代号已换代。
        // Step2：**打开即提前整篇解析**（`md_wy_early` Pending/Done）在途 → EOF 收尾让位：
        // 首块挂载时 `ensure_md_wy` 已作废过陈旧在途，此处**不再 invalidate**（否则会把
        // 在途的早期解析丢弃，白做一次整篇 Doc::open），本次 EOF 也不重复 install（见下）。
        let early_live = Self::is_markdown_path(p)
            && self.model.borrow().tabs.get(idx).is_some_and(|t| {
                matches!(
                    t.payload.md_wy_install.early,
                    Some(MdWyEarly::Pending { .. }) | Some(MdWyEarly::Done)
                )
            });
        if Self::is_markdown_path(p) && !early_live {
            self.md_wy_invalidate_async(idx, cx);
        }
        let mut model = self.model.borrow_mut();
        let Some(tab) = model.tabs.get_mut(idx) else {
            return;
        };
        if tab.payload.file_path.as_deref() != Some(p) {
            // 选项卡已被换成其它文件：仅当本打开代次仍挂在该 tab 时清 pending + 推进
            // 代次并退出 pending live；不得动已换成新文件/新打开代次的 pending。
            let matches_gen = live_open_gen.is_some_and(|g| {
                tab.live_open_pending
                    .is_some_and(|pending| pending.generation == g)
            });
            drop(model);
            if matches_gen {
                self.set_tab_loading_lock(idx, false, cx);
                self.abort_pending_live_to_source(idx, cx);
            }
            cx.notify();
            return;
        }
        self.open_finish_count += 1; // 大文档两段式打开：慢段（整篇换装 + 预览索引补齐）
        if resume_version.is_some_and(|v| tab.payload.edit_version != v) {
            // 打开后已编辑（输入锁下本不应发生，防御）：不换装，保留用户编辑，解锁；
            // 清 pending + 推进代次并退出 pending live 回源码态（保留用户编辑可继续）。
            drop(model);
            self.set_tab_loading_lock(idx, false, cx);
            self.abort_pending_live_to_source(idx, cx);
            cx.notify();
            return;
        }
        let mut swapped = false;
        // 最终换装前先按**整篇最终行数**校正软换行：首块（如 6873 行）曾因 ≤ 阈值
        // 开启 wrap，整篇 23MB/64 万行换装时若仍开着，`reset_document_impl → resync_list
        // → wrap_sync_after_rows` 会逐可视行 `estimate_wrap_segments`（debug 实测 19s
        // 主线程卡顿）。必须在换装**之前**关闭 wrap，让 resync_list 内门控直接早退；
        // 反过来换装后再关，O(N) 扫描已经发生。
        let final_lines = full
            .as_ref()
            .map(|r| r.len_lines(ropey::LineType::LF))
            .or_else(|| shape.as_ref().map(|s| s.line_count()));
        if let Some(full) = full {
            // P1 换装：整篇 rope + 统计一次装入（O(1)；取代逐块追加）。换装后行/字计数
            // 跟着整篇统计走（与 `load_file_text` 同款更新）。
            // P3：用 `set_rope_with_stats_defer`（延后折叠候选/括号配对扫描）——否则
            // `resync_list(false)` 在 UI 线程整篇同步重扫折叠候选＋括号配对：≤20 万行的
            // 中等大文档（如 6.1MB/15.6 万行）恰好触发全量，debug 实测 ~3.4s 主线程卡顿
            // （`大文档测试.txt` 的「会卡」即此）。延后后同帧由打开收尾的
            // `refresh_fold_brackets` 在后台补齐同一份结果，UI 只留 O(1) 换装。
            // P4：用 `set_rope_with_stats_keep_highlight` 保留 Buffer id + 高亮缓存——
            // 换装后顶部窗口与挂载首块逐位相同，`tail_append` A0 门控跨版本复用缓存，
            // 大 `.rs` 整窗重解析（debug ~620ms）不再发生（「打开 .rs 会卡一下」根因）。
            let tail_row = tab.payload.editor.read(cx).line_count(); // 挂载首块行数 = 新内容起点
            let is_md = Self::is_markdown_path(p);
            let wrap = final_lines.is_some_and(|n| n <= EDITOR_WRAP_MAX_LINES);
            tab.payload.editor.update(cx, |ed, _| {
                if is_md {
                    ed.set_soft_wrap(wrap);
                }
                // 生产端后台已算好整篇精确形状 → 换装直接接管（≤4MiB / 23MB+ 均零 UI 扫描）。
                if let Some(shape) = shape {
                    ed.set_rope_with_stats_keep_highlight_with_shape(
                        full,
                        max_line_chars,
                        line_width_histogram,
                        tail_row,
                        shape,
                    );
                } else {
                    ed.set_rope_with_stats_keep_highlight(
                        full,
                        max_line_chars,
                        line_width_histogram,
                        tail_row,
                    );
                }
            });
            tab.payload.line_count = tab.payload.editor.read(cx).display_line_count();
            tab.payload.char_count = tab.payload.editor.read(cx).char_count();
            swapped = true;
        } else {
            // 无整篇（异常兜底）：统计就位（内容已是首块）。
            tab.payload.editor.update(cx, |ed, _| {
                ed.apply_stats(max_line_chars, line_width_histogram);
            });
        }
        // 整篇就绪：解锁编辑与 CodeEditor readonly（在 drop(model) 后经统一写入口同步）。
        // 大 md 默认 live2 pending：EOF 全文换装/解锁成功 → 置 source_ready，末尾触发
        // 最终安装（若此刻 md_wy 全文已同长则立即后台装 live2，否则等 md_wy 全文回调）。
        if let Some(pending) = tab.live_open_pending.as_mut()
            && (matches!(live_open_gen, None) || live_open_gen == Some(pending.generation))
        {
            pending.source_ready = true;
        }
        // 诊断：EOF 整篇换装前后编辑区视口顶（验证「换装清回顶部」机制 + 修复后回位）。
        if swapped {
            shell_core::rp_diag::diag(
                "finish_swap",
                &format!(
                    "after_viewport_top={} line_count={}",
                    tab.payload.editor.read(cx).viewport_top_line(),
                    tab.payload.line_count,
                ),
            );
        }
        // A4 脱离：MD 不再喂 MarkdownPreview / 登记增量基底（预览统一走 md_wy）——
        // 后台预建的 `WyOpenResult` 一次性 `install_open` 装配右栏 WyEditor 预览
        // （UI 线程只做 O(块) 换源重置，不背 Doc::open）。
        // Step2：早期解析在途/已装（early_live）→ 本次 EOF **跳过重复 install**
        //（`md_wy_open` 已按早装让位传 None；早期完成后自会 install）。
        if Self::is_markdown_path(p)
            && tab.payload.preview_on
            && !early_live
            && let Some(ed) = tab.payload.md_wy.clone()
            && let Some(wy) = md_wy_open
        {
            ed.update(cx, |ed, _| ed.install_open(wy));
            // Step3：EOF 兜底整篇装配落地 → 整篇已装，解除「整篇在途」标记。
            tab.payload.md_wy_install.pending_full = None;
        }
        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
            // 诊断“拖到底不到底”：量程就绪后的纵向总高。编辑器精确时应 ≈ 行数×行高；
            // 统一 WyEditor 预览也用确定性量程（`MarkdownPreview` 抽样模型已删，M5-B5
            // P4-2）。值远小于预期 → 对应栏量程坍缩。
            let editor_total = tab.payload.editor.read(cx).vertical_total_px();
            let wy_total = tab
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).frame_total().unwrap_or(0.))
                .unwrap_or(0.);
            eprintln!(
                "[MD_SCROLL] finish 后纵向 total——编辑器={editor_total:.0}px ({} 行), WyEditor={wy_total:.0}px",
                tab.payload.line_count,
            );
        }
        cx.notify();
        // 阅读进度：大文档 EOF 整篇换装（`set_rope_with_stats_keep_highlight` → editor
        // `reset_document_impl` 置 `desired_scroll=0`）会把编辑区滚动目标清回顶部，而首块
        // 挂载时 `apply_text_restore` 已把 `reading_restore` 消费掉 → 换装后无人再驱动。
        // 这里（未编辑换装守卫已在上方早退，`line_count` 已是整篇）**重新按存档驱动**到
        // 真实行：既修复「停回顶部」，也把首块行数夹取的位置修正到整篇真实行。
        drop(model); // 释放 RefCell 借（RefMut 有 Drop，默认活到函数尾），才能再借 &mut self
        // EOF 整篇换装/收尾 → 内容可见面已变，侧边栏当前文件扫描缓存失效。
        self.model.borrow_mut().search_scan = None;
        self.set_tab_loading_lock(idx, false, cx);
        // 无 pending/非 live 场景：源码已不 loading 后对**所有文本预览**（Markdown / 纯文本）
        // 按长度/就绪对账重喂右栏——防 early 晚到装旧长期陈旧，也补齐加载中创建预览（如
        // txt 在 loading_lock 期 toggle ON 只建了未加载空壳）的整篇装配。Markdown 已有
        // EOF 整篇 install 时此处同长直接返回，不重复解析。
        shell_preview::mdwy::md_wy_reconcile_non_pending(&self.model, idx, cx);
        if swapped {
            self.apply_reading_progress(idx, window, cx);
        }
        // 大 md 默认 live2 最终安装入口（EOF 触发；helper 自带 source_ready + 长度相等 +
        // 实体/代次守卫，md_wy 全文未就绪时 no-op，由 md_wy 全文安装回调再触发）。
        self.try_install_pending_live_from_md_wy(idx, cx);
    }

    /// 大文档「分块读盘 · 渐进装配」打开流水线：
    /// 1. **生产者**（后台线程）：[`text_open::open_progress::produce_open_chunks`] 逐块
    ///    `File::read`→UTF-8 校验→CRLF 归一化→按块精确算行宽统计（读多少、发多少，
    ///    不再整篇 `read_to_string` 物化 ~1× 文件字节的 String 临时代理），经 channel
    ///    把每一块推给消费者，首块下限 256KB（几十 KB 即出首屏）、之后 1MB；
    /// 2. **消费者**（逐块到主线程）：首块 [`Self::apply_open_chunk`] 走
    ///    `load_file_text`(defer) 快速挂载（内容瞬时可见）；后续块 O(块大小) 追加，
    ///    滚动/撤销/光标保留，横向量程随块精确补齐；
    /// 3. **收尾**：md 后台 `scan_blocks` 建索引 → `finish_file_text` O(1) 装预览 +
    ///    最终状态。
    ///
    /// `idx` 处须已存在选项卡（由 `open_file` 先 `make_tab` 新建）。
    fn spawn_progressive_open(
        &mut self,
        idx: usize,
        p: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().status =
            SharedString::from(format!("正在打开大文档：{}…", p.display()));
        self.model.borrow_mut().status_ok = true;
        // 加载锁在打开动作返回前即置位（首块挂载前也算加载中）：同步 CodeEditor readonly，
        // 防首块前/首块后输入写入 prefix 与 EOF 换装竞态；EOF/失败/重置路径统一负责解锁。
        self.set_tab_loading_lock(idx, true, cx);
        let is_md = Self::is_markdown_path(&p);
        // 大 md 从打开动作返回前即建立默认 live 状态（未 loaded 空壳 + live_edit=true +
        // 模型级 editable=false + pending 新代次）：首帧 `render_body` 走 `app-live-body`
        // 全宽 WYSIWYG 宿主，不再先闪「源码 + 预览分屏」。最终安装见 EOF/`md_wy` 全文
        // 回调触发的 `try_install_pending_live_from_md_wy`。
        let live_open_gen = if is_md {
            self.enter_live_pending_for_tab(idx, window, cx);
            self.model
                .borrow()
                .tabs
                .get(idx)
                .and_then(|t| t.live_open_pending)
                .map(|pending| pending.generation)
        } else {
            None
        };
        // 渐进打开身份：编辑器实体 id（重排/关闭前序 tab 后仍能定位原 tab）+ 本次
        // 打开代次（同实体快速重开时作废旧回调）。所有后台回调都按此解析当前 idx。
        let progressive_open_gen = shell_core::next_live_open_gen();
        let target_editor_id = {
            let mut model = self.model.borrow_mut();
            let Some(tab) = model.tabs.get_mut(idx) else {
                return;
            };
            tab.progressive_open_gen = progressive_open_gen;
            tab.payload.editor.entity_id()
        };
        let entity = cx.entity();

        // 异步**有界**通道（容量 4）：消费端 `next()` 空时让出调度，生产端 `send()`
        // 满时也 `await` 让出（背压）——既不物化整篇 String，也不让通道囤积整篇
        // （测试的协作式调度器下，blocking recv 会卡死，故绝不用 std::sync::mpsc）。
        let (tx, rx) = futures::channel::mpsc::channel::<OpenMsg>(4);
        window
            .spawn(cx, async move |cx| {
                use futures::StreamExt as _;
                // ---- 生产者（后台线程；逐块读盘 → `send().await` 背压外推，见 `read_chunks_async`）----
                let prod_tx = tx.clone();
                let prod_p = p.clone();
                cx.background_executor()
                    .spawn(read_chunks_async(prod_tx, prod_p))
                    .detach();

                // ---- 消费者：首块即位挂载（内容瞬时可见）+ 锁输入；EOF 拿整篇 rope 一次换装。
                // P1：不再逐块追加（主线程逐块 `Rope::insert` 128MB/312万行 debug ~4.5s 冻结）——整篇
                // rope 由生产端在后台建好（`Rope::from_str`），本消费端只做首块挂载 + EOF O(1) 换装。
                let t0_prog = std::time::Instant::now();
                let mut full: Option<ropey::Rope> = None;
                let mut full_hist = editor::buffer::LineWidthHistogram::new();
                let mut full_mx = 0usize;
                let mut full_shape: Option<DocumentShape> = None;
                let mut src_len = 0u64;
                let mut first = true;
                let mut resume_version: Option<u64> = None;
                let mut io_err: Option<std::io::Error> = None;
                let mut aborted = false;
                // 文件名 → 源编码（探测于生产端，EOF 带回，写回选项卡供保存回写）。
                let mut src_enc: Option<&'static encoding_rs::Encoding> = None;
                // WARN-1 节流门：状态字段每块 O(1) 都更新，但 `notify`（→整窗重绘）每
                // 4 条进度才触发一次（gpui 还会按帧合并）——128MB 打开期 ~127 条进度把
                // 重绘从 ~127 次压到 ~32 次，避免无谓帧压力；EOF 换装帧必然 notify，终值不丢。
                let mut progress_gate = 0usize;
                let mut rx = rx;
                'consume: loop {
                    let msg = match rx.next().await {
                        Some(m) => m,
                        None => break 'consume,
                    };
                    match msg {
                        OpenMsg::Err(e) => {
                            io_err = Some(e);
                            break 'consume;
                        }
                        OpenMsg::Progress { lines, chars } => {
                            // P2 状态栏「数字跳动」：O(1) 更新累计行/字（不逐块上屏）。
                            // WARN-1：notify 按 `progress_gate` 节流（每 4 条一跳）。
                            // tab 换成别的文件/已关 → 跳过。
                            let p_prg = p.clone();
                            let do_notify = progress_gate.is_multiple_of(4);
                            progress_gate += 1;
                            let _ = cx.update_window_entity(&entity, move |this, _w, cx| {
                                // 按打开时编辑器实体身份重新定位当前下标（期间可能关闭
                                // 前序 tab / 重排）；目标已关闭/被新打开接管 → 跳过。
                                let Some(cur_idx) = this.tab_index_for_editor_id(target_editor_id)
                                else {
                                    return;
                                };
                                if let Some(tab) = this.model.borrow_mut().tabs.get_mut(cur_idx).filter(|t| {
                                    t.progressive_open_gen == progressive_open_gen
                                        && t.payload.file_path.as_deref() == Some(p_prg.as_path())
                                }) {
                                    tab.payload.line_count = lines;
                                    tab.payload.char_count = chars;
                                }
                                if do_notify {
                                    cx.notify();
                                }
                            });
                            #[cfg(test)]
                            {
                                PROGRESSIVE_OPEN_TICKS
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if do_notify {
                                    PROGRESSIVE_OPEN_NOTIFIES
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                        }
                        OpenMsg::Eof {
                            src_len: s,
                            full: r,
                            hist,
                            max_line_chars,
                            shape,
                            src_encoding,
                        } => {
                            src_len = s;
                            full = Some(r);
                            full_hist = hist;
                            full_mx = max_line_chars;
                            full_shape = Some(shape);
                            src_enc = src_encoding; // 源编码写回选项卡（保存按此回写）
                            break 'consume;
                        }
                        OpenMsg::Chunk(prep) => {
                            if first {
                                let p_ch = p.clone();
                                let r = cx.update_window_entity(
                                    &entity,
                                    move |this, window, cx| {
                                        // 按打开身份解析当前 idx；已关闭/被新打开接管 → Stale。
                                        let Some(cur_idx) = this.tab_index_for_editor_id(target_editor_id)
                                            .filter(|&i| {
                                                this.model.borrow().tabs.get(i).is_some_and(|t| {
                                                    t.progressive_open_gen == progressive_open_gen
                                                })
                                            })
                                        else {
                                            return ChunkApply::Stale;
                                        };
                                        this.apply_open_chunk(
                                            cur_idx,
                                            &p_ch,
                                            prep,
                                            true,
                                            window,
                                            cx,
                                        )
                                    },
                                );
                                match r {
                                    Ok(ChunkApply::Mounted(v)) => {
                                        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                                            eprintln!(
                                                "[MD_OPEN_DEBUG] 首块已挂载（内容可显示）@ {:.1} ms",
                                                t0_prog.elapsed().as_secs_f64() * 1000.0
                                            );
                                        }
                                        #[cfg(test)]
                                        {
                                            PROGRESSIVE_OPEN_CHUNKS
                                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                            PROGRESSIVE_OPEN_NOTIFIES
                                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        }
                                        resume_version = Some(v);
                                        first = false;
                                    }
                                    Ok(ChunkApply::Stale) => {
                                        aborted = true;
                                        break 'consume;
                                    }
                                    Ok(ChunkApply::Appended) | Err(_) => {}
                                }
                            }
                            // 防御：P1 起不再有后续块；有则忽略（整篇在后台，EOF 一次换装）。
                        }
                    }
                }

                // ---- 收尾（主线程任务上下文）----
                if let Some(e) = io_err {
                    let p_err = p.clone();
                    let _ = cx.update_window_entity(&entity, move |this, window, cx| {
                        this.report_progressive_open_failure(
                            &p_err,
                            &e,
                            target_editor_id,
                            progressive_open_gen,
                            live_open_gen,
                            window,
                            cx,
                        )
                    });
                    return;
                }
                if aborted {
                    return; // 目标选项卡已不存在/被换成别的文件 → 放弃后续收尾
                }
                if first {
                    // 从未挂过首块（如空文件走漏进来的兜底）：挂一个空文档，
                    // 使编辑器可正常显示/保存。
                    let p_emp = p.clone();
                    let _ = cx.update_window_entity(&entity, move |this, window, cx| {
                        let Some(cur_idx) = this.tab_index_for_editor_id(target_editor_id)
                            .filter(|&i| {
                                this.model.borrow().tabs.get(i).is_some_and(|t| {
                                    t.progressive_open_gen == progressive_open_gen
                                })
                            })
                        else {
                            return;
                        };
                        let prep = prepare_text(String::new());
                        this.load_file_text(cur_idx, &p_emp, prep, window, cx, true);
                    });
                }
                // A4：MD 后台预建右栏 WyEditor 预览的整篇 `Doc::open`（快照 rope O(1)
                // 克隆）——**不再 scan_blocks 喂 MarkdownPreview**（MD 已走统一组件，
                // 省第二次扫块 + 一份 BlockIndex/源副本；本份 Doc 即预览唯一解析态）。
                // Step2：若「打开即提前整篇解析」已在途/已装（Pending/Done）→ 收尾让位
                // 它 install（本处不再快照编辑区 rope、不再重复整篇 Doc::open，避免双装）。
                // Failed / 未启动（空文件等）→ 走既有 EOF 整篇装配兜底。
                let early_live = is_md
                    && cx
                        .update_window_entity(&entity, |this, _w, _cx| {
                            let Some(cur_idx) = this.tab_index_for_editor_id(target_editor_id)
                            else {
                                return false;
                            };
                            this.model
                                .borrow()
                                .tabs
                                .get(cur_idx)
                                .filter(|t| t.progressive_open_gen == progressive_open_gen)
                                .is_some_and(|t| {
                                    matches!(
                                        t.payload.md_wy_install.early,
                                        Some(MdWyEarly::Pending { .. }) | Some(MdWyEarly::Done)
                                    )
                                })
                        })
                        .unwrap_or(false);
                let md_wy_open = if early_live {
                    None
                } else if is_md {
                    // P1：整篇 rope 由生产端在后台建好（`full`），直接快照它（O(1) COW），
                    // 不再快照编辑区的首块部分 rope。
                    let snap = full.clone();
                    let Some(snap) = snap else { return };
                    let t_wy = std::time::Instant::now();
                    let wy_open = cx
                        .background_executor()
                        .spawn(async move {
                            let wy = markdown_wysiwyg::WyEditor::open_from_rope(snap);
                            if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                                eprintln!(
                                    "[MD_OPEN_DEBUG] 后台 右栏WyEditor(Doc::open) 合计: {} ms",
                                    t_wy.elapsed().as_millis()
                                );
                            }
                            wy
                        })
                        .await;
                    Some(wy_open)
                } else {
                    None
                };
                // 最终：整篇换装（O(1)）+ 预览装配 + 恢复「已打开」状态。
                let hist_lines = full_hist.values().sum::<usize>();
                let p_fin = p.clone();
                let _ = cx.update_window_entity(&entity, move |this, window, cx| {
                    // 按打开身份重新定位当前 idx；已关闭/被新打开接管 → 陈旧回调整段丢弃。
                    let Some(cur_idx) = this.tab_index_for_editor_id(target_editor_id)
                        .filter(|&i| {
                            this.model.borrow().tabs.get(i).is_some_and(|t| {
                                t.progressive_open_gen == progressive_open_gen
                            })
                        })
                    else {
                        return;
                    };
                    // 源编码写回选项卡（保存 `write_to_path` 按此编码回写）。
                    if let Some(tab) = this.model.borrow_mut().tabs.get_mut(cur_idx).filter(|t| {
                        t.payload.file_path.as_deref() == Some(p_fin.as_path())
                    }) {
                        tab.payload.source_encoding = src_enc;
                    }
                    this.finish_file_text(
                        cur_idx,
                        &p_fin,
                        full.take(),
                        full_mx,
                        full_hist,
                        full_shape.take(),
                        md_wy_open,
                        resume_version,
                        progressive_open_gen,
                        live_open_gen,
                        window,
                        cx,
                    );
                    // 大 md 的默认 WYSIWYG 不再在 EOF 收尾按 `idx==active_tab` 才 enter：
                    // 打开动作起点已建 pending live2 空壳，后台完成后按 live2 实体/代次装在
                    // 对应 tab（含非 active tab），切回即 WYSIWYG 且不抢其它 tab 焦点。
                    // 最终状态：内容就绪，恢复「已打开」（含大文档关闭软换行的提示）。
                    // 先提纯 owned line_count 再写——避免 `if let` 掮获的共享 Ref
                    // 存活整个块、块内 `borrow_mut()` 运行期双借 panic。
                    let opened_line_count = {
                        let m = this.model.borrow();
                        m.tabs
                            .get(cur_idx)
                            .filter(|t| {
                                t.progressive_open_gen == progressive_open_gen
                                    && t.payload.file_path.as_deref() == Some(p_fin.as_path())
                            })
                            .map(|t| t.payload.line_count)
                    };
                    if let Some(line_count) = opened_line_count {
                        let mut m = this.model.borrow_mut();
                        m.status = SharedString::from(if is_md && line_count > EDITOR_WRAP_MAX_LINES {
                            format!(
                                "已打开：{} · 大文档编辑区已关闭软换行（Ctrl+W 可开，预览保持换行）",
                                p_fin.display()
                            )
                        } else {
                            format!("已打开：{}", p_fin.display())
                        });
                        m.status_ok = true;
                    }
                    // 折叠候选 / 括号标尺：整篇换装后**后台**重扫一次（打开全程不再每块
                    // 整篇重扫 → 打开 160k 行文档从 ~2s UI 卡顿降到毫秒级装配）。
                    let mut model = this.model.borrow_mut();
                    if let Some(tab) = model.tabs.get_mut(cur_idx).filter(|t| {
                        t.progressive_open_gen == progressive_open_gen
                            && t.payload.file_path.as_deref() == Some(p_fin.as_path())
                    }) {
                        tab.payload.editor.update(cx, |ed, cx| {
                            ed.refresh_fold_brackets(cx);
                        });
                    }
                    #[cfg(test)]
                    PROGRESSIVE_OPEN_NOTIFIES
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    cx.notify(); // 换装 + 解锁同帧重绘
                });
                if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                    eprintln!(
                        "[MD_OPEN_DEBUG] 分块渐进装配完成：{} 原始字节 / 累计 {} 行统计",
                        src_len, hist_lines
                    );
                }
            })
            .detach();
    }

    /// 把后台读到的第 `first` 块（首块）挂上 / 后续块防御忽略。
    ///
    /// - 首块：走 [`Self::load_file_text`](defer=true) 快速挂载（`open_fast_count` +1、
    ///   编辑区即出内容），并设 `loading_lock`（长文档
    ///   整篇仍在后台装配：挂载期锁输入 + 透明拦截，避免「打开期间编辑」与换装竞态）；
    ///   返回打开瞬间的编辑版本号作为收尾的「未编辑」守卫；
    /// - P1 起生产端**只发首块**（整篇在后台一次建好、EOF 换装）——非首块分支仅留防御：
    ///   万一收到额外块直接忽略，**绝不在主线程逐块 `Rope::insert`**（实测 128MB/312万行
    ///   debug 每 1MB ~35ms → 4.5s 冻结）。
    fn apply_open_chunk(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        prep: PreparedText,
        first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ChunkApply {
        if first {
            // 复用既有选项卡重开文件：file_path 此刻仍是旧文件，不拦截（首块即替换内容）。
            // 首块 PreparedText（Rope / 行数 / 字符数 / 行宽统计 / 文档形状）由生产端在
            // 后台建好 → 此处 O(1) 所有权移交，无 UI 重扫。
            self.load_file_text(idx, p, prep, window, cx, true);
            // Step2/3：md 大文档「打开即」后台整篇解析（与后续分块追加并行，不再等 EOF
            // 才开跑 Doc::open）——先**首块 prefix 首装**（编辑区 rope O(1) COW 快照 →
            // 后台 `open_from_rope` + install，首屏立刻真内容），再整篇续读/续解析；整篇
            // 就绪后带守卫换入全文。EOF 收尾（`finish_file_text`）据此跳过重复 install。
            if Self::is_markdown_path(p) {
                let prefix = self.model.borrow().tabs[idx]
                    .payload
                    .editor
                    .read(cx)
                    .rope()
                    .clone();
                let full_seq = self.md_wy_spawn_early_install(idx, p.to_path_buf(), cx);
                self.md_wy_spawn_prefix_install(idx, prefix, full_seq, cx);
            }
            // 首块后内容已可见，但整篇仍在读盘 → 保持「正在打开」；锁输入防编辑竞态。
            // 先收窄取 mounted（loading_lock + 版本）再写状态——`tab` 是对 model 的
            // 可变派生引用，与 `model.status` 同 guard 内互排斥（E0499），故两段分开。
            let mounted = {
                let mut model = self.model.borrow_mut();
                model
                    .tabs
                    .get_mut(idx)
                    .map(|tab| ChunkApply::Mounted(tab.payload.edit_version))
            };
            if matches!(mounted, Some(ChunkApply::Mounted(_))) {
                self.set_tab_loading_lock(idx, true, cx);
            }
            return match mounted {
                Some(applied) => {
                    self.model.borrow_mut().status =
                        SharedString::from(format!("正在打开大文档：{}…", p.display()));
                    self.model.borrow_mut().status_ok = true;
                    applied
                }
                None => ChunkApply::Stale,
            };
        }
        let mut model = self.model.borrow_mut();
        let Some(tab) = model.tabs.get_mut(idx) else {
            return ChunkApply::Stale;
        };
        if tab.payload.file_path.as_deref() != Some(p) {
            return ChunkApply::Stale; // 该下标已被换成其它文件
        }
        // P1 防御：不应再有后续块；有则忽略（整篇在后台，EOF 一次换装）。
        ChunkApply::Appended
    }

    /// 把 EPUB 解析结果载入指定选项卡：纯展示（只读预览），编辑区置空。
    /// `#[doc(hidden)] pub`：装配回归测试（`tests/pdf.rs`）直接驱动（§8.6 外提清单）。
    #[doc(hidden)]
    pub fn load_epub(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        doc: epub::EpubDocument,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().search_scan = None; // 同一选项卡内容被替换 → 搜索缓存失效
        let text = doc.markdown;
        let lines = text.lines().count().max(1);
        let chars = text.chars().count();
        // P4-1/P4-2：EPUB 迁 WyEditor 只读宿主（无回退后端，`MarkdownPreview` 已删）。
        // 只读（禁编辑）、标题居中（set_epub）、`epubimg://` 内存图（set_memory_images）、
        // 注记浮卡/引文跳转正文（set_notes）。在 `tab` 可变借用之前调用（需 `&mut self`）。
        self.ensure_epub_wy(idx, _window, cx, &text, &doc.images, &doc.notes);
        // 公共字段统一重置（编辑区置空 + markdown 语言 + 文件路径/正文/计数 + 预览全屏只读）。
        if !self.reset_common_tab_fields(idx, p, SharedString::from(text), lines, chars, cx) {
            return;
        }
        let mut model = self.model.borrow_mut();
        let Some(tab) = model.tabs.get_mut(idx) else {
            return;
        };
        // P4-1：EPUB 内存图随选项卡持有（供 WyEditor 只读宿主注入；随选项卡搬迁）。
        tab.payload.epub_images = doc.images.clone();
        // P4-2：EPUB 注记正文表随选项卡持有（`ensure_epub_wy` → `WyEditor::set_notes`）。
        tab.payload.epub_notes = doc.notes.clone();
        drop(model);
        // 阅读进度恢复：EPUB 直接 `md_wy.set_scroll_target`（WY 自钉循环，无需 window）。
        self.apply_reading_progress(idx, _window, cx);
        let mut model = self.model.borrow_mut();
        let author = if doc.author.is_empty() {
            String::new()
        } else {
            format!("（{}）", doc.author)
        };
        model.status = SharedString::from(format!(
            "已打开 EPUB：{}{} · {} 章",
            doc.title, author, doc.chapter_count
        ));
        model.status_ok = true;
        cx.notify();
    }
    /// 把一个新建媒体阅读器（PDF / 图片 / 视频）载入指定选项卡：编辑区置空、全屏
    /// 只读预览。三项的**公共装配**（搜索缓存失效 / 画布底色 / 编辑区清空 + markdown
    /// 语言 / 文件路径与计数 / 预览全屏只读 / 状态与通知）统一在此，差异（查看器实体
    /// 创建 + PDF 订阅重绘 / 视频焦点 / 状态文案）按 `kind` 分支。解析/解码各由查看器
    /// 自己在后台完成，窗口不阻塞。`#[doc(hidden)] pub`：装配回归测试（`tests/pdf.rs`）
    /// 直接驱动（§8.6 外提清单）。
    #[doc(hidden)]
    pub fn load_media(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        kind: MediaKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().search_scan = None; // 同一选项卡内容被替换 → 搜索缓存失效
        if matches!(kind, MediaKind::Pdf) {
            self.model.borrow_mut().pdf_search = None; // 新 PDF 阅读器 → 需重新推送查询
        }
        // 阅读画布用灰色系（非白面板），让阅读器与画布形成分隔（PDF / 图片 / 视频同源）
        let canvas_bg = self.window_bg(cx);
        // 公共字段统一重置（编辑区置空 + markdown 语言 + 文件路径/计数 + 预览全屏只读）。
        // 选项卡不存在 → 早退（与旧逐条 load_* 一致：不创建查看器实体）。
        if !self.reset_common_tab_fields(idx, p, SharedString::default(), 0, 0, cx) {
            return;
        }
        if kind == MediaKind::Pdf {
            // PdfViewer：自包含阅读器（异步读文件+解析+页级按需栅格化，不解析为 Markdown）
            let viewer = cx.new(|cx| pdf::PdfViewer::new(p.to_path_buf(), cx));
            // 画布底色按当前 pdf_bg 偏好：默认 → 跟随主题；显式预设/自定义 → 打开即冻结。
            self.apply_pdf_background(&viewer, cx);
            // 订阅阅读器 notify：检索结果/加载进度到达 → 重绘 app（侧边栏 PDF 命中计数/
            // 页列表更新）。订阅收进**选项卡**（`_pdf_sub`）而非全局单槽：多 PDF 并存各自
            // 独立、不被后打开者覆盖（旧 `_pdf_observe` 单槽即此缺陷）。单一写点
            // `subscribe_pdf`（新建/跨窗口移交共用）。
            self.subscribe_pdf(idx, &viewer, cx);
            {
                let mut model = self.model.borrow_mut();
                let tab = model.tabs.get_mut(idx).expect("PDF 选项卡应已在场");
                tab.payload.reader = MediaReader::Pdf(viewer);
            }
            // 阅读进度恢复：把恢复锚写入 viewer（`apply_loaded` 装配后按恢复档 zoom 消费）。
            self.apply_reading_progress(idx, _window, cx);
        } else {
            let mut model = self.model.borrow_mut();
            let Some(tab) = model.tabs.get_mut(idx) else {
                return;
            };
            match kind {
                MediaKind::Image => {
                    // ImageViewer：自包含图片查看器（后台解码 + 同文件夹切换 + Ctrl+滚轮缩放）
                    let viewer = cx.new(|cx| image_viewer::ImageViewer::new(p.to_path_buf(), cx));
                    viewer.update(cx, |view, _| view.set_background(canvas_bg));
                    tab.payload.reader = MediaReader::Image(viewer);
                }
                #[cfg(feature = "video")]
                MediaKind::Video => {
                    // VideoViewer：自包含视频播放器（后台解码 + 帧钟 + 控制）
                    let viewer = cx.new(|cx| video::VideoViewer::new(p.to_path_buf(), cx));
                    viewer.update(cx, |view, _| view.set_background(canvas_bg));
                    // 焦点落到查看器：Space/←/→/滚轮等控制键直达（按键监听挂在查看器焦点句柄上）
                    let fh = viewer.read(cx).focus_handle();
                    _window.focus(&fh, cx);
                    tab.payload.reader = MediaReader::Video(viewer);
                }
                _ => unreachable!(),
            }
        }
        self.model.borrow_mut().status = match kind {
            MediaKind::Pdf => SharedString::from(format!("已打开 PDF：{}（解析中…）", p.display())),
            MediaKind::Image => SharedString::from(format!("已打开图片：{}", p.display())),
            #[cfg(feature = "video")]
            MediaKind::Video => SharedString::from(format!("已打开视频：{}", p.display())),
        };
        self.model.borrow_mut().status_ok = true;
        cx.notify();
    }

    /// 把「只读阅读」选项卡的公共字段统一重置：编辑区置空并切到 markdown 语言、
    /// 文件路径、内容/计数镜像、光标、脏标记与「全屏只读预览」标志（PDF / 图片 /
    /// 视频 / EPUB 共用；媒体走空内容与零计数，EPUB 走真实正文与计数）。
    /// 返回值 = 选项卡是否仍存在（不存在则未做任何写入，调用方应早退）。
    fn reset_common_tab_fields(
        &mut self,
        idx: usize,
        p: &std::path::Path,
        content: SharedString,
        line_count: usize,
        char_count: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut model = self.model.borrow_mut();
        let Some(tab) = model.tabs.get_mut(idx) else {
            return false;
        };
        // 替换为只读阅读器：清大 md 默认 live pending（推进代次使迟到回调作废）并退出
        // live 态（只读预览由全屏阅读器/预览渲染，不保留左面板 live2）。
        tab.cancel_live_open_pending();
        tab.progressive_open_gen = shell_core::next_live_open_gen();
        tab.live_focus_restore = false;
        tab.live_edit = false;
        tab.live2 = None;
        tab._live2_sub = None;
        tab.live2_dirty = false;
        // 旧阅读进度恢复目标全部清位（随后 apply 按新文件重设）。
        tab.payload.reading_restore = None;
        tab.payload.md_restore_pending = None;
        tab.payload.live2_restore = None;
        // 编辑区置为提示文本（只读阅读，不参与文本编辑）
        tab.payload.editor.update(cx, |ed, _cx| {
            ed.set_text("");
            ed.set_language(Some("markdown"));
        });
        tab.payload.file_path = Some(p.to_path_buf());
        tab.payload.content = content;
        tab.payload.line_count = line_count;
        tab.payload.char_count = char_count;
        tab.payload.cursor_row = 0;
        tab.payload.cursor_col = 0;
        tab.payload.dirty = false;
        tab.payload.preview_on = true;
        tab.payload.preview_fullscreen = true;
        // 正文只存在于查看器/预览，编辑区为空 → 预览锁定，toggle 不翻转也不显示空编辑区
        tab.payload.readonly_preview = true;
        drop(model);
        // 若该 tab 复用自渐进加载中的槽位：清旧加载锁并保持只读预览（helper 按
        // readonly_preview 维持 CodeEditor readonly=true）。
        self.set_tab_loading_lock(idx, false, cx);
        // 媒体/EPUB 文件路径就位（make_tab 时机为未命名）→ 立即持久化记成 File 型。
        self.schedule_session_flush(cx, true);
        true
    }

    /// 打开 PDF：立即建标签页并创建自包含的 PdfViewer（在后台加载解析），
    /// 窗口保持响应；解析完成/失败由阅读器内部呈现。
    fn open_pdf_async(
        &mut self,
        idx: usize,
        p: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().status =
            SharedString::from(format!("正在打开 PDF：{}…", p.display()));
        self.model.borrow_mut().status_ok = true;
        self.load_media(idx, &p, MediaKind::Pdf, window, cx);
    }

    /// EPUB 后台解析（对齐 `open_pdf_async`，避免大书/恶意书主线程同步阻塞卡首帧）：
    /// 先建选项卡 + 状态「正在解析 EPUB…」立即返回；`background_executor`（阻塞线程池）
    /// 按 [`epub::EpubLimits::default`] 安全上限后台解析（zip 炸弹/图片数/总量均在后台
    /// 被钳）；完成后 `update_window_entity` 回主线程 `load_epub` 装载；失败 → 状态报错 +
    /// 移除占位卡（解析失败不该留空白卡）。
    fn open_epub_async(
        &mut self,
        idx: usize,
        p: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.borrow_mut().status =
            SharedString::from(format!("正在解析 EPUB：{}…", p.display()));
        self.model.borrow_mut().status_ok = true;
        // 发起时捕获占位 tab 的编辑器实体身份：后台解析完成/失败前用户可能关闭占位、
        // 拖拽重排或新建未命名 tab——返回后必须按身份重新定位原占位 tab，绝不按旧 idx
        // 覆盖/删除别的 tab。占位 tab 不存在（异常调用）→ 不启动后台解析。
        let Some(tab_id) = self
            .model
            .borrow()
            .tabs
            .get(idx)
            .map(|t| t.payload.editor.entity_id())
        else {
            return;
        };
        let entity = cx.entity();
        // 后台解析线程与主线程落地各持一份路径克隆（互不 move 同一 PathBuf）。
        let bg_path = p.clone();
        let win_path = p.clone();
        let bg = cx
            .background_executor()
            .spawn(async move { epub::parse_epub_file(&bg_path) });
        window
            .spawn(cx, async move |cx| {
                let p = win_path;
                let doc = match bg.await {
                    Ok(doc) => doc,
                    Err(e) => {
                        let _ = cx.update_window_entity(&entity, move |this, window, cx| {
                            #[cfg(test)]
                            EPUB_ASYNC_RESOLVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            this.model.borrow_mut().status =
                                SharedString::from(format!("打开失败：{e}"));
                            this.model.borrow_mut().status_ok = false;
                            // 解析失败：按发起时实体身份重新定位占位卡；仍在且仍是本次打开
                            // 的占位卡（未被关闭/重排成别的实体/替换成别的文件）→ 移除；
                            // 占位已关、新 tab 顶替旧下标 → 静默 no-op（不删别人的 tab）。
                            if let Some(cur_idx) = this.tab_index_for_editor_id(tab_id) {
                                let still_placeholder =
                                    this.model.borrow().tabs.get(cur_idx).is_some_and(|t| {
                                        t.payload.file_path.is_none()
                                            || t.payload.file_path.as_deref() == Some(p.as_path())
                                    });
                                if still_placeholder {
                                    this.remove_tab(cur_idx, window, cx);
                                }
                            }
                            cx.notify();
                        });
                        return;
                    }
                };
                let _ = cx.update_window_entity(&entity, move |this, window, cx| {
                    #[cfg(test)]
                    EPUB_ASYNC_RESOLVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    // 目标占位卡仍在（我们 make_tab 的、未换文件）→ 按身份重定位后的当前
                    // 下标装载（期间重排也能落到原占位 tab）；已被关闭/替换 → 丢弃结果，
                    // 绝不覆盖同下标的其它 tab。
                    let Some(cur_idx) = this.tab_index_for_editor_id(tab_id) else {
                        return;
                    };
                    let alive = this.model.borrow().tabs.get(cur_idx).is_some_and(|t| {
                        t.payload.file_path.is_none()
                            || t.payload.file_path.as_deref() == Some(p.as_path())
                    });
                    if alive {
                        this.load_epub(cur_idx, &p, doc, window, cx);
                    }
                });
            })
            .detach();
    }

    /// 打开文件行：已打开 → 激活既有选项卡（**不新建**）；未打开 → 复用 `open_file`
    /// 完整打开语义（内部已分流 PDF / EPUB / 图 / 视频 / 文本）。
    /// （文件树域 crate 经 `SidebarHost::sidebar_open_path_or_activate` 反调本方法，
    /// 宿主打开能力不收进域。）
    pub(crate) fn open_path_or_activate(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idx = self
            .model
            .borrow()
            .tabs
            .iter()
            .position(|t| t.payload.file_path.as_deref() == Some(path));
        if let Some(idx) = idx {
            self.activate_tab(idx, window, cx);
        } else {
            self.open_file(&path.to_string_lossy(), window, cx);
        }
    }

    /// 打开文件的中心入口：sidebar/files、palette、recent_panel、file_dialog、init CLI
    /// 首参、会话恢复等**全部既有调用点仍调本函数**。本函数只做「媒体窗口重定向」包装——
    /// 对音频/视频且 `media_new_window` 开启时，按纯决策分流（新窗口 / 复用媒体窗口 /
    /// 当前窗口，见 [`crate::app::media_window`]）；否则原样在当前窗口打开。
    /// 主体逻辑在 [`Self::open_file_here`]（永不重定向，供新窗口 / 复用目标直调）。
    #[doc(hidden)]
    pub fn open_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.maybe_redirect_media_open(path, window, cx) {
            // 媒体重定向成功（已交给新开/复用媒体窗口）：由**发起窗口**记录最近。
            // 对齐 host_impl.rs 跨窗语义——媒体窗口模型写盘不广播回主窗口内存，本会话内
            // 主窗口「最近打开」读自身 model，故在发起窗入口即记录，保证本会话主窗口
            // 立即可见。媒体窗口自身打开动作另在媒体窗模型记一次（push_recent 去重，无害）。
            // 音频/视频统一：媒体窗口开的都算「打开过」。
            self.record_recent_file(&PathBuf::from(path.trim()));
            return;
        }
        self.open_file_here(path, window, cx);
    }

    /// 打开文件**本体**（由 [`Self::open_file`] 调用；新窗口/复用媒体窗口也直调本函数，
    /// **永不重定向**——媒体重定向只发生在 `open_file` 那一个入口，防循环）。新建一个
    /// 文件选项卡并在其中载入文件内容，随后把焦点移到新选项卡的编辑区。
    ///
    /// 先确认内容可读/可解析再创建选项卡：读取失败时只给出错误提示，
    /// 不再生成一个内容空白的标签页。
    /// `pub(super)`：媒体窗口重定向（`app::media_window`，同级模块）跨窗口直调本函数。
    pub(super) fn open_file_here(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = PathBuf::from(path.trim());
        // 音频文件：整窗切到音乐模式播放（不进文本/媒体选项卡路由）。此拦截在 EPUB/PDF/
        // 图片/视频/文本分类**之前**——覆盖文件树双击、打开对话框、拖放、会话恢复、
        // 最近打开等全部进 open_file 的中心入口（clap 一下）。路由判定在
        // `shell_media::music::is_audio_path`（域 crate）。
        if shell_media::music::is_audio_path(&p) {
            self.open_music_path(p.clone(), window, cx);
            // 「发起即记录」口径：open_music_path 无成败返回，与 epub/pdf/image 分支的
            // 「异步打开即记录」对称。覆盖 media_new_window=false（音乐在当前窗口打开）
            // 与任何直调 open_file_here 的路径；media_new_window=true 时由 open_file
            // 的重定向分支记录（两分支正交不叠，push_recent 去重）。
            self.record_recent_file(&p);
            return;
        }
        // EPUB：先建选项卡 + 立即返回，解析放后台线程（对比 PDF 同款），避免大书卡首帧。
        if Self::is_epub_path(&p) {
            let idx = self.make_tab(window, cx);
            self.open_epub_async(idx, p.clone(), window, cx);
            let focus = self.tab_focus_handle(idx, cx);
            window.focus(&focus, cx);
            self.record_recent_file(&p);
            return;
        }
        if Self::is_pdf_path(&p) {
            // 先建标签页、立即返回：解析放到后台，避免拖窗卡顿
            let idx = self.make_tab(window, cx);
            self.open_pdf_async(idx, p.clone(), window, cx);
            let focus = self.tab_focus_handle(idx, cx);
            window.focus(&focus, cx);
            self.record_recent_file(&p);
            return;
        }
        if Self::is_image_path(&p) {
            // 先建标签页、立即返回：解码放到后台（ImageViewer 自包含）
            let idx = self.make_tab(window, cx);
            self.load_media(idx, &p, MediaKind::Image, window, cx);
            let focus = self.focus_handle(cx);
            window.focus(&focus, cx);
            self.record_recent_file(&p);
            return;
        }
        #[cfg(feature = "video")]
        if Self::is_video_path(&p) {
            // 先建标签页、立即返回：解码放到后台（VideoViewer 自包含）
            let idx = self.make_tab(window, cx);
            self.load_media(idx, &p, MediaKind::Video, window, cx);
            let focus = self.focus_handle(cx);
            window.focus(&focus, cx);
            self.record_recent_file(&p);
            return;
        }
        // 文本：大文件（按字节阈值判断，无需读盘）→ **后台打开**——先建标签页 +
        // “正在打开…”状态立即返回，分块读盘→归一化→按块统计→逐块装配 全在后台线程，
        // UI 每块只做 O(块大小) 追加。拖入瞬间不再卡死 UI，首屏几十 KB 即出内容。
        if is_large_path(&p) {
            let idx = self.make_tab(window, cx);
            self.spawn_progressive_open(idx, p.clone(), window, cx);
            let focus = self.tab_focus_handle(idx, cx);
            window.focus(&focus, cx);
            // 大文件分支「建 tab 即成功」也记录（读取失败由 `report_open_failure` 呈现）。
            self.record_recent_file(&p);
            return;
        }
        // 小文档：同步打开（读成功再建 tab；小而快，保持既有行为）。
        // 编码感知：BOM 优先 → 合法 UTF-8 → GB18030（见 `text_open::encoding`）；解码/检测
        // 失败走既有 `report_open_failure`（不建坏 tab）。
        let t_read = std::time::Instant::now();
        let (decoded, src_enc) = match std::fs::read(&p) {
            Ok(bytes) => match text_open::decode_bytes(&bytes) {
                Ok(v) => v,
                Err(e) => {
                    self.report_open_failure(&p, &e, window, cx);
                    return;
                }
            },
            Err(e) => {
                self.report_open_failure(&p, &e, window, cx);
                return;
            }
        };
        let text = shell_scan::normalize_newlines(&decoded);
        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
            eprintln!(
                "[MD_OPEN_DEBUG] 读文件+归一化: {} ms ({} B)",
                t_read.elapsed().as_millis(),
                text.len()
            );
        }
        let t_mk = std::time::Instant::now();
        let idx = self.make_tab(window, cx);
        // 源编码写回选项卡（保存 `write_to_path` 按此编码回写；None=纯 UTF-8）。
        let mut model = self.model.borrow_mut();
        if let Some(tab) = model.tabs.get_mut(idx) {
            tab.payload.source_encoding = src_enc;
        }
        drop(model);
        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
            eprintln!(
                "[MD_OPEN_DEBUG] make_tab: {} ms",
                t_mk.elapsed().as_millis()
            );
        }
        let t_load = std::time::Instant::now();
        let prep = prepare_text(text);
        self.load_file_text(idx, &p, prep, window, cx, false);
        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
            eprintln!(
                "[MD_OPEN_DEBUG] load_file_text: {} ms",
                t_load.elapsed().as_millis()
            );
        }
        // 小文档同步打开成功 → 记录最近（读盘失败已早退，不记录）。
        self.record_recent_file(&p);
        if let Some(_tab) = self.model.borrow().tabs.get(idx) {
            let t_focus = std::time::Instant::now();
            let focus = self.tab_focus_handle(idx, cx);
            window.focus(&focus, cx);
            if std::env::var_os("MD_OPEN_DEBUG").is_some() {
                eprintln!(
                    "[MD_OPEN_DEBUG] focus 编辑器: {} ms",
                    t_focus.elapsed().as_millis()
                );
            }
        }
        // md 打开默认进入 WYSIWYG（所见即所得）：小文档同步路径在此进入（与 toggle 同一
        // 真源 `shell_preview::live::enter_live`，经 [`Self::enter_live_for_tab`]）。置于
        // 源码编辑区 focus 之后：`enter_live` 内部会把焦点转到 WYSIWYG 活区（打开即可直接
        // 编辑）。防御 `live2.is_none()` 防重复进入；大文档异步路径在
        // `spawn_progressive_open` 起点建立 pending live2 空壳（首帧即全宽 WYSIWYG），
        // 全文就绪后最终安装（见该处注释）。
        if Self::is_markdown_path(&p)
            && self
                .model
                .borrow()
                .tabs
                .get(idx)
                .is_some_and(|t| t.live2.is_none())
        {
            self.enter_live_for_tab(idx, window, cx);
        }
    }

    /// 外部拖入文件（整窗 / 编辑区 / 预览区共用）：逐个打开，目录跳过。
    pub(super) fn open_dropped_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths.paths() {
            if path.is_file() {
                self.open_file(&path.to_string_lossy(), window, cx);
            }
        }
    }

    pub(super) fn open_dialog(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        // 入口计数：空态「打开文件…」按钮 / 文件菜单 / Ctrl+O 都经此，测试据此断言
        // 空态按钮确实触发 open（`open_dialog_calls`）。
        self.open_dialog_calls = self.open_dialog_calls.wrapping_add(1);
        // 测试构建不真的弹出原生对话框（无头顶窗口，会弹出真实文件选择框干扰/挂起
        // 测试进程）；空态按钮的「触发 open」由上面的计数断言即可。
        #[cfg(not(test))]
        {
            let entity = _cx.entity();
            _window
                .spawn(_cx, async move |cx| {
                    let Some(file) = rfd::AsyncFileDialog::new()
                        .set_title("打开文件")
                        .pick_file()
                        .await
                    else {
                        return;
                    };
                    let path = file.path().to_string_lossy().into_owned();
                    let _ = cx.update_window_entity(&entity, |this, window, cx| {
                        this.open_file(&path, window, cx);
                    });
                })
                .detach();
        }
    }

    /// 打开文件夹对话框（rfd `pick_folder`；同 [`Self::open_dialog`] 异步姿势）。
    /// 取消 → 无操作。测试构建不真弹原生选择框（`#[cfg(not(test))]` 包裹）。
    pub(super) fn open_folder_dialog(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        #[cfg(not(test))]
        {
            let entity = _cx.entity();
            _window
                .spawn(_cx, async move |cx| {
                    let Some(folder) = rfd::AsyncFileDialog::new()
                        .set_title("打开文件夹")
                        .pick_folder()
                        .await
                    else {
                        return; // 取消：无操作
                    };
                    let path = folder.path().to_path_buf();
                    let _ = cx.update_window_entity(&entity, |this, window, cx| {
                        this.open_folder_path(path, window, cx);
                    });
                })
                .detach();
        }
    }

    /// 换根/删根统一取消（C2）：取消在途文件夹扫描（清 in-flight + 推进代际）并清旧
    /// `folder_search` 结果；取消 quick open 令牌/推进代际，palette 开着则关闭（防
    /// `scanning=true` 永不复位）。换根（open_folder_path/重命名根/导入设置）与删根共用。
    pub(super) fn cancel_scans_for_root_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let mut model = self.model.borrow_mut();
            shell_sidebar::search::cancel_folder_search(&mut model);
            model.folder_search = None;
        }
        self.cancel_quick_open_for_root_change(window, cx);
    }

    /// 把一个文件夹设为文件树根：路径无效 → 清空树（后续写 prefs 同步清掉）；
    /// 有效 → 换根（清整棵树）→ 展开根 → 后台读根直接子项 → 切到「文件」视图 →
    /// 持久化根路径跨重启恢复。
    #[doc(hidden)]
    pub fn open_folder_path(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 换根 / 关文件夹 → 取消在途扫描并清旧结果（下次渲染按新根重扫；根为 None 时
        // 「整个文件夹」范围不可用，走未打开文件夹提示）；palette 开着则关闭。
        self.cancel_scans_for_root_change(window, cx);
        if !path.is_dir() {
            self.sidebar.files.set_root(None);
            self.model.borrow_mut().status =
                SharedString::from(format!("文件夹无效：{}", path.display()));
            self.model.borrow_mut().status_ok = false;
            self.persist_prefs();
            cx.notify();
            return;
        }
        // 换根：set_root 清理 expanded/children/pending（状态失效源①换根）。
        self.sidebar.files.set_root(Some(path.clone()));
        self.sidebar.files.expanded.insert(path.clone());
        self.spawn_file_tree_scan(path.clone(), window, cx);
        self.sidebar.view = sidebar::SidebarView::Files;
        self.sidebar.open = true;
        self.sidebar.panel_open = true;
        self.model.borrow_mut().status =
            SharedString::from(format!("已打开文件夹：{}", path.display()));
        self.model.borrow_mut().status_ok = true;
        // 成功设根：记录最近文件夹（内部已含 persist_prefs —— 同时把 opened_folder
        // 根路径落盘，覆盖原末尾的 `persist_prefs()`；失败/无效路径分支不记录）。
        self.record_recent_folder(&path);
        cx.notify();
    }

    /// 选项卡当前有效文本的内容版本（与 `tab_effective_text` 同口径；见
    /// [`tab_content_version_in`]）。对话框 await 前快照 + 返回后比对。
    pub(super) fn tab_content_version(&self, idx: usize, cx: &App) -> u64 {
        tab_content_version_in(&self.model.borrow(), idx, cx)
    }

    /// 按当前下标构造保存目标快照（实体身份 + 内容版本）；下标越界 → `None`。
    pub(super) fn tab_save_target(&self, idx: usize, cx: &App) -> Option<SaveTarget> {
        let model = self.model.borrow();
        let tab = model.tabs.get(idx)?;
        Some(SaveTarget {
            tab_id: tab.payload.editor.entity_id(),
            version: tab_content_version_in(&model, idx, cx),
        })
    }

    /// 另存为对话框 await 前快照：默认文件名 + 目标身份/内容版本（owned；等待期间不持
    /// `&self`）。返回后经 [`Self::finish_save_tab_as`] 按身份重定位、重读最新有效文本落盘。
    pub(super) fn save_tab_as_target(
        &self,
        idx: usize,
        cx: &App,
    ) -> Option<(String, SaveTarget)> {
        let file_name = self.tab_file_name(idx);
        let target = self.tab_save_target(idx, cx)?;
        Some((file_name, target))
    }

    /// 另存为对话框返回后的落地核心（生产异步回调与测试注入共用）：按 `target` 身份
    /// 重定位并写当前有效文本；仅版本未变才清 dirty。
    pub(super) fn finish_save_tab_as(
        &mut self,
        target: SaveTarget,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> bool {
        self.write_to_path(target, path, cx)
    }

    /// 写盘核心（按 `target` 身份 + 内容版本而非旧下标/旧快照）：
    /// - 按 `target.tab_id` 重新定位当前下标（重排后仍落到原 tab）；tab 已关闭/身份不符
    ///   → 中止，不写任何 tab；
    /// - 重新读取当前有效文本（含等待期间的新编辑）写盘，绝不用旧快照覆盖磁盘；
    /// - 仅当写入文本仍等于当前有效文本且内容版本未变（等待期间未再编辑）时清 dirty；
    ///   期间被编辑 → 保留 dirty（写盘内容仍是最新文本）。
    pub(super) fn write_to_path(
        &mut self,
        target: SaveTarget,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> bool {
        // 按发起时实体身份重新定位（不信任旧下标）：已关闭/替换 → 中止，不写任何 tab。
        let Some(idx) = self.tab_index_for_editor_id(target.tab_id) else {
            return false;
        };
        // 异步另存为对话框返回时 tab 可能已进入加载锁：拒绝把旧快照/prefix 写盘。
        if self.model.borrow().tab_loading_locked(idx) {
            self.model.borrow_mut().status =
                SharedString::from("正在打开大文档，加载完成前无法保存");
            self.model.borrow_mut().status_ok = false;
            cx.notify();
            return false;
        }
        // 重新读取当前有效文本（与保存路径统一口径：live2 读 WyEditor 实时内容）。
        let text = self.model.borrow().tab_effective_text(idx, cx);
        let version_now = self.tab_content_version(idx, cx);
        // 按源编码把缓冲 UTF-8 转回字节写盘（None=纯 UTF-8 现状；GBK/UTF-16 等原编码
        // 回写，含 BOM 还原——文档编码随文档走，「另存为」沿用同一 source_encoding）。
        let enc = self
            .model
            .borrow()
            .tabs
            .get(idx)
            .and_then(|t| t.payload.source_encoding);
        let bytes = text_open::encode_for_save(&text, enc);
        // 原子写（同目录临时文件 + fsync + rename 覆盖，K42/K47）：写中途失败/掉电时
        // 原文件保持完整，绝不留半截损坏文档——会话/设置/PDF 均已收敛至此，用户文档
        // 此前漏走裸 fs::write（审查 shell#1，修复 2026-11-16）。
        match base::util::atomic_write(path, &bytes) {
            Ok(()) => {
                // 写盘完成后再按身份复验一次（防写盘期间任何重入改 tab 集合/顺序）。
                let Some(idx_now) = self.tab_index_for_editor_id(target.tab_id) else {
                    return false;
                };
                // 清 dirty 仅当：发起时版本 == 写前版本 == 写后版本（等待期间未再编辑）
                // 且写入文本仍等于当前有效文本；期间被编辑 → 保留 dirty。
                let version_after = self.tab_content_version(idx_now, cx);
                let current_text = self.model.borrow().tab_effective_text(idx_now, cx);
                let clean_now = target.version == version_now
                    && target.version == version_after
                    && current_text == text;
                let mut model = self.model.borrow_mut();
                if let Some(tab) = model.tabs.get_mut(idx_now) {
                    tab.payload.file_path = Some(path.to_path_buf());
                    if clean_now {
                        tab.payload.dirty = false;
                    }
                }
                drop(model);
                self.model.borrow_mut().status =
                    SharedString::from(format!("已保存：{}", path.display()));
                self.model.borrow_mut().status_ok = true;
                // 未命名 → 有路径（save/save_as 成功落盘）：立即持久化纠正会话为 File 型。
                self.schedule_session_flush(cx, true);
                cx.notify();
                true
            }
            Err(e) => {
                self.model.borrow_mut().status = SharedString::from(format!("保存失败：{e}"));
                self.model.borrow_mut().status_ok = false;
                cx.notify();
                false
            }
        }
    }

    pub(super) fn save_tab(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (file_path, target) = {
            let model = self.model.borrow();
            let Some(tab) = model.tabs.get(idx) else {
                return false;
            };
            // PDF 选项卡（待保存模型）：**绝不允许**走文本 `write_to_path`（编辑区为空，
            // 那会把 PDF 整文件覆写成空文本）。改为触发 `PdfViewer::save`（待存注释合并 +
            // 内存工作副本原子写盘）；无待存 → 视为已保存。
            if let MediaReader::Pdf(pdf) = &tab.payload.reader {
                let dirty = pdf.read(cx).is_dirty();
                if !dirty {
                    drop(model);
                    self.model.borrow_mut().status =
                        SharedString::from("已保存（无未保存修改）");
                    self.model.borrow_mut().status_ok = true;
                    return true;
                }
                // save 异步完成：成功清 dirty + notify（observe 同步 tab dirty 圆点回落；
                // 失败经 last_modify_error → observe toast）。此处不写「保存中」状态
                // （异步完成时刻不再收口 status，避免留下过期的「正在保存…」文案）。
                return pdf.update(cx, |v, cx| v.save(cx));
            }
            // 只读预览（图片/视频/EPUB；`reset_common_tab_fields` 同源置位）无「保存模型」：
            // 视为已保存（仿 PDF 无待存语义），**绝不**走文本 `write_to_path`——编辑区为空，
            // 那会把原始媒体文件原子覆写成 0 字节（P0-A1 数据丢失）。
            if tab.payload.readonly_preview {
                drop(model);
                self.model.borrow_mut().status =
                    SharedString::from("已保存（只读预览无保存模型）");
                self.model.borrow_mut().status_ok = true;
                return true;
            }
            // 渐进读盘未到 EOF：编辑区只有空/首块 prefix，保存会覆写原文件截断全文 → 拒绝。
            if tab.payload.loading_lock {
                drop(model);
                self.model.borrow_mut().status =
                    SharedString::from("正在打开大文档，加载完成前无法保存");
                self.model.borrow_mut().status_ok = false;
                cx.notify();
                return false;
            }
            let target = SaveTarget {
                tab_id: tab.payload.editor.entity_id(),
                version: tab_content_version_in(&model, idx, cx),
            };
            (tab.payload.file_path.clone(), target)
        };
        let Some(p) = file_path else {
            return self.save_tab_as(idx, window, cx);
        };
        // write_to_path 内部重新读取当前有效文本（live2 → WyEditor 实时内容），
        // 并按目标身份/版本校验后清 dirty。
        self.write_to_path(target, &p, cx)
    }

    pub(super) fn save_tab_as(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if idx >= self.model.borrow().tabs.len() {
            return false;
        }
        // 渐进读盘未完成：另存为同样会写出空/prefix 文件 → 拒绝（先于任何对话框/写盘）。
        if self.model.borrow().tab_loading_locked(idx) {
            self.model.borrow_mut().status =
                SharedString::from("正在打开大文档，加载完成前无法另存为");
            self.model.borrow_mut().status_ok = false;
            cx.notify();
            return false;
        }
        // PDF 另存为（待保存模型）：把内存工作副本（含待存注释合并）写到用户选的新路径；
        // 成功后阅读器重指新路径并清 dirty（原文件保持原样）。另存走 PdfViewer::save_as。
        let pdf: Option<gpui::Entity<pdf::PdfViewer>> =
            self.model
                .borrow()
                .tabs
                .get(idx)
                .and_then(|t| match &t.payload.reader {
                    MediaReader::Pdf(p) => Some(p.clone()),
                    _ => None,
                });
        if let Some(pdf) = pdf {
            let base_name = pdf
                .read(cx)
                .path()
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "document".to_string());
            let entity = cx.entity();
            #[cfg(not(test))]
            {
                let pdf2 = pdf.clone();
                window
                    .spawn(cx, async move |cx| {
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_title("另存为 PDF")
                            .set_file_name(format!("{base_name}_另存.pdf"))
                            .save_file()
                            .await
                        else {
                            return;
                        };
                        let out = file.path().to_path_buf();
                        let _ = cx.update_window_entity(&entity, |this, _w, cx| {
                            let p = pdf2.clone();
                            p.update(cx, |v, cx| v.save_as(out, cx));
                            if let Some(err) =
                                pdf2.read(cx).last_modify_error().map(|s| s.to_string())
                            {
                                this.pdf_toast(
                                    "另存为失败",
                                    shell_pdf::menu::pdf_modify_error_msg(&err),
                                    cx,
                                );
                            }
                        });
                    })
                    .detach();
                let _ = base_name;
            }
            #[cfg(test)]
            {
                let _ = (window, cx, pdf, base_name, entity);
            }
            return true;
        }
        // 只读预览（图片/视频/EPUB）无保存模型：另存为封口，不把空文本写到用户新选路径。
        if self
            .model
            .borrow()
            .tabs
            .get(idx)
            .map(|t| t.payload.readonly_preview)
            .unwrap_or(false)
        {
            return false;
        }
        // await 前快照：默认文件名 + 目标身份（CodeEditor 实体 id）+ 当前有效文本版本。
        // 不预取文本快照用于写盘——对话框等待期间用户可能继续编辑；返回后按身份重定位
        // 并重新读取当前有效文本写盘。
        let Some((file_name, target)) = self.save_tab_as_target(idx, cx) else {
            return false;
        };
        let entity = cx.entity();
        window
            .spawn(cx, async move |cx| {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .set_title("保存文件")
                    .set_file_name(&file_name)
                    .save_file()
                    .await
                else {
                    return;
                };
                let file = file.path().to_path_buf();
                let _ = cx.update_window_entity(&entity, |this, _window, cx| {
                    this.finish_save_tab_as(target, &file, cx);
                });
            })
            .detach();
        true
    }

    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.model.borrow().active_tab;
        self.save_tab(active, window, cx);
    }

    pub(super) fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.model.borrow().active_tab;
        self.save_tab_as(active, window, cx);
    }

    pub(super) fn paste_normalized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return;
        };
        let Some(text) = clipboard.text() else {
            return;
        };
        let text = shell_scan::normalize_newlines(&text);
        // Ctrl+V 走 app 根 `PasteNormalized` 只可能在**非 `ui::InputState` 聚焦**时到达：
        // 侧栏搜索框 / 文件树过滤框 / 命令面板 / find·goto 条与图片编辑卡链接·文本框
        // 均为 `ui::InputState`，Ctrl+V 已由输入框自身消费（Input 键上下文 `PasteNormalized`
        // 覆盖绑定，见 main.rs），app 根收不到——原「粘贴到搜索框」（整体替换 `replace`）
        // 分支已被 InputState 自收口取代而删除；图片卡同源（`paste_into_focused_image_edit`
        // 方法仍由 WYSIWYG 自身 `paste` 使用，见 markdown_wysiwyg/core.rs:1146，非死代码）。
        let active = self.model.borrow().active_tab;
        let surface = {
            let model = self.model.borrow();
            let Some(tab) = model.tabs.get(active) else {
                return;
            };
            if tab.payload.loading_lock
                || tab.live_open_pending.is_some()
                || model.tab_loading_locked(active)
            {
                drop(model);
                self.model.borrow_mut().status =
                    SharedString::from("正在打开大文档，加载完成前不可编辑");
                self.model.borrow_mut().status_ok = false;
                cx.notify();
                return;
            }
            tab.active_text_surface(cx)
        };
        // 按当前可见文本面分派：WyEditor 可编辑面走公开 `paste_text`（内部自会路由图片/
        // 数学编辑卡与文档选区）；只读 Wy / 冻结 / 占位 / 媒体面一律 no-op，绝不误写隐藏源码。
        match surface {
            shell_core::model::ActiveTextSurface::WyEditor(v) if v.editable => {
                let consumed = v
                    .entity
                    .update(cx, |wy, cx| wy.paste_text(window, &text, cx));
                // 菜单/根 `PasteNormalized` 不经过 WyEditor 自身的 wy-paste 键绑定（那条
                // 只在焦点已落可见 Wy 时触发）；粘贴成功落 live2 后把焦点归还可见 Wy 主焦点
                // 句柄（与菜单 Undo/Redo 的聚焦路径一致），后续键盘/Ctrl+A/C/V 立即生效。
                // 若本次粘贴实际路由进图片/数学编辑卡内嵌输入框，焦点须留在卡片，不抢走。
                if consumed && !v.entity.read(cx).edit_card_focused(window, cx) {
                    let focus = gpui::Focusable::focus_handle(v.entity.read(cx), cx);
                    window.focus(&focus, cx);
                }
            }
            shell_core::model::ActiveTextSurface::SourceEditor {
                entity,
                editable: true,
                frozen: false,
            } => {
                entity.update(cx, |editor, cx| {
                    editor.paste_text(&text, cx);
                });
            }
            _ => {}
        }
    }
}
