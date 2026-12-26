//! `AppModel` 的**动作方法体**：tabs 动作半（make/new/reorder/
//! activate/remove/tab_close_*）、tab_drag payload 半（take_tab_payload）、session 编排
//! 纯逻辑（persist_session / save_session_to / collect_session_data）与它们依赖的模型直读
//! helper（tab_focus_handle / tab_effective_text）。
//!
//! 签名统一为 `(&mut self, host: &dyn AppHost, …)` 形式：模型字段同 crate 直取，宿主
//! 服务经 [`crate::host::AppHost`] 反向调用。宿主 glue（按钮 / 菜单 / 事件 / 异步实体
//! 再入）留在 shell 的 `impl EditorApp`，经 `self.model.borrow_mut().yyy(host_self, …)`
//! 转发。
//!
//! 借用约束：host 方法 `&self`、host 实现不得同步触碰 `AppModel`（见 host.rs 模块注释）；
//! 本模块内 `self` 即 `&mut AppModel`，随取随用，不需 RefCell。

use std::path::{Path, PathBuf};

use gpui::AppContext as _;
use gpui::{App, FocusHandle, Window};
use session_store::{
    ReadingProgress, SessionManifest, SessionTab, clear_session, prune_unreferenced_slots,
    reading_progress, write_manifest, write_slot,
};

use config::user::UserPrefs;

use crate::host::AppHost;
use crate::model::{
    ActiveTextSurface, AppModel, DetachedTab, EditorTab, MdWyInstall, MediaReader, TabPayload,
};

/// 主窗口尺寸记录的最小尺寸护栏 w（防记录值被极端 resize / 误操作污染到退化过小）。
pub const MIN_MAIN_WIN_W: f32 = 640.0;
/// 主窗口尺寸记录的最小尺寸护栏 h（与 [`MIN_MAIN_WIN_W`] 配套）。
pub const MIN_MAIN_WIN_H: f32 = 480.0;
/// 主窗口尺寸记录的落盘防抖（ms）：对齐 `shell_media::media_window::MEDIA_SIZE_FLUSH_DEBOUNCE_MS`
/// 同款口径——可重入、代序作废，停顿后才写盘一次。
pub const MAIN_SIZE_FLUSH_DEBOUNCE_MS: u64 = 300;

/// 记录主窗口窗口化尺寸（启动恢复用）到 [`AppModel::main_window_size`]。
/// 最小尺寸护栏在写入前 clamp（防记录值退化到过小）；去重：尺寸与上次记录一致不写
/// （首帧 `observe_window_bounds` 若回调一次初始尺寸 → 与记录相同即不写，无害）。
/// 返回 `Some(最终尺寸)` = 有实际写入（宿主据此排防抖落盘 + 诊断 + notify）；
/// `None` = 尺寸未变（无操作）。
pub fn record_main_window_size(
    m: &mut AppModel,
    size: gpui::Size<gpui::Pixels>,
) -> Option<gpui::Size<gpui::Pixels>> {
    // 最小尺寸护栏（防退化到过小 / 记录值被极端 resize 污染）。
    let size = gpui::size(
        gpui::px(size.width.as_f32().max(MIN_MAIN_WIN_W)),
        gpui::px(size.height.as_f32().max(MIN_MAIN_WIN_H)),
    );
    if m.main_window_size == Some(size) {
        return None;
    }
    m.main_window_size = Some(size);
    Some(size)
}

impl AppModel {
    // ---------- tabs 动作半 ----------

    /// 新建一个空文件选项卡并激活：自研编辑器组件（空文档；语法高亮语言在打开文件时
    /// `set_language`）→ 订阅编辑事件 → 入列 + 置活动 → 结构变化立即持久化。
    pub fn make_tab(&mut self, host: &dyn AppHost, cx: &mut App) -> usize {
        // 自研编辑器组件：创建即空文档；语法高亮语言在打开文件时 set_language。
        let editor = cx.new(|cx| editor::CodeEditor::new(cx));
        // 概览标尺运行时开关：构造期灌入当前模型值（新标签初值正确；toggle/设置导入后
        // 已打开标签靠宿主渲染期推送覆盖，见 panes.rs `set_font_override` 同款）。
        editor.update(cx, |ed, _| ed.set_overview_ruler(self.overview_ruler));
        // 编辑区代码标题吸顶运行时开关：同样构造期播种当前模型值（与上面的
        // overview_ruler 平行；toggle/导入后已打开标签靠渲染期推送覆盖）。
        editor.update(cx, |ed, _| ed.set_sticky_scroll(self.editor_sticky_scroll));
        // 编辑内容被修改 → 置脏 + 同步内容/行列缓存 + 预览增量入口。
        let edit_sub = host.subscribe_editor(&editor, cx);

        self.tabs.push(EditorTab {
            payload: TabPayload {
                editor,
                reader: MediaReader::None,
                md_wy: None,
                md_wy_vscroll: gpui::ScrollHandle::new(),
                md_wy_install: MdWyInstall::default(),
                epub_images: Default::default(),
                epub_notes: Default::default(),
                file_path: None,
                dirty: false,
                source_encoding: None, // 新建选项卡 = 纯 UTF-8
                content: gpui::SharedString::default(),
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
            },
            live_edit: false,
            live2: None,
            live_open_pending: None,
            live_open_gen: 0,
            progressive_open_gen: 0,
            live_focus_restore: false,
            live_focus_restore_old_live2: None,
            live_focus_restore_old_md_wy: None,
            live2_dirty: false,
            _edit_sub: edit_sub,
            _pdf_sub: None,
            _live2_sub: None,
            live_vscroll: gpui::ScrollHandle::new(),
        });
        let idx = self.tabs.len() - 1;
        self.active_tab = idx;
        // 新选项卡 → 结构变化立即持久化（恢复期间由 `session_restoring` 抑制）。
        self.persist_session(host, cx);
        idx
    }

    /// 「新建文件」动作：建空选项卡 → 聚焦编辑区 → 状态栏提示 → 持久化 + 重绘。
    pub fn new_tab(&mut self, host: &dyn AppHost, window: &mut Window, cx: &mut App) {
        let idx = self.make_tab(host, cx);
        let focus = self.tab_focus_handle(idx, host, cx);
        window.focus(&focus, cx);
        self.status = gpui::SharedString::from("新建文件");
        self.status_ok = true;
        // make_tab 已即时持久化；此处再安排一次（幂等）以覆盖「新建即激活」语义。
        self.persist_session(host, cx);
        host.notify_host(cx);
    }

    /// 栏内拖拽排序落地：把 `from` 移到 `target`（插回原位/原相邻位不动作；单选项卡天然
    /// 不动作）。活动下标随移动校正；结构变化即时持久化。
    pub fn reorder_tab(&mut self, host: &dyn AppHost, from: usize, target: usize, cx: &mut App) {
        let n = self.tabs.len();
        if n <= 1 || from >= n {
            return;
        }
        let target = target.min(n);
        // remove(from) 后相对原数组的插入位：`from < target` 时左移一位。
        if target == from || target == from + 1 {
            return; // 落回原位 / 原相邻交界 = 顺序无变化
        }
        let tab = self.tabs.remove(from);
        let insert_at = if from < target { target - 1 } else { target };
        self.tabs.insert(insert_at, tab);
        // 活动选项卡跟随：被拖动项 = insert_at；其余按「先删后插」的下标迁移校正——
        // 删 from（>from 者 -1）再插 insert_at（≥insert_at 者 +1）。
        let a0 = self.active_tab;
        if a0 == from {
            self.active_tab = insert_at;
        } else {
            let a1 = if a0 > from { a0 - 1 } else { a0 };
            self.active_tab = if a1 >= insert_at { a1 + 1 } else { a1 };
        }
        self.search_scan = None; // 选项卡集合结构变化 → 搜索缓存失效
        self.persist_session(host, cx);
        host.notify_host(cx);
    }

    /// 激活指定选项卡：置活动 → 持久化 → 焦点落位（只读预览给根、否则给编辑区）→ 重绘
    /// （拆窗构造期抑制多余 notify）。
    pub fn activate_tab(
        &mut self,
        host: &dyn AppHost,
        idx: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        if idx >= self.tabs.len() {
            return;
        }
        self.active_tab = idx;
        // 活动选项卡变化（用户点击切换）→ 立即持久化（便宜；make_tab/remove_tab
        // 等已自带，这里覆盖纯「切换激活」的用户操作）。
        self.persist_session(host, cx);
        // PDF / EPUB 等只读预览文档没有可见编辑区，不把焦点给隐藏的编辑器，
        // 而是给 App 根（让窗口级快捷键仍可用）。
        let readonly = self.tabs[idx].payload.readonly_preview;
        if readonly {
            let root = host.root_focus_handle(cx);
            window.focus(&root, cx);
        } else {
            let focus = self.tab_focus_handle(idx, host, cx);
            window.focus(&focus, cx);
        }
        // 拆出窗口构造期（`constructing=true`）抑制：`window.focus` 已直接 `refresh`
        // （首帧前落定、被同步首帧清除），无需再入队 notify 让首帧后补刷一整帧。
        if !host.is_constructing() {
            host.notify_host(cx);
        }
    }

    /// 关闭选项卡：干净命名文件夹闭直通 [`Self::remove_tab`]；脏 / 未命名走宿主 glue
    /// （`EditorApp::close_tab`，弹原生确认框异步等待）——本方法只承载「无需询问」路径。
    /// 实际上闭路（弹确认）由宿主 `close_tab` 处理，此处保留 `remove_tab` 本体供两者共用。
    pub fn remove_tab(
        &mut self,
        host: &dyn AppHost,
        idx: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        if idx >= self.tabs.len() {
            return;
        }
        // 阅读进度：关闭前保存该 tab 位置（开关开着才写；恢复期抑制；未命名跳过；
        // 必须在 reader 被拔出/移除之前读——PDF 位置来自阅读器实体）。
        self.save_reading_progress(host, idx, cx);
        self.search_scan = None; // 选项卡集合变化 → 搜索缓存失效
        // 释放被移除选项卡持有的重资源（PDF 纹理 / 图片解码），实体随后随之释放。
        // 顺序保持旧行为：先 PDF、再图片；视频无显式 release（随选项卡直接释放）。
        let mut reader = MediaReader::None;
        std::mem::swap(&mut self.tabs[idx].payload.reader, &mut reader);
        match reader {
            MediaReader::Pdf(pdf) => {
                pdf.update(cx, |view, cx| view.release(window, cx));
            }
            MediaReader::Image(img) => {
                img.update(cx, |view, cx| view.release(window, cx));
            }
            MediaReader::None => {}
            #[cfg(feature = "video")]
            MediaReader::Video(_) => {}
        }
        // 关闭选项卡：清 pending 并推进代次，迟到后台结果按代次/实体作废。
        self.tabs[idx].cancel_live_open_pending();
        self.tabs.remove(idx);
        // 选项卡被移除 → 结构变化立即持久化（零 tab 与重排后都写）。
        self.persist_session(host, cx);
        if self.tabs.is_empty() {
            // 关闭最后一个选项卡 → 零选项卡，回到欢迎页：不退出、不新建空选项卡、
            // 不 panic。此时没有编辑区可聚焦，焦点给应用根（窗口级快捷键照样可用）。
            self.active_tab = 0;
            let root = host.root_focus_handle(cx);
            window.focus(&root, cx);
            self.status = gpui::SharedString::from("已关闭");
            self.status_ok = true;
            host.notify_host(cx);
            return;
        }
        // 先提纯 active/len（owned）再分支，避免 `if` 条件里的临时 Ref 跨过块内
        // 可变借用（借用约束）。
        let active = self.active_tab;
        let len = self.tabs.len();
        if idx < active {
            self.active_tab -= 1;
        } else if active >= len {
            self.active_tab = len - 1;
        }
        let active = self.active_tab;
        self.activate_tab(host, active, window, cx);
    }

    /// 批量关闭前的脏/未命名审查：`affected(i)` 为真的选项卡中**任一** `dirty` 或
    /// `file_path.is_none()`（未命名）→ 中止整次批量（一个都不关）+ 状态栏提示；
    /// 全部干净 → 返回 true 放行。headless 可测：中止路径不下发任何 `remove_tab`。
    pub fn tab_close_guard(
        &mut self,
        host: &dyn AppHost,
        affected: &dyn Fn(usize) -> bool,
        cx: &mut App,
    ) -> bool {
        let any_unsaved = self
            .tabs
            .iter()
            .enumerate()
            .any(|(i, t)| affected(i) && (t.payload.dirty || t.payload.file_path.is_none()));
        if any_unsaved {
            self.status = gpui::SharedString::from("有未保存的更改，未关闭");
            self.status_ok = false;
            host.notify_host(cx);
            return false;
        }
        true
    }

    /// 「关闭其他」：关闭除 `idx` 外全部；任一受影响脏/未命名 → 中止一个都不关。
    pub fn tab_close_others(
        &mut self,
        host: &dyn AppHost,
        idx: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.tab_close_guard(host, &|i| i != idx, cx) {
            return;
        }
        let len = self.tabs.len();
        for i in (0..len).rev() {
            if i != idx {
                self.remove_tab(host, i, window, cx);
            }
        }
        host.notify_host(cx);
    }

    /// 「关闭右侧」：关闭 `idx` 右侧全部；任一受影响脏/未命名 → 中止一个都不关。
    pub fn tab_close_right(
        &mut self,
        host: &dyn AppHost,
        idx: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.tab_close_guard(host, &|i| i > idx, cx) {
            return;
        }
        let len = self.tabs.len();
        for i in (idx + 1..len).rev() {
            self.remove_tab(host, i, window, cx);
        }
        host.notify_host(cx);
    }

    /// 「关闭全部」：关闭全部；任一脏/未命名 → 中止一个都不关。
    pub fn tab_close_all(&mut self, host: &dyn AppHost, window: &mut Window, cx: &mut App) {
        if !self.tab_close_guard(host, &|_| true, cx) {
            return;
        }
        let len = self.tabs.len();
        for i in (0..len).rev() {
            self.remove_tab(host, i, window, cx);
        }
        host.notify_host(cx);
    }

    /// 「关闭已保存」：只关 `有路径 && !dirty` 的选项卡（定义如此，无中止语义）；
    /// 脏 / 未命名 / 无路径空选项卡保留。
    pub fn tab_close_saved(&mut self, host: &dyn AppHost, window: &mut Window, cx: &mut App) {
        let len = self.tabs.len();
        for i in (0..len).rev() {
            let saved = self.tabs[i].payload.file_path.is_some() && !self.tabs[i].payload.dirty;
            if saved {
                self.remove_tab(host, i, window, cx);
            }
        }
        host.notify_host(cx);
    }

    // ---------- tab_drag payload 半 ----------

    /// 从本窗口「拔出」一个选项卡：移除选项卡（**不**释放 PDF 纹理、不重置编辑器——
    /// 实体与元数据整体移到目标窗口），下标与激活态自动校正。
    /// 整结构 move：`From<EditorTab> for DetachedTab` 一次解构 23 个搬迁字段
    /// （`..` 丢弃源窗口专属的 live 态 / 订阅），不再逐字段手抄。
    pub fn take_tab_payload(&mut self, idx: usize) -> Option<DetachedTab> {
        let Some(tab) = self.tabs.get(idx) else {
            return None;
        };
        // 加载未完成（渐进读盘/待装 live2）的 tab 禁止拔出：其源码仅 prefix/空壳、
        // pending 回调按实体定位源窗口，搬出后源回调找不到目标 → 目标永久冻结。
        if tab.payload.loading_lock || tab.live_open_pending.is_some() {
            return None;
        }
        let mut tab = self.tabs.remove(idx);
        // 拔出（替换/搬迁）：清 pending 并推进代次，迟到后台结果作废。
        tab.cancel_live_open_pending();
        // 先提纯 active/len（owned）再分支写——避免同一语句里
        // 可变与共享借用同时存活（同 crate 内已无 RefCell，仍按「先取后写」保持原语义）。
        let active = self.active_tab;
        let len = self.tabs.len();
        if idx < active {
            self.active_tab -= 1;
        } else if active >= len {
            self.active_tab = len.saturating_sub(1);
        }
        self.search_scan = None; // 选项卡集合变化 → 搜索缓存失效
        Some(tab.into())
    }

    // ---------- tabs 动作的模型直读 helper ----------

    /// 选项卡的编辑焦点句柄：按 `active_text_surface` 取当前可见文本面——
    /// pending 聚焦只读 md_wy；live2 未 loaded（冻结源码）不聚焦空壳/隐藏源码；
    /// 全屏预览聚焦 md_wy；媒体保持既有（源码编辑区句柄）；占位/越界回退应用根。
    pub fn tab_focus_handle(&self, idx: usize, host: &dyn AppHost, cx: &App) -> FocusHandle {
        let Some(tab) = self.tabs.get(idx) else {
            return host.root_focus_handle(cx);
        };
        match tab.active_text_surface(cx) {
            ActiveTextSurface::WyEditor(v) => {
                gpui::Focusable::focus_handle(v.entity.read(cx), cx)
            }
            ActiveTextSurface::SourceEditor {
                entity, frozen, ..
            } => {
                if frozen {
                    host.root_focus_handle(cx)
                } else {
                    entity.read(cx).focus_handle()
                }
            }
            // 媒体阅读器保持旧行为：公开面返回源码编辑区句柄（activate_tab 对只读预览
            // 仍先把焦点给根，见 `activate_tab` 的 readonly 早退）。
            ActiveTextSurface::MediaReader => tab.payload.editor.read(cx).focus_handle(),
            ActiveTextSurface::None => host.root_focus_handle(cx),
        }
    }

    /// 选项卡是否仍处渐进读盘（首块前/prefix，EOF 尚未换装全文）的加载锁期。
    /// 保存/复制/会话等写出口必须先查此门，不得把空/prefix 当最终正文。
    pub fn tab_loading_locked(&self, idx: usize) -> bool {
        self.tabs
            .get(idx)
            .is_some_and(|t| t.payload.loading_lock)
    }

    /// 选项卡的「有效内容」（保存/关闭/写回/会话统一口径，权威全文）：
    /// - 渐进读盘 `loading_lock` 期源码只有空/首块 prefix，不是有效正文 → 返回空串作
    ///   防御兜底；所有写出口（保存/复制/会话）须先以 [`Self::tab_loading_locked`] 拒绝。
    /// - `readonly_preview`（EPUB）：正文只在只读预览 `md_wy`，已 loaded 时取它；
    /// - `live_edit` 且 live2 已 loaded：取 live2 实时内容（live 期间源码编辑区不镜像，
    ///   直接读 WyEditor 的 rope 才不丢内容）；
    /// - 其余（pending 只读 md_wy 可能仅 prefix、live2 未 loaded、全屏/分屏预览滞后、
    ///   占位 None / 冻结）一律回退权威源码编辑区全文——可见预览/占位不是最终正文，
    ///   不得把 prefix/旧预览/空串写盘。
    pub fn tab_effective_text(&self, idx: usize, cx: &App) -> String {
        if self.tab_loading_locked(idx) {
            return String::new();
        }
        let Some(t) = self.tabs.get(idx) else {
            return String::new();
        };
        if t.payload.readonly_preview
            && let Some(wy) = &t.payload.md_wy
        {
            let wy = wy.read(cx);
            if wy.is_loaded() {
                return wy.text().to_string();
            }
        }
        if t.live_edit
            && let Some(l2) = &t.live2
            && l2.read(cx).is_loaded()
        {
            return l2.read(cx).text().to_string();
        }
        t.payload.editor.read(cx).value().to_string()
    }

    // ---------- session 编排纯逻辑 ----------

    /// 把当前**主窗口**选项卡集合**立即**持久化到会话目录（连续持久化核心）。
    /// 仅在「会话责任窗口」（首个主窗口 `session_persist`）、非 detached、开关开启、
    /// 非恢复期间落盘；测试构建恒跳过（**绝不**触碰真实会话目录）。
    pub fn persist_session(&mut self, host: &dyn AppHost, cx: &mut App) {
        if !host.is_session_persist()
            || host.is_detached()
            || !self.session_restore
            || self.session_restoring
        {
            return;
        }
        // 过角色/恢复门控后计数（测试构建也会落到此处，供转正/关闭路径可观测断言）。
        self.session_flush_calls = self.session_flush_calls.wrapping_add(1);
        // 测试构建恒短路早退（cfg!(test) 经 host 回传）；磁盘写不触碰真实 APPDATA。
        if host.is_test_build() {
            return;
        }
        let _ = self.save_session_to(&UserPrefs::session_dir(), cx);
    }

    // ---------- 阅读进度编排纯逻辑 ----------

    /// 阅读进度文件的**默认路径** = 配置文件父目录 / `reading_progress.json`
    /// （`%APPDATA%\vuick\`；测试构建经 config `test-mode` 落隔离临时目录）。
    /// `pub`：shell 宿主与集成测试经 `shell::app` 重导出访问（§8.6 外提清单）。
    pub fn reading_progress_path() -> PathBuf {
        match UserPrefs::config_path().parent() {
            Some(p) if !p.as_os_str().is_empty() => p.join("reading_progress.json"),
            _ => PathBuf::from("reading_progress.json"),
        }
    }

    /// 读取某选项卡当前的「阅读位置」（尚未落盘；`None` = 不可定位：
    /// 未命名选项卡 / PDF 未加载完 / EPUB 右栏宿主未就绪）。
    /// `pub`：shell 宿主**每帧渲染**的阅读进度脏哨兵比对（`check_reading_progress`）
    /// 经 `model.borrow().tab_reading_position(idx, &*cx)` 复用同一读数。
    pub fn tab_reading_position(&self, idx: usize, cx: &App) -> Option<ReadingProgress> {
        let tab = self.tabs.get(idx)?;
        tab.payload.file_path.as_ref()?;
        // PDF：页 + 页内比例 + 缩放（阅读器自算）。
        if let MediaReader::Pdf(pv) = &tab.payload.reader {
            let (page, frac, zoom) = pv.read(cx).reading_progress()?;
            return Some(ReadingProgress::Pdf {
                page_index: page,
                in_page_frac: frac,
                zoom,
            });
        }
        // EPUB：只读预览宿主（WyEditor）的视口顶源码行。
        if tab.payload.readonly_preview {
            let line = tab.payload.md_wy.as_ref()?.read(cx).top_source_line()?;
            return Some(ReadingProgress::Epub { top_line: line });
        }
        // md / txt：live_edit（WYSIWYG）期间用户实际在 live2 滚动阅读；live2 未 loaded
        // （pending 空壳/装配在途）时不回落隐藏源码、也不读尚未恢复的只读 md_wy，
        // 返回 None 跳过写盘，避免把存档进度覆写成 0。
        if tab.live_edit {
            if let Some(l2) = &tab.live2
                && l2.read(cx).is_loaded()
            {
                return l2
                    .read(cx)
                    .top_source_line()
                    .map(|top_line| ReadingProgress::Markdown { top_line });
            }
            return None;
        }
        // 大 md 异步打开 pending 期（首块/占位/首次安装尚未完成），或 pending 已被
        // live/preview OFF 取消但渐进加载仍未到 EOF：当前可见面是只读 prefix/占位，
        // 不是用户最终阅读位置；一律返回 `None` 跳过写盘，避免把存档进度（可能大于
        // prefix 行数）覆盖成 0 或 prefix 顶行。加载完成后再按 live2、全屏预览或源码
        // 编辑区读数。
        if tab.live_open_pending.is_some() || tab.payload.loading_lock {
            return None;
        }
        // 全屏预览（非 live）：可见面是 md_wy，取只读预览视口顶源码行。
        if tab.payload.preview_on
            && tab.payload.preview_fullscreen
            && let Some(wy) = &tab.payload.md_wy
        {
            return wy
                .read(cx)
                .top_source_line()
                .map(|top_line| ReadingProgress::Markdown { top_line });
        }
        // 普通 md / txt（分屏/纯编辑）：编辑区视口顶源码行（0 基）。
        let top_line = tab.payload.editor.read(cx).viewport_top_line();
        Some(ReadingProgress::Markdown { top_line })
    }

    /// 保存**单个选项卡**的阅读进度：更新模型 map（恢复读取源）+ 落盘（未变跳过；
    /// 测试构建只更新内存、不触碰磁盘）。关 tab / 滚动防抖 / 退出兜底共用。
    /// 只读 `&App`：仅经 `pv.read/ed.read/wy.read` 读实体状态 + 写 `self.reading_progress`，
    /// 不触发任何实体动作（退出钩子 `save_session(&Context)` 可直接复用）。
    /// `pub`：shell 宿主 glue（`schedule_reading_progress_flush`）与集成测试经
    /// `shell::app` 重导出访问（§8.6 外提清单）。
    pub fn save_reading_progress(&mut self, host: &dyn AppHost, idx: usize, cx: &App) {
        // reading_progress 是**文件级**全局存储（按文件路径做键，多窗口同路径无冲突），
        // 不随「会话责任窗口」（is_session_persist / is_detached）门控跳过——detached
        // 窗口 `session_persist=false` + `is_detached=true` 会被同时误杀。仅保留
        // 「开关关闭」与「恢复期间抑制」两道守卫。
        if !self.restore_reading_progress || self.session_restoring {
            return;
        }
        let Some(progress) = self.tab_reading_position(idx, cx) else {
            return;
        };
        let Some(tab) = self.tabs.get(idx) else {
            return;
        };
        let Some(path) = tab.payload.file_path.clone() else {
            return;
        };
        let key = reading_progress::normalize_key(&path);
        let unchanged = self.reading_progress.get(&key) == Some(&progress);
        crate::rp_diag::diag(
            "save",
            &format!(
                "key={key} {} written={}",
                crate::rp_diag::rp_value(&progress),
                !unchanged
            ),
        );
        if unchanged {
            return; // 原地未变：不重复落盘
        }
        self.reading_progress.insert(key, progress);
        if !host.is_test_build() {
            // 传 `&mut`：落盘前 `reading_progress::save` 就地剪掉「目标文件已不存在」的过期
            // 键（表有界，不随历史路径单调膨胀），本 map 与盘面/缓存三方一致。
            reading_progress::save(&Self::reading_progress_path(), &mut self.reading_progress);
        }
    }

    /// 保存**全部**选项卡的阅读进度（退出兜底：平台最后窗口关闭不回调 `on_app_quit`，
    /// 各 tab 的滚动防抖已在实际读位置持续落盘，这里补一发全量收口）。
    /// `pub`：shell 宿主退出钩子 glue 与集成测试经 `shell::app` 重导出访问。
    pub fn save_all_reading_progress(&mut self, host: &dyn AppHost, cx: &App) {
        let len = self.tabs.len();
        for i in 0..len {
            self.save_reading_progress(host, i, cx);
        }
    }

    /// 保存会话（纯逻辑，显式目录，可测试）：开关关闭 → 只清不做；否则先写槽位内容、
    /// 再原子写清单。文件选项卡只记路径，未命名选项卡经 [`Self::tab_effective_text`]
    /// 取内容写槽位。跳过未变槽位（`session_slot_hashes` 指纹）；清单未变则跳过清单写 +
    /// prune。写清单成功后清理不再被引用的陈旧槽位。
    pub fn save_session_to(&mut self, dir: &Path, cx: &App) -> bool {
        if !self.session_restore {
            // 开关关闭：清盘面 + 清指纹（重开时旧指纹会误判「盘上有同内容」而跳过写槽位
            // → 恢复读到缺失槽位为空内容；此处一并清掉，杜绝该竞态）。
            self.session_slot_hashes.clear();
            self.session_last_manifest_digest = None;
            return clear_session(dir);
        }
        // 会话恢复期间：渐进恢复尚未完成，当前 tabs 只是部分状态；保存/关窗兜底/退出
        // 路径不能把半恢复清单写盘或 prune 掉尚未恢复的槽位。
        if self.session_restoring {
            return false;
        }
        let (manifest, slots) = self.collect_session_data(cx);
        for (slot, text) in &slots {
            let h = content_hash(text);
            // 槽位名与指纹都未变 → 内容与盘面一致，跳过重写（消除切选项卡/结构
            // 变化时的全量同步磁盘写）。写失败仅当确实要写时返回（跳过不影响盘面）。
            let unchanged = self.session_slot_hashes.get(slot).copied() == Some(h);
            if !unchanged {
                if !write_slot(dir, slot, text) {
                    return false;
                }
                self.session_slot_hashes.insert(slot.clone(), h);
            }
        }
        // 收敛指纹表规模：本次不再存在的旧槽位（选项卡被关/重编号后）直接淘汰，
        // 避免 HashMap 随「反复新建/关闭未命名选项卡」长期累积（内存不放大）。
        let n_slots = slots.len();
        self.session_slot_hashes.retain(|slot, _| {
            slot.strip_prefix('t')
                .and_then(|s| s.parse::<usize>().ok())
                .is_some_and(|n| n < n_slots)
        });
        // 清单是"本次会话可恢复"的原子信号，但写它恰是切选项卡/新建时最贵的原语
        // （本机防病毒下原子写 ~5-25ms）。清单未变（`new_tab` 紧随 `make_tab` 的二次
        // 即时落盘、内容防抖收敛后的等价重写等「无变化重入」）→ 字节级相同，盘面已最
        // 新，直接跳过清单写 + prune（零文件 IO）；槽位已在上面写完。
        let body = manifest.to_value().to_string();
        let digest = content_hash(&body);
        if self.session_last_manifest_digest == Some(digest) {
            return true;
        }
        if !write_manifest(dir, &manifest) {
            return false;
        }
        self.session_last_manifest_digest = Some(digest);
        let _ = prune_unreferenced_slots(dir, &manifest);
        true
    }

    /// 从当前选项卡集合生成会话数据（清单 + 各未命名槽位内容，纯内存、无磁盘副作用）。
    /// 与「导出设置」（宿主 `settings_xfer`）共用同一序列化口径：文件选项卡只记路径、
    /// 未命名选项卡取 `tab_effective_text` 有效内容；槽位名 `t0..tN` 随未命名顺序位移。
    pub fn collect_session_data(&self, cx: &App) -> (SessionManifest, Vec<(String, String)>) {
        let mut tabs = Vec::new();
        let mut slots = Vec::new();
        let mut n_slots = 0usize;
        let mut active_tab = self.active_tab;
        let mut active_mapped = false;
        for (idx, tab) in self.tabs.iter().enumerate() {
            // 渐进读盘首块前（file_path 尚未回填）：未命名槽位此刻只有空内容，落盘会
            // 把正在打开的文件写成空「未命名」tab → 跳过，待首块挂载回填路径后再落。
            if tab.payload.loading_lock && tab.payload.file_path.is_none() {
                continue;
            }
            if idx == self.active_tab {
                active_tab = tabs.len();
                active_mapped = true;
            }
            match &tab.payload.file_path {
                Some(p) => tabs.push(SessionTab::File { path: p.clone() }),
                None => {
                    let slot = format!("t{n_slots}");
                    n_slots += 1;
                    let text = self.tab_effective_text(idx, cx);
                    slots.push((slot.clone(), text));
                    tabs.push(SessionTab::New {
                        slot,
                        name: "未命名".to_string(),
                    });
                }
            }
        }
        if !active_mapped {
            active_tab = if tabs.is_empty() {
                0
            } else {
                self.active_tab.min(tabs.len() - 1)
            };
        }
        let manifest = SessionManifest {
            version: 1,
            active_tab,
            tabs,
        };
        (manifest, slots)
    }
}

/// 去重置顶 + 截断（每类 ≤[`config::limits::RECENT_MAX`]）：相同路径先移除旧位再插到最前。
pub fn push_recent(list: &mut Vec<String>, path: &str) {
    if let Some(i) = list.iter().position(|p| p == path) {
        list.remove(i);
    }
    list.insert(0, path.to_string());
    list.truncate(config::limits::RECENT_MAX);
}

impl AppModel {
    // ---------- 偏好持久化 / 最近文件（file_ops 动作的纯逻辑半） ----------

    /// 汇总当前偏好（主题三态 / 字号 / 侧栏宽度 / 会话与托盘开关 / 打开文件夹根 /
    /// 最近打开），供持久化与「导出设置」（宿主 `settings_xfer`）共用同一口径——导出即
    /// 「当前交互态」，两者始终一致。侧栏宽度/文件树根来自宿主（`AppHost` 纯取值）。
    pub fn collect_prefs(&self, host: &dyn AppHost) -> UserPrefs {
        // 音乐播放器偏好（music_dir / music_liked / 音量 / 上次曲目）不由 shell 维护：
        // 此处沿用已存值（与持久化既有口径一致，避免放空音乐目录/收藏）。
        let existing = UserPrefs::load();
        UserPrefs {
            theme: self.theme_pref,
            // 全站主题（人格预设 / 自定义覆盖 / 音乐皮肤）随其它偏好一并落盘。
            theme_preset: self.theme_preset.clone(),
            theme_custom: self.theme_custom.clone(),
            music_skin: self.music_skin.clone(),
            font_size: Some(self.font_size),
            sidebar_width: host.sidebar_width_manual(),
            // 会话恢复开关随其它偏好一并落盘（否则一次字号/主题保存就会把它重置回默认开）。
            session_restore: Some(self.session_restore),
            // 关闭到托盘开关随其它偏好一并落盘（否则一次字号/主题保存就把它重置回默认关）。
            close_to_tray: Some(self.close_to_tray),
            // 「记住阅读进度」开关随其它偏好一并落盘（否则一次字号/主题保存就重置回默认开）。
            restore_reading_progress: Some(self.restore_reading_progress),
            // 「减少动效」随其它偏好一并落盘（否则一次字号/主题保存就把它重置回默认关）。
            reduce_motion: Some(self.reduce_motion),
            // 「阅读面钉标题」随其它偏好一并落盘（否则一次字号/主题保存就把它重置
            // 回默认开；collect_prefs 是持久化唯一口径）。
            md_sticky_scroll: Some(self.md_sticky_scroll),
            // 「概览标尺」随其它偏好一并落盘（否则一次字号/主题保存就把它重置回默认
            // 开；collect_prefs 是持久化唯一口径）。
            overview_ruler: Some(self.overview_ruler),
            // 「编辑区代码标题吸顶」随其它偏好一并落盘（否则一次字号/主题保存就把它
            // 重置回默认开；collect_prefs 是持久化唯一口径）。
            editor_sticky_scroll: Some(self.editor_sticky_scroll),
            // 媒体打开位置两个开关随其它偏好一并落盘（否则一次字号/主题保存就把开关重置
            // 回默认开；collect_prefs 是持久化唯一口径）。
            media_new_window: Some(self.media_new_window),
            reuse_media_window: Some(self.reuse_media_window),
            // 媒体窗口记录尺寸一并落盘（否则一次字号/主题保存就把记录清空回 None，白记）。
            // Size<Pixels> → (f32, f32) 逻辑像素；None（未记录）→ JSON null。
            music_window_size: self
                .music_window_size
                .map(|s| (s.width.as_f32(), s.height.as_f32())),
            video_window_size: self
                .video_window_size
                .map(|s| (s.width.as_f32(), s.height.as_f32())),
            // 主窗口记录尺寸一并落盘（否则一次字号/主题保存就把记录清空回 None，白记）。
            main_window_size: self
                .main_window_size
                .map(|s| (s.width.as_f32(), s.height.as_f32())),
            // 打开文件夹的根路径随偏好落盘（首次写前为空；路径失效时宿主 files_root 为
            // None → 这里写 null，下次启动不再恢复该失效文件夹）。
            opened_folder: host
                .files_root()
                .map(|p| p.to_string_lossy().into_owned()),
            // 最近打开（文件夹 / 文件）：随偏好落盘（空 → `[]`），跨重启恢复（只随
            // 打开/移除/清空这类状态变化写，不逐帧 / 不重复全量重写）。
            recent_folders: self.recent_folders.clone(),
            recent_files: self.recent_files.clone(),
            music_dir: existing.music_dir,
            music_liked: existing.music_liked,
            music_recent: existing.music_recent,
            music_volume: existing.music_volume,
            music_last_track: existing.music_last_track,
            music_progress_secs: existing.music_progress_secs,
            // PDF 画布背景偏好随其它偏好一并落盘（否则一次字号/主题保存就把它重置回默认）。
            pdf_bg: self.pdf_bg,
            pdf_bg_custom: self.pdf_bg_custom.clone(),
        }
    }

    /// 把当前偏好（主题三态 / 字号 / 侧栏宽度 / 最近打开）原子写盘。
    /// 侧栏宽度只在用户手动拖过（`width_auto == false`）时才持久化，
    /// 否则下次启动仍保持随内容自适应。
    /// **测试构建不写盘**（config crate 是依赖编译、不受其自身 `cfg!(test)` 门控，
    /// 若这里写盘会污染真实 `%APPDATA%\vuick\config.json`）。
    pub fn persist_prefs(&self, host: &dyn AppHost) {
        // 测试构建恒跳过（cfg!(test) 经 host 回传）：避免污染真实/隔离配置。
        if host.is_test_build() {
            return;
        }
        self.collect_prefs(host).save();
    }

    /// 记录最近打开的文件：去重置顶 + 截 [`config::limits::RECENT_MAX`] + 立即持久化。
    /// 「打开最近」副作用集中入口（一次调用内完成「列表更新 + 落盘」，
    /// 消费点只调它，不散点直调 persist）。
    pub fn record_recent_file(&mut self, host: &dyn AppHost, path: &Path) {
        push_recent(&mut self.recent_files, &path.to_string_lossy());
        self.persist_prefs(host);
    }

    /// 记录最近打开的文件夹：去重置顶 + 截 [`config::limits::RECENT_MAX`] + 立即持久化
    /// （同 [`Self::record_recent_file`] 的副作用集中入口）。
    pub fn record_recent_folder(&mut self, host: &dyn AppHost, path: &Path) {
        push_recent(&mut self.recent_folders, &path.to_string_lossy());
        self.persist_prefs(host);
    }

    /// 从最近文件列表移除失效路径（点击失效项 → 命中同步路径外移除 + 落盘）：
    /// 状态栏提示，不尝试打开。
    pub fn remove_recent_file(
        &mut self,
        host: &dyn AppHost,
        path: &str,
        _window: &Window,
        cx: &mut App,
    ) {
        self.recent_files.retain(|p| p != path);
        self.persist_prefs(host);
        self.status = gpui::SharedString::from(format!("{path} 不存在，已从最近列表移除"));
        self.status_ok = false;
        host.notify_host(cx);
    }

    /// 从最近文件夹列表移除失效路径（同 [`Self::remove_recent_file`]）。
    pub fn remove_recent_folder(
        &mut self,
        host: &dyn AppHost,
        path: &str,
        _window: &Window,
        cx: &mut App,
    ) {
        self.recent_folders.retain(|p| p != path);
        self.persist_prefs(host);
        self.status = gpui::SharedString::from(format!("{path} 不存在，已从最近列表移除"));
        self.status_ok = false;
        host.notify_host(cx);
    }
}

/// 内容指纹：u64 哈希（`std` 默认 Hasher / SipHash-1-3，无新增依赖）。仅用于「内容未变
/// 则跳过槽位重写」的判定；撞车率 ~2^-64，且被跳过时盘面恰是本次内容（此前自身写入的
/// 产物），碰撞失真的风险可忽略。
fn content_hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `record_main_window_size` 域函数直驱：clamp 最小护栏 + 同尺寸去重（重复返回
    /// `None` = 无实际写入，宿主据此**不**排防抖落盘 / 诊断 / notify）。
    /// 与 `shell_media::media_window::tests::record_media_window_size_music_slot`
    /// 同款直驱姿势——判别式：撤掉去重分支（恒 Some）→ 本断言红。
    #[test]
    fn record_main_window_size_clamps_and_dedups() {
        let mut m = AppModel::default();
        // 首次记录 → Some（有实际写入）。
        assert_eq!(
            record_main_window_size(&mut m, gpui::size(gpui::px(1280.), gpui::px(800.))),
            Some(gpui::size(gpui::px(1280.), gpui::px(800.)))
        );
        assert_eq!(
            m.main_window_size,
            Some(gpui::size(gpui::px(1280.), gpui::px(800.)))
        );
        // 同尺寸重复 → None（去重：不重复覆盖 / 不排防抖落盘）。
        assert_eq!(
            record_main_window_size(&mut m, gpui::size(gpui::px(1280.), gpui::px(800.))),
            None,
            "去重：同尺寸不重复记录"
        );
        // 极端小尺寸 → clamp 到最小尺寸护栏（MIN_MAIN_WIN_W×MIN_MAIN_WIN_H）。
        assert_eq!(
            record_main_window_size(&mut m, gpui::size(gpui::px(100.), gpui::px(100.))),
            Some(gpui::size(
                gpui::px(MIN_MAIN_WIN_W),
                gpui::px(MIN_MAIN_WIN_H)
            ))
        );
        assert_eq!(
            m.main_window_size,
            Some(gpui::size(
                gpui::px(MIN_MAIN_WIN_W),
                gpui::px(MIN_MAIN_WIN_H)
            ))
        );
    }

    /// 极简假宿主：满足 `AppHost` 最小面，`collect_prefs` 只取 `files_root` /
    /// `sidebar_width_manual` 两个纯取值（其余方法不会被调用）。
    struct PrefsHost;
    impl AppHost for PrefsHost {
        fn self_entity_id(&self) -> gpui::EntityId {
            unreachable!("collect_prefs 不调用")
        }
        fn self_weak(&self) -> gpui::AnyWeakEntity {
            unreachable!("collect_prefs 不调用")
        }
        fn notify_host(&self, _cx: &mut gpui::App) {}
        fn is_constructing(&self) -> bool {
            false
        }
        fn is_detached(&self) -> bool {
            false
        }
        fn is_session_persist(&self) -> bool {
            true
        }
        fn root_focus_handle(&self, _cx: &gpui::App) -> gpui::FocusHandle {
            unreachable!("collect_prefs 不调用")
        }
        fn subscribe_editor(
            &self,
            _editor: &gpui::Entity<editor::CodeEditor>,
            _cx: &mut gpui::App,
        ) -> gpui::Subscription {
            unreachable!("collect_prefs 不调用")
        }
        fn files_root(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn sidebar_width_manual(&self) -> Option<f32> {
            None
        }
        fn is_test_build(&self) -> bool {
            true
        }
    }

    /// 「阅读面钉标题」开关 collect_prefs 汇总往返：默认关（对齐
    /// `config::markdown::STICKY_SCROLL`）；显式关/开 → `collect_prefs` 以 `Some(..)` 落盘
    /// 防清空（撤掉 `Some(self.md_sticky_scroll)` 一行 → 本断言红）；经 `to_json_value` /
    /// `from_json_value` 往返值一致（与 config 侧 roundtrip 互补，本测试覆盖模型 → prefs 面）。
    #[test]
    fn md_sticky_scroll_collect_prefs_roundtrip() {
        let host = PrefsHost;
        // 默认关。
        let m = AppModel::default();
        assert_eq!(
            m.md_sticky_scroll,
            config::markdown::STICKY_SCROLL,
            "模型默认 = 阅读面 Sticky Scroll 单一真值"
        );
        assert_eq!(m.collect_prefs(&host).md_sticky_scroll, Some(false), "默认关 → 落盘 Some(false)");
        // 显式开 → 落盘 Some(true) 且往返一致；toggle 幂等核心（关→开→关）在 shell 侧测试。
        let mut on = AppModel::default();
        on.md_sticky_scroll = true;
        let prefs = on.collect_prefs(&host);
        assert_eq!(prefs.md_sticky_scroll, Some(true), "开 → 落盘 Some(true)");
        let back = config::user::UserPrefs::from_json_value(&prefs.to_json_value());
        assert_eq!(back.md_sticky_scroll, Some(true), "collect_prefs → JSON → 读回一致");
    }

    /// 「概览标尺」开关 collect_prefs 汇总往返：默认开（对齐
    /// `config::layout::OVERVIEW_RULER`）；显式关/开 → `collect_prefs` 以 `Some(..)` 落盘
    /// 防清空（撤掉 `Some(self.overview_ruler)` 一行 → 本断言红）；经 `to_json_value` /
    /// `from_json_value` 往返值一致（与 config 侧 roundtrip 互补，本测试覆盖模型 → prefs 面）。
    #[test]
    fn overview_ruler_collect_prefs_roundtrip() {
        let host = PrefsHost;
        // 默认开。
        let m = AppModel::default();
        assert_eq!(
            m.overview_ruler,
            config::layout::OVERVIEW_RULER,
            "模型默认 = 概览标尺单一真值"
        );
        assert_eq!(m.collect_prefs(&host).overview_ruler, Some(true), "默认开 → 落盘 Some(true)");
        // 显式关 → 落盘 Some(false) 且往返一致；toggle 幂等核心（关→开→关）在 shell 侧测试。
        let mut off = AppModel::default();
        off.overview_ruler = false;
        let prefs = off.collect_prefs(&host);
        assert_eq!(prefs.overview_ruler, Some(false), "关 → 落盘 Some(false)");
        let back = config::user::UserPrefs::from_json_value(&prefs.to_json_value());
        assert_eq!(back.overview_ruler, Some(false), "collect_prefs → JSON → 读回一致");
    }

    /// 「编辑区代码标题吸顶」开关 collect_prefs 汇总往返：默认开（对齐
    /// `config::layout::STICKY_SCROLL`）；显式关/开 → `collect_prefs` 以 `Some(..)` 落盘
    /// 防清空（撤掉 `Some(self.editor_sticky_scroll)` 一行 → 本断言红）；经 `to_json_value` /
    /// `from_json_value` 往返值一致（与 config 侧 roundtrip 互补，本测试覆盖模型 → prefs 面）。
    #[test]
    fn editor_sticky_scroll_collect_prefs_roundtrip() {
        let host = PrefsHost;
        // 默认开。
        let m = AppModel::default();
        assert_eq!(
            m.editor_sticky_scroll,
            config::layout::STICKY_SCROLL,
            "模型默认 = 编辑区 Sticky Scroll 单一真值"
        );
        assert_eq!(m.collect_prefs(&host).editor_sticky_scroll, Some(true), "默认开 → 落盘 Some(true)");
        // 显式关 → 落盘 Some(false) 且往返一致；toggle 幂等核心（关→开→关）在 shell 侧测试。
        let mut off = AppModel::default();
        off.editor_sticky_scroll = false;
        let prefs = off.collect_prefs(&host);
        assert_eq!(prefs.editor_sticky_scroll, Some(false), "关 → 落盘 Some(false)");
        let back = config::user::UserPrefs::from_json_value(&prefs.to_json_value());
        assert_eq!(back.editor_sticky_scroll, Some(false), "collect_prefs → JSON → 读回一致");
    }

    /// 会话恢复期间 `save_session_to` 必须整体短路（不写槽位/清单、不 prune、不改
    /// 指纹）——否则退出兜底/关窗保存会把渐进恢复的半份 tabs 写盘并清掉尚未恢复槽位。
    /// 判别式：撤掉 `session_restoring` guard → restoring 分支 `save_session_to` 返回
    /// true 且盘面被改写/孤儿槽被 prune → 本断言红；对照 `session_restoring=false`
    /// 可正常落盘并 prune 旧槽（证明不是 `save_session_to` 本身不可写）。
    #[gpui::test]
    fn session_restoring_blocks_save_and_preserves_disk(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        struct SessionHost {
            entity_id: gpui::EntityId,
            weak: gpui::AnyWeakEntity,
        }
        impl AppHost for SessionHost {
            fn self_entity_id(&self) -> gpui::EntityId {
                self.entity_id
            }
            fn self_weak(&self) -> gpui::AnyWeakEntity {
                self.weak.clone()
            }
            fn notify_host(&self, _cx: &mut gpui::App) {}
            fn is_constructing(&self) -> bool {
                false
            }
            fn is_detached(&self) -> bool {
                false
            }
            fn is_session_persist(&self) -> bool {
                true
            }
            fn root_focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
                cx.focus_handle()
            }
            fn subscribe_editor(
                &self,
                editor: &gpui::Entity<editor::CodeEditor>,
                cx: &mut gpui::App,
            ) -> gpui::Subscription {
                cx.subscribe(editor, |_, _: &editor::EditorEvent, _| {})
            }
            fn files_root(&self) -> Option<PathBuf> {
                None
            }
            fn sidebar_width_manual(&self) -> Option<f32> {
                None
            }
            fn is_test_build(&self) -> bool {
                true
            }
        }
        struct SessionMarker;

        let marker = cx.new(|_| SessionMarker);
        let host = SessionHost {
            entity_id: marker.entity_id(),
            weak: marker.downgrade().into(),
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "vuick-session-restoring-save-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let seeded = SessionManifest {
            version: 1,
            active_tab: 0,
            tabs: vec![
                SessionTab::New {
                    slot: "t0".into(),
                    name: "未命名".into(),
                },
                SessionTab::New {
                    slot: "t1".into(),
                    name: "未命名".into(),
                },
            ],
        };
        assert!(write_manifest(&dir, &seeded));
        assert!(write_slot(&dir, "t0", "旧内容"));
        assert!(write_slot(&dir, "t1", "尚未恢复槽"));
        let manifest_before = fs::read_to_string(dir.join("session.json")).unwrap();
        let slot0_before = fs::read_to_string(dir.join("t0")).unwrap();
        let slot1_before = fs::read_to_string(dir.join("t1")).unwrap();

        let make_model = |cx: &mut gpui::TestAppContext| {
            let mut model = AppModel::default();
            let idx = cx.update(|cx| model.make_tab(&host, cx));
            cx.update(|cx| {
                model.tabs[idx]
                    .payload
                    .editor
                    .update(cx, |ed, _| ed.set_text("恢复中的新内容"));
            });
            model
        };

        // —— restoring 分支：保存应整体短路，盘面/指纹不变 ——
        let mut restoring = make_model(cx);
        restoring.session_restoring = true;
        let saved = cx.update(|cx| restoring.save_session_to(&dir, cx));
        assert!(!saved, "恢复期 save_session_to 应返回 false（跳过写盘）");
        assert_eq!(
            fs::read_to_string(dir.join("session.json")).unwrap(),
            manifest_before,
            "恢复期清单不得被半恢复 tabs 覆盖"
        );
        assert_eq!(
            fs::read_to_string(dir.join("t0")).unwrap(),
            slot0_before,
            "恢复期槽位 t0 不得被覆盖"
        );
        assert_eq!(
            fs::read_to_string(dir.join("t1")).unwrap(),
            slot1_before,
            "恢复期不得 prune 尚未恢复的 t1 槽"
        );
        assert!(
            restoring.session_slot_hashes.is_empty(),
            "恢复期短路不得写入槽位指纹"
        );
        assert!(
            restoring.session_last_manifest_digest.is_none(),
            "恢复期短路不得推进清单指纹"
        );

        // —— 对照分支：非恢复期同一模型可正常落盘并 prune 旧槽 ——
        let mut normal = make_model(cx);
        normal.session_restoring = false;
        let saved = cx.update(|cx| normal.save_session_to(&dir, cx));
        assert!(saved, "非恢复期 save_session_to 应成功落盘");
        assert_ne!(
            fs::read_to_string(dir.join("session.json")).unwrap(),
            manifest_before,
            "非恢复期清单应更新为当前单 tab"
        );
        assert_eq!(
            fs::read_to_string(dir.join("t0")).unwrap(),
            "恢复中的新内容",
            "非恢复期槽位 t0 应写入当前内容"
        );
        assert!(
            !dir.join("t1").exists(),
            "非恢复期清单变更后应 prune 不再引用的 t1 槽"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
