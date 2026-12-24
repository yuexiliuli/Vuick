//! 统一 `md_wy` WyEditor 预览。
//!
//! 右栏 / 全屏预览统一组件 `WyEditor`（A1 只读门控，MD / EPUB / 纯文本共用）的懒创建 /
//! 喂源 / 增量对齐 / 整篇装配。含 B3 后台整篇异步装配（`md_wy_feed_full` /
//! `md_wy_feed_full_rope`）、Step2/3 大文档「打开即提前整篇解析 + 首块 prefix 首装」两阶段
//! 换入（`md_wy_spawn_early_install` / `md_wy_spawn_prefix_install` /
//! `md_wy_install_full_swap`），以及编辑⇄预览联动读面（`md_toc_source` / `md_wy_preview` /
//! EPUB 页码 / 章节翻转）。
//!
//! 编辑事件**订阅 / feed 入口**（shell `app/sync.rs` 的 `on_editor_edited`）与 `commit_live`
//! 的宿主收尾留在 shell，经 `md_wy_feed_full_rope` / `md_wy_align_after_*` 调本模块。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext, Context, Entity, SharedString, Window};

use markdown_wysiwyg::{WyEditor, WyOpenResult};
use ropey::Rope;
use shell_core::{AppModel, MdTocScroll, MdWyEarly};

/// 右栏只读预览 `md_wy` 走「逐 hunk 增量重放」的最大基线跨度（被替换的 base 字节总量）。
/// 超过即改用整篇 `set_source_text`：WYSIWYG 对深部大结构改动的增量会退化成本应整篇做
/// 的重排、并把它推迟到切回后第一渲染帧（实测 6.4MB 大段替换首帧卡 5.5s）；一次性 O(n)
/// Doc 打开（实测 ~1s）成本落在同步写回里、首帧零卡——总墙钟更短。典型小改动（几字符/
/// 几行）跨度远低于此，走增量（几十 ms）。
pub const MD_WY_DIFF_MAX_SPAN_BYTES: usize = 64 * 1024;

/// B3：右栏 `md_wy` 整篇喂源时「后台异步装配」的内容大小门槛（对齐 toggle ON 的
/// `ASYNC_LOAD_MIN_BYTES`）。大内容（如 6.4MB 大段切回）走后台 `open_from_str` 解析、
/// 点击路径零 O(n)，右栏内容「后到」；小内容保持同步（几十 KB 级 Doc::open 极快，
/// 无「旧→新」等待窗口）。
pub const MD_WY_ASYNC_INSTALL_MIN_BYTES: usize = 512 * 1024;

/// 测试探针：B3 **后台异步整篇装配**发起次数——大跨度切回登记 `open_from_str` 后台解析
/// （而非同步整篇 `set_source_text`）的路径计数。shell 侧回归测试据此断言「大段切回
/// 同步路径不再 O(n) 解析」。
///
/// 常驻编译（无 `#[cfg(test)]`）：shell 的测试构建把本 crate 当普通依赖编译（`cfg(test)`
/// 恒关），探针须常驻才可被 shell 测试经重导出读取。
#[doc(hidden)]
pub static LIVE_COMMIT_MD_WY_ASYNC: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 测试探针：`md_wy_feed_full_rope` 后台异步整篇装配的发起次数（单飞/合并回归用）。
#[doc(hidden)]
pub static MD_WY_FULL_ROPE_ASYNC_SPAWNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 选项卡默认文件名（用于保存对话框，shell `app/tabs.rs` 与 `app/file_ops.rs` 读）。
pub fn tab_file_name(m: &AppModel, idx: usize) -> String {
    m.tabs
        .get(idx)
        .and_then(|t| t.payload.file_path.as_ref())
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名.txt".into())
}

/// 当前激活选项卡是否开启预览。
pub fn show_preview(m: &AppModel) -> bool {
    m.tabs
        .get(m.active_tab)
        .map(|t| t.payload.preview_on)
        .unwrap_or(false)
}

/// A2：当前激活选项卡的右栏 WyEditor 预览实体（仅当该选项卡**真正以 WyEditor 作
/// 预览渲染**时才返回）：Markdown / EPUB / 纯文本（都可能有 `md_wy`）返回宿主；
/// PDF / 图片 / 视频（自带阅读器）→ `None`。shell `render_preview_pane` /
/// `render_fullscreen_preview` 据此决定走统一组件宿主。
///（M5-B5 P4-2：`MarkdownPreview` 已删，预览统一 WyEditor。）
pub fn md_wy_preview(m: &AppModel) -> Option<Entity<WyEditor>> {
    let active = m.active_tab;
    let tab = m.tabs.get(active)?;
    // PDF/图片/视频用自带阅读器，绝不以 WyEditor 渲染。
    if tab.payload.reader.is_reader() {
        return None;
    }
    tab.payload.md_wy.clone()
}

/// A4：当前激活选项卡的 Markdown TOC 数据源 + 跳转目标（侧边栏目录共用）：
/// 按可见 Wy 面（`visible_wy_editor`）取——live2 可编辑 → live2；pending md_wy →
/// md_wy；分屏/全屏/EPUB → md_wy；无可见 WyEditor（未开启预览 / 非预览文档）→ `None`。
pub fn md_toc_source(
    m: &AppModel,
    cx: &App,
) -> Option<(markdown_wysiwyg::TocEntries, MdTocScroll)> {
    let active = m.active_tab;
    let tab = m.tabs.get(active)?;
    let visible = tab.visible_wy_editor(cx)?;
    Some((
        visible.entity.read(cx).toc_entries(),
        MdTocScroll::Unified(visible.entity),
    ))
}

/// EPUB 轻量视口分页读数 `(当前页, 总页数)`（1 基；状态栏页码，P4-1/P4-2）：
/// 读 WyEditor 只读宿主 WYSIWYG 确定性量程（`MarkdownPreview` 回退后端已删）。
/// 非 EPUB / 就绪前 → `None`（状态栏不显示页码）。
pub fn epub_page_bounds(
    model: &Rc<RefCell<AppModel>>,
    window: &mut Window,
    cx: &App,
) -> Option<(usize, usize)> {
    let idx = model.borrow().active_tab;
    let m = model.borrow();
    if !crate::classify::is_epub_tab(&m, idx) {
        return None;
    }
    let tab = m.tabs.get(idx)?;
    // 视口高：以窗口内容高估算（容器 ≈ 窗口正文区；误差 ≤ 顶部/底部工具条高，
    // 对「第 x/N 页」展示无碍）。
    let view_h = f32::from(window.viewport_size().height).max(1.);
    tab.payload
        .md_wy
        .as_ref()
        .and_then(|w| w.read(cx).viewport_page_bounds(view_h))
}

/// P4-1：EPUB 章节翻转「上一章/下一章」。章界 = 目录标题条目（每章以标题起始）。
/// 统一 WyEditor 宿主：当前章 = 顶行所在标题，滚动到相邻章标题（`set_scroll_target`，
/// prepaint 重钉，无需 window；`MarkdownPreview` 回退后端已删）。
/// 无 EPUB / 少于 2 章 / 已处边界章 → 不动，返回 `false`。
pub fn epub_flip_chapter<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    dir: i32,
    cx: &mut Context<H>,
) -> bool {
    let idx = model.borrow().active_tab;
    if !crate::classify::is_epub_tab(&model.borrow(), idx) {
        return false;
    }
    let Some((entries, scroll)) = md_toc_source(&model.borrow(), cx) else {
        return false;
    };
    if entries.len() < 2 {
        return false;
    }
    let MdTocScroll::Unified(wy) = scroll;
    let current = wy.read(cx).top_source_line().unwrap_or(0);
    let cur_ix = entries
        .iter()
        .rposition(|&(l, _, _)| l <= current)
        .unwrap_or(0);
    let next = (cur_ix as i32 + dir).clamp(0, entries.len() as i32 - 1) as usize;
    if next == cur_ix {
        return false;
    }
    wy.update(cx, |v, _| v.set_scroll_target(entries[next].0));
    cx.notify();
    true
}

/// 右栏 WyEditor 懒创建的共用引导块（`ensure_md_wy` / `ensure_epub_wy` 两处手抄的
/// ~15 行设置收敛于此）：尚未创建时新建并套 A1 只读门控 `set_editable(false)` +
/// 全局字号 + 基准目录；`configure` 注入阅读器差分支（当前 MD/EPUB 创建期均无专属
/// 设置 → 传空闭包；EPUB 的只读居中/内存图/注记等仍在调用方喂源块）。保持 lazy-once
/// 语义（不预建），各阅读器创建后的喂源差异逻辑留在各自调用方。
fn ensure_wy<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
    configure: impl FnOnce(&mut WyEditor, &mut gpui::App),
) {
    let fs = model.borrow().font_size;
    let base_dir = model.borrow().tabs[idx]
        .payload
        .file_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.to_path_buf());
    if model.borrow().tabs[idx].payload.md_wy.is_none() {
        let ed = cx.new(|cx| WyEditor::new(window, cx));
        ed.update(cx, |ed, cx| {
            ed.set_editable(false); // A1 只读门控：右栏预览不可编辑
            ed.set_font_size(gpui::px(fs));
            ed.set_base_dir(base_dir);
            configure(ed, cx);
        });
        model.borrow_mut().tabs[idx].payload.md_wy = Some(ed.clone());
    }
}

/// A2：确保某选项卡的右栏 WyEditor 预览已创建（懒创建 + A1 只读门控 + 全局字号/
/// 基准目录）。`feed=true` 用当前编辑区文本**同步喂源**（小文档 / 切预览；
/// 大文档异步走 `open_from_rope`(后台) + `finish_file_text` 的 `install_open`，
/// 不在此做 O(n) UI 解析）。
pub fn ensure_md_wy<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
    feed: bool,
) {
    if idx >= model.borrow().tabs.len() {
        return;
    }
    // 渐进读盘未到 EOF（loading_lock）：源码编辑区只是空/首块 prefix，禁止把 prefix
    // 同步喂给右栏并标记 loaded（否则 EOF 对 txt 预览无补装路径会永久停在 prefix）。
    // 仍作废陈旧在途并懒建空壳（UI 走既有「正在排版」占位），EOF 后由 reconcile 补全文。
    let loading_locked = model
        .borrow()
        .tabs
        .get(idx)
        .is_some_and(|t| t.payload.loading_lock);
    // B3：喂源/就地换源前作废在途后台装配（防旧切回的装配把新喂内容覆盖回去）。
    md_wy_invalidate_async(model, idx, cx);
    // 懒创建引导块共用；MD 创建期无专属设置 → 空配置闭包。
    ensure_wy(model, idx, window, cx, |_ed, _cx| {});
    if feed && !loading_locked {
        // 同步喂源：源 = 编辑区规范文本（与预览宿主同口径）。
        let fs = model.borrow().font_size;
        let base_dir = model.borrow().tabs[idx]
            .payload
            .file_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|d| d.to_path_buf());
        let text = {
            let mut m = model.borrow_mut();
            let tab = &mut m.tabs[idx];
            tab.payload.editor.read(cx).value().to_string()
        };
        let md_wy = model.borrow().tabs[idx].payload.md_wy.clone();
        if let Some(ed) = md_wy {
            ed.update(cx, |ed, _| {
                ed.set_font_size(gpui::px(fs));
                ed.set_base_dir(base_dir);
                ed.set_source_text(&text);
            });
            // md_wy 内容换源 → 侧边栏当前文件扫描缓存失效（下帧按可见面重扫）。
            model.borrow_mut().search_scan = None;
        }
    }
    // 同步喂源可能直接把 md_wy 装成全文（无异步完成回调）：若该 tab 正处大 md
    // 默认 live pending 且 EOF 已就绪，这里补一次最终安装触发（不满足则 no-op）。
    crate::live::try_install_pending_live_from_md_wy(model, idx, cx);
}

/// EPUB：确保右栏 WyEditor **只读宿主**已创建（懒创建 + A1 只读门控 + 全局字号/
/// 基准目录/内存图片表），并用 EPUB 源**同步喂源**（P4-1：EPUB 迁 WyEditor）。
/// 只读（`set_editable(false)`）、标题居中（`set_epub(true)`）、`epubimg://…` 内存图
/// （`set_memory_images`）、注记浮卡/引文跳转正文（`set_notes`）。
pub fn ensure_epub_wy<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<H>,
    text: &str,
    images: &HashMap<String, Arc<gpui::Image>>,
    notes: &BTreeMap<usize, String>,
) {
    if idx >= model.borrow().tabs.len() {
        return;
    }
    // B3：喂源/就地换源前作废在途后台装配（防旧切回装配覆盖新喂内容）。
    md_wy_invalidate_async(model, idx, cx);
    // 懒创建引导块共用；EPUB 创建期无专属设置 → 空配置闭包。
    ensure_wy(model, idx, window, cx, |_ed, _cx| {});
    let fs = model.borrow().font_size;
    let base_dir = model.borrow().tabs[idx]
        .payload
        .file_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.to_path_buf());
    let md_wy = model.borrow().tabs[idx].payload.md_wy.clone();
    if let Some(ed) = md_wy {
        ed.update(cx, |ed, _| {
            ed.set_font_size(gpui::px(fs));
            ed.set_base_dir(base_dir);
            ed.set_memory_images(images.clone());
            ed.set_epub(true);
            ed.set_notes(notes.clone());
            ed.set_source_text(text);
        });
        // EPUB/只读预览换源 → 侧边栏当前文件扫描缓存失效。
        model.borrow_mut().search_scan = None;
    }
}

/// B3：作废右栏 `md_wy` 的在途后台整篇装配（装配代号 +1、清在途）。任何**同步**
/// 改写 `md_wy` 内容的路径（增量重放 / 同步整篇喂源 / 换源 install_open / 预览关闭）
/// 都必须在改动前调用——否则旧装配完成后会按旧代号命中、把刚改好的内容覆盖回去
/// （装错）。shell `file_ops`（打开换源）也调用。
/// 装配代号与「在途」标志已收敛进 WyEditor（[`WyEditor::invalidate_install`]），此处只
/// 作 shell 域转发 + 清整篇在途标记。
pub fn md_wy_invalidate_async<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    cx: &mut Context<H>,
) {
    if let Some(t) = model.borrow_mut().tabs.get_mut(idx) {
        if let Some(wy) = t.payload.md_wy.clone() {
            wy.update(cx, |w, _| w.invalidate_install());
        }
        // 任何同步改写/释放 md_wy（含 preview OFF 清实体后重开）：同时清 early 与
        // pending_full。否则旧实体的 early=Pending/Done 会残留到新 md_wy 上，EOF
        // 收尾据此误判「提前整篇仍有效」而跳过全文安装 → 新预览永久停在首块 prefix。
        t.payload.md_wy_install.early = None;
        t.payload.md_wy_install.pending_full = None;
        t.payload.md_wy_install.pending_full_rope = None;
        // 同步改写/释放 md_wy（换源/预览关闭）：旧的 OFF→ON 滚动恢复锚一并作废（调用方
        // 若需保留有意锚——如 toggle OFF 先 invalidate 再写回 `scroll_restore`——自行重设）。
        t.payload.md_wy_install.scroll_restore = None;
    }
}

/// 单飞合并收尾：在途整篇解析结束后，若仍有编辑期间合并下的最新快照，且当前没有
/// 其它整篇装配在途（`pending_full` / `early Pending` / `wy.is_loading()`），只启动
/// 一次该最新快照的 follow-up。按 `md_wy` 实体重新定位 tab（后台期间可能重排）。
fn md_wy_launch_pending_followup<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    wy: &Entity<WyEditor>,
    cx: &mut Context<H>,
) {
    if wy.read(cx).is_loading() {
        return;
    }
    let target = {
        let mut m = model.borrow_mut();
        let Some(tab_idx) = m
            .tabs
            .iter()
            .position(|t| t.payload.md_wy.as_ref() == Some(wy))
        else {
            return;
        };
        let tab = &mut m.tabs[tab_idx];
        if tab.payload.md_wy_install.pending_full.is_some()
            || matches!(
                tab.payload.md_wy_install.early,
                Some(MdWyEarly::Pending { .. })
            )
        {
            return;
        }
        tab.payload
            .md_wy_install
            .pending_full_rope
            .take()
            .map(|rope| (tab_idx, rope))
    };
    if let Some((tab_idx, rope)) = target {
        md_wy_feed_full_rope(model, tab_idx, rope, cx);
    }
}

/// B3：整篇喂右栏 `md_wy` 的统一入口（替代同步 `set_source_text`）。`content` 大
/// （≥ [`MD_WY_ASYNC_INSTALL_MIN_BYTES`]）→ **后台** `open_from_str` 解析、就绪后带
/// tab 归属 + 装配代号守卫 `install_open`（点击路径零 O(n)，右栏内容「后到」可接受）；
/// 小内容 → 同步（几十 KB 级解析极快，无「旧→新」等待）。每次调用递增装配代号——
/// 本次装配胜出，覆盖在途旧装配。`open_from_str` 在本管线内无失败路径；若守卫不通过
/// （切走/关闭/更新换代）则完成回调直接丢弃结果，md_wy 保持当前（旧）内容，由后续
/// 喂源/装配追平，不装错、不泄漏。装配代号与在途标志收进 WyEditor（[`WyEditor::begin_install`]，
/// 语义 = 原宿主 `md_wy_install.seq` + `pending`）。
pub fn md_wy_feed_full<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    content: SharedString,
    cx: &mut Context<H>,
) {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return;
    };
    // 装配代号 / 在途标志收进 WyEditor：发起即取新代号 + `begin_install`（在途）。
    let seq = wy.update(cx, |w, _| {
        let s = w.next_install_seq();
        w.begin_install(s);
        s
    });
    if content.len() < MD_WY_ASYNC_INSTALL_MIN_BYTES {
        // 同步小整篇（无「旧→新」等待；`open_from_str` 免 `set_source_text` 的一次
        // 字符串复制，直接共享这份 `content`）。
        wy.update(cx, |w, _| {
            w.install_open(markdown_wysiwyg::WyEditor::open_from_str(content));
            w.finish_install(seq);
        });
        {
            let mut m = model.borrow_mut();
            if let Some(t) = m.tabs.get_mut(idx) {
                t.payload.md_wy_install.pending_full = None; // Step3：同步装好即 == 编辑区 → 解除在途标记
                t.payload.md_wy_install.pending_full_rope = None;
            }
            m.search_scan = None; // md_wy 整篇换源 → 搜索缓存失效
        }
        crate::live::try_install_pending_live_from_md_wy(model, idx, cx);
        return;
    }
    // Step3：异步整篇在途、预览仍为旧内容（<新整篇）→ 置在途标记，增量桥打旧内容会
    // 错位，转为「作废 + 重喂」（见 shell `sync::on_editor_edited`）。
    {
        let mut m = model.borrow_mut();
        if let Some(tab) = m.tabs.get_mut(idx) {
            tab.payload.md_wy_install.pending_full = Some((seq, 0));
            // 新整篇（commit_live 对齐）取代旧待重喂快照，清掉旧 follow-up。
            tab.payload.md_wy_install.pending_full_rope = None;
        }
    }
    LIVE_COMMIT_MD_WY_ASYNC.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    md_wy_spawn_async_install(model, idx, wy, content, seq, cx);
}

/// B3：切回后右栏 `md_wy` 对齐——**op 重放主路径**版（A2/A3 语义保留）。
/// 小跨度（≤ 阈值）且 md_wy 与源同长 → 逐 op 增量 `preview_apply_edit`（1-3ms）；
/// 大跨度 / 长度失步 → 整篇喂源 [`md_wy_feed_full`]（大内容后台装配）。前提
/// 只做 O(1) 的 md_wy 长度比对（同源、live 期间未被改写 → 起点一致）——**不做全篇
/// 文本比对**（那会冷物化 md_wy 全文，6.4MB 又 +20ms）。
pub fn md_wy_align_after_ops<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    ops: &[(Range<usize>, SharedString)],
    src_len: usize,
    content: SharedString,
    cx: &mut Context<H>,
) {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return;
    };
    let span: usize = ops
        .iter()
        .map(|(r, t)| (r.end - r.start).max(t.len()))
        .sum();
    if span <= MD_WY_DIFF_MAX_SPAN_BYTES && wy.read(cx).len() == src_len {
        // 增量重放会逐 op 把 md_wy 改成最终态 → 先作废在途后台装配（不装陈旧整篇）。
        md_wy_invalidate_async(model, idx, cx);
        for (r, t) in ops {
            wy.update(cx, |w, cx| w.preview_apply_edit(r.clone(), t.as_ref(), cx));
        }
        model.borrow_mut().search_scan = None; // md_wy 增量重放 → 搜索缓存失效
        // 重放后 md_wy 长度必然 == content（同起点 + 确定性 op）；若因未知原因不等 →
        // 整篇喂源兜底（仅长度 O(1) 比对）。
        if wy.read(cx).len() != content.len() {
            md_wy_feed_full(model, idx, content, cx);
        }
    } else {
        md_wy_feed_full(model, idx, content, cx);
    }
}

/// B3：切回后右栏 `md_wy` 对齐——**行级 diff 兜底**版（A2/A3 语义保留）。
/// 增量 hunk（后→前 `preview_apply_edit`）；大跨度 diff 或 md_wy 内容 ≠ 基线 →
/// [`md_wy_feed_full`] 整篇喂源（大内容后台装配）。
pub fn md_wy_align_after_diff<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    replaces: &[(Range<usize>, String)],
    base: &str,
    content: SharedString,
    cx: &mut Context<H>,
) {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return;
    };
    let span: usize = replaces.iter().map(|(r, _)| r.end - r.start).sum();
    let use_diff = !replaces.is_empty()
        && span <= MD_WY_DIFF_MAX_SPAN_BYTES
        && wy.read(cx).text().as_ref() == base;
    if use_diff {
        md_wy_invalidate_async(model, idx, cx);
        for (r, t) in replaces.iter().rev() {
            wy.update(cx, |w, cx| w.preview_apply_edit(r.clone(), t, cx));
        }
        model.borrow_mut().search_scan = None; // md_wy 增量 diff 重放 → 搜索缓存失效
    } else if !replaces.is_empty() || wy.read(cx).text().as_ref() != base {
        md_wy_feed_full(model, idx, content, cx);
    }
}

/// Step2/3：大文档 md「打开即提前整篇解析」——首块挂载（`apply_open_chunk`）后立刻以
/// 独立后台任务**从文件路径读全文**（复用 `text_open::ChunkReader` 归一化：
/// CRLF/孤立 CR → LF、UTF-8 校验，结果与分块读盘后的编辑区逐字节一致）+ 整篇
/// `open_from_str` 解析，与编辑区分块追加**并行**（不再等 EOF 才开跑 Doc::open）。
/// Step3：与 [`md_wy_spawn_prefix_install`] **两阶段**协作——prefix 首装先行
/// （首屏真内容、`pending_full` 在途），本函数为「整篇在那之后就绪 → 带守卫换入
/// 全文」，两者共用同一装配代号，互不废对方；**不得双 install、不得 full→prefix
/// 降级**（见 prefix 完成回调对 `md_wy_early==Done` 的屏蔽）。
///
/// 完成回调守卫，任一不满足即丢弃（不装错、不泄漏）：
///   1) **tab 归属**：该 tab 的 `md_wy` 仍指向 `wy`（未关闭 / 未重建 / 未切走）；
///   2) **装配代号**：`wy.install_state.seq` 仍 == 本代号（期间换源/重喂/编辑在途作废；
///      代号检查收敛进 WyEditor [`WyEditor::begin_install`]，语义 = 原宿主 `seq == seq`）；
///   3) **未编辑**：`edit_version == 启动时版本`（用户已编辑 → 丢弃在途整篇，避免
///      把「装旧」覆盖用户对编辑器做的改动；该场景由 shell `sync.rs` 的重喂/增量链路
///      接管）。
///
/// 成功经 [`md_wy_install_full_swap`] 换入全文（滚动锚 src_line 钉顶行）+ 置
/// `md_wy_early = Done`（EOF 收尾据此跳过重复 install）；失败置 `Failed`（EOF 回退
/// 走既有整篇装配兜底）。返回本次装配代号（供 prefix 首装共用）。
pub fn md_wy_spawn_early_install<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    p: PathBuf,
    cx: &mut Context<H>,
) -> usize {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return 0;
    };
    // 装配代号 / 在途标志收进 WyEditor：发起即取新代号 + `begin_install`（在途）。
    let seq = wy.update(cx, |w, _| {
        let s = w.next_install_seq();
        w.begin_install(s);
        s
    });
    let ver = model.borrow().tabs[idx].payload.edit_version;
    model.borrow_mut().tabs[idx].payload.md_wy_install.early = Some(MdWyEarly::Pending {
        seq,
        edit_version: ver,
    });
    let model2 = model.clone();
    cx.spawn(async move |this, cx| {
        // 独立后台任务：读全文（归一化）→ 整篇解析（UI 线程不背 O(n)）。
        let result = cx
            .background_executor()
            .spawn(async move {
                use text_open::ChunkReader;
                let mut text = String::new();
                let mut reader = ChunkReader::open(&p)?;
                while let Some(chunk) = reader.next_chunk()? {
                    text.push_str(&chunk.text);
                }
                Ok::<_, std::io::Error>(markdown_wysiwyg::WyEditor::open_from_str(text.into()))
            })
            .await;
        let _ = this.update(cx, |_this, cx| {
            // 后台完成期间可能关闭前序 tab / 重排：按 md_wy 实体重新定位当前下标，绝不
            // 按旧 idx 读写（旧 idx 可能已指向别的 tab 或越界）。实体已不在 → 丢弃。
            let Some(idx) = model2
                .borrow()
                .tabs
                .iter()
                .position(|t| t.payload.md_wy.as_ref() == Some(&wy))
            else {
                return;
            };
            // 守卫 1/2（短借用）：tab 归属（按实体定位后恒成立，仍保留显式检查）+ 装配
            // 代号（→ WyEditor 侧陈旧检查）。
            let owned = model2
                .borrow()
                .tabs
                .get(idx)
                .is_some_and(|t| t.payload.md_wy.as_ref() == Some(&wy));
            let current = owned && wy.update(cx, |w, _| w.begin_install(seq));
            if !current {
                // 代号已换代 / 实体已易主（换源、重喂、切走重建）→ 本结果作废；清掉
                // 本代号的在途标记（不误标 Failed——新装配会接管）。
                // 关键：只清属于本代号的 `pending_full`；若新整篇装配已挂新代号标记，
                // 旧 early 晚到不得把它清掉（否则新任务悬空/增量桥错位）。
                if let Some(t) = model2.borrow_mut().tabs.get_mut(idx)
                    && t.payload.md_wy_install.early.as_ref()
                        == Some(&MdWyEarly::Pending {
                            seq,
                            edit_version: ver,
                        })
                {
                    t.payload.md_wy_install.early = None;
                    if t.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                        t.payload.md_wy_install.pending_full = None;
                    }
                }
                return;
            }
            match result {
                // 守卫 3：未编辑 → 带滚动锚换入全文。
                Ok(result) if model2.borrow().tabs[idx].payload.edit_version == ver => {
                    md_wy_install_full_swap(&model2, idx, &wy, result, seq, cx);
                }
                Ok(_) => {
                    // 已编辑：丢弃整篇结果（sync 自愈/重喂链路接管），复位在途标记
                    //（EOF 收尾不再指望它，走既有收尾兜底）。整体装配已收尾 → 清在途。
                    let mut m = model2.borrow_mut();
                    let t = &mut m.tabs[idx];
                    t.payload.md_wy_install.early = None;
                    if t.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                        t.payload.md_wy_install.pending_full = None;
                    }
                    drop(m);
                    // 已编辑分支：`finish_install(seq)` 顺带置 `loaded=true` 属良性放宽——
                    // 早装 prefix 已把内容挂上（loaded 本已 true），此处只清「在途」；即
                    // 便无 prefix，后续 `feed_full_rope` 即时重喂会真正装上，不再重复置位。
                    wy.update(cx, |w, _| w.finish_install(seq));
                    // 在途期间被合并的编辑快照：本任务因已编辑而作废，立即只启动一次最新快照
                    // 的 follow-up（单飞：不并发第二个整篇解析）。
                    md_wy_launch_pending_followup(&model2, &wy, cx);
                }
                Err(_) => {
                    // 读盘/解析失败：置 Failed，EOF 收尾回退走既有整篇装配兜底——*前提是
                    // EOF 尚未发生*（早装 Pending 已让位时 EOF 不会跑兜底 install）。
                    // 因此这里**即时兜底**：以当前编辑区 Rope（O(1) COW 快照）异步整篇
                    // 重喂，两种时序都不让右栏卡在占位：
                    //   - EOF 已过（早装 Pending 时让位）→ 本重喂落地装出预览；
                    //   - EOF 未过 → EOF 的 `md_wy_invalidate_async` 会作废本在途重喂，
                    //     EOF 兜底整篇装配接管（无双 install、不装陈旧）。
                    {
                        let mut m = model2.borrow_mut();
                        let t = &mut m.tabs[idx];
                        // 仅当依旧命中本代号（期间无换代）才接管，否则交新装配。
                        t.payload.md_wy_install.early = Some(MdWyEarly::Failed);
                        if t.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                            t.payload.md_wy_install.pending_full = None;
                        }
                    }
                    // 失败信息收进 WyEditor（error 轴；随后重喂换代+清在途接管）。
                    wy.update(cx, |w, _| {
                        w.fail_install(seq, String::from("提前整篇解析失败"))
                    });
                    let rope = model2.borrow().tabs[idx]
                        .payload
                        .editor
                        .read(cx)
                        .rope()
                        .clone();
                    md_wy_feed_full_rope(&model2, idx, rope, cx);
                }
            }
        });
    })
    .detach();
    seq
}

/// Step3：整篇就绪后**带守卫换入全文**的落地函数（`md_wy_spawn_early_install` 完成
/// 回调与测试共用）。换入前抓当前顶行 `src_line`（prefix 帧；帧未就绪则 `None` 跳过），
/// `install_open` 后经 `set_scroll_target` 由元素 prepaint（`advance_pending_scroll`）
/// 逐帧重钉宿主偏移——prefix→全文**视觉不跳**；随后置 `md_wy_early = Done`、清
/// `md_wy_pending_full`（整篇已装 → 增量桥恢复逐键）。`seq` = 本次整篇装配代号，
/// 收尾时 [`WyEditor::finish_install`]（清在途/失败 + 置 loaded）。
pub fn md_wy_install_full_swap<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    wy: &Entity<WyEditor>,
    result: WyOpenResult,
    seq: usize,
    cx: &mut Context<H>,
) {
    let anchor = wy.read(cx).top_source_line();
    wy.update(cx, |ed, _| {
        ed.install_open(result);
        ed.finish_install(seq);
    });
    if let Some(sl) = anchor {
        wy.update(cx, |ed, _| ed.set_scroll_target(sl));
    }
    {
        let mut m = model.borrow_mut();
        if let Some(tab) = m.tabs.get_mut(idx) {
            tab.payload.md_wy_install.early = Some(MdWyEarly::Done);
            if tab.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                tab.payload.md_wy_install.pending_full = None;
            }
        }
        m.search_scan = None; // md_wy 全文换装 → 搜索缓存失效
    }
    // 全文已装：若大 md 默认 live2 pending 且 EOF 已就绪 + 长度相等 → 触发最终安装。
    crate::live::try_install_pending_live_from_md_wy(model, idx, cx);
    // 无 pending / 非 live 场景（如 pending 已取消后 early 全文晚到）：若源码已不 loading
    // 且 md_wy 长度与当前源码失配（打开期间磁盘变化等）→ 以最新源码全文受守卫重喂。
    md_wy_reconcile_non_pending(model, idx, cx);
    // 若全文换装期间仍有合并下的更新快照（且 reconcile 未直接重喂），补一次 follow-up。
    md_wy_launch_pending_followup(model, wy, cx);
    cx.notify();
}

/// 无 pending / 非 live 场景的右栏长度/就绪对账兜底（EOF 收尾与 early 全文换入后调用）：
/// 当源码已不在 loading、无 pending 且 `!live_edit`、`preview_on` 且存在 `md_wy` 时：
/// - 任意文本 tab（Markdown / 纯文本）：`md_wy` 未 loaded（如 loading_lock 期间建的空壳）
///   或已 loaded 但与编辑区 rope 长度不一致 → 清 early/pending_full 并以当前编辑区全文
///   Rope 重喂（大内容走后台异步装配）；
/// - `md_wy` 装配中 / pending 在途 / live 激活 / 只读阅读器 → 让路给现有安装/重喂链路，
///   避免重复解析/循环。
pub fn md_wy_reconcile_non_pending<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    cx: &mut Context<H>,
) {
    let (need_feed, rope) = {
        let mut m = model.borrow_mut();
        let Some(tab) = m.tabs.get_mut(idx) else {
            return;
        };
        if tab.payload.loading_lock
            || tab.live_open_pending.is_some()
            || tab.live_edit
            || !tab.payload.preview_on
            || tab.payload.reader.is_reader()
            || tab.payload.readonly_preview
        {
            return;
        }
        let Some(wy) = tab.payload.md_wy.clone() else {
            return;
        };
        let (loaded, loading, wy_len) = {
            let w = wy.read(cx);
            (w.is_loaded(), w.is_loading(), w.len())
        };
        if loading
            || matches!(
                tab.payload.md_wy_install.early,
                Some(MdWyEarly::Pending { .. })
            )
            || tab.payload.md_wy_install.pending_full.is_some()
        {
            return;
        }
        let source_len = tab.payload.editor.read(cx).rope().len();
        if loaded && wy_len == source_len {
            return;
        }
        tab.payload.md_wy_install.early = None;
        tab.payload.md_wy_install.pending_full = None;
        tab.payload.md_wy_install.pending_full_rope = None;
        (true, tab.payload.editor.read(cx).rope().clone())
    };
    if need_feed {
        md_wy_feed_full_rope(model, idx, rope, cx);
    }
}

/// Step3：大文档 md「首块 prefix 首装」——首块挂载（`apply_open_chunk`）后即后台
/// `open_from_rope(prefix)` 并 install（`loaded=true`，首屏立刻真内容），并置
/// `md_wy_pending_full=(full_seq, prefix_len)`「整篇在途」；整篇（[`md_wy_spawn_early_install`]）
/// 就绪后带守卫换入全文。**prefix 来源 = 首块挂载时编辑区 rope 快照**（O(1) COW，
/// 与编辑器同值同归一化）→ 增量桥在 prefix 上按编辑区坐标天然对齐；不用磁盘首读
/// 字节（避免归一化口径分叉——同一份首块文本，磁盘读与编辑器 rope 理论上逐字节
/// 一致，但快照零风险且零拷贝）。
///
/// 完成守卫（任一不满足即丢弃，不装错、不降级）：
///   1) tab 归属：`md_wy` 仍指向 `wy`；
///   2) 装配代号：`wy.install_state.seq` 仍 == `full_seq`（与整篇**同代号**，两者互不废
///      对方；期间换源/重喂/编辑 → 代号换代皆弃；代号检查收敛进
///      [`WyEditor::begin_install`]，语义 = 原宿主 `seq == full_seq`）；
///   3) **整篇未先装**：`md_wy_early` 非 `Done`（整篇若已先到，prefix 再装会把全文
///      退回首屏——严禁降级）；
///   4) **未编辑**：`edit_version == 启动时版本`（已编辑 → prefix 快照已过期，交给
///      shell `sync` 自愈/重喂链路接管）。
pub fn md_wy_spawn_prefix_install<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    prefix: Rope,
    full_seq: usize,
    cx: &mut Context<H>,
) {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return;
    };
    let ver = model.borrow().tabs[idx].payload.edit_version;
    let prefix_len = prefix.len();
    let model2 = model.clone();
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { markdown_wysiwyg::WyEditor::open_from_rope(prefix) })
            .await;
        let _ = this.update(cx, |_this, cx| {
            // 后台完成期间可能关闭/重排 tab：按 md_wy 实体定位当前下标。
            let Some(idx) = model2
                .borrow()
                .tabs
                .iter()
                .position(|t| t.payload.md_wy.as_ref() == Some(&wy))
            else {
                return;
            };
            let mut m = model2.borrow_mut();
            let Some(tab) = m.tabs.get_mut(idx) else {
                return;
            };
            // 守卫 1：归属换代 → 丢弃（新装配接管）；守卫 3/4 为纯读，先于代号检查——
            // 与原实现「代号先查」在可观测结果上等价（任一返回即不装机），且避免
            // 在整篇已装/已编辑时无谓触碰 WyEditor 在途标志。
            if tab.payload.md_wy.as_ref() != Some(&wy) {
                return; // 归属换代 → 丢弃（新装配接管）
            }
            if matches!(tab.payload.md_wy_install.early, Some(MdWyEarly::Done)) {
                return; // 整篇已先装：不降级回 prefix
            }
            if tab.payload.edit_version != ver {
                return; // 已编辑：prefix 快照已过期，sync 重喂接管
            }
            drop(m);
            // 守卫 2：装配代号陈旧世序（→ WyEditor 侧）。陈旧 → 丢弃（新装配接管）。
            let current = wy.update(cx, |w, _| w.begin_install(full_seq));
            if !current {
                return;
            }
            wy.update(cx, |ed, _| {
                ed.install_open(result);
                ed.finish_install(full_seq);
            });
            let mut m = model2.borrow_mut();
            if let Some(tab) = m.tabs.get_mut(idx) {
                tab.payload.md_wy_install.pending_full = Some((full_seq, prefix_len));
                cx.notify();
            }
            m.search_scan = None; // md_wy prefix 首装 → 搜索缓存失效
        });
    })
    .detach();
}

/// Step3：整篇重喂的 **Rope 版**（`md_wy_feed_full` 同语义）：以**当前编辑区 Rope**
/// （O(1) COW 快照）异步重喂全文——pending_full 期间（预览=prefix ≠ 编辑区）用户编辑
/// 时增量桥坐标会错位，由 shell `sync::on_editor_edited` 调用本函数把预览重拉回「== 编辑
/// 区」，随后退化逐键增量。小 rope 同步装、大 rope 后台 parse，均带装配代号守卫；
/// 异步在途期间置 `md_wy_pending_full`（禁止对旧内容增量）。装配代号与在途标志收进
/// WyEditor（[`WyEditor::begin_install`]）。
pub fn md_wy_feed_full_rope<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    idx: usize,
    rope: Rope,
    cx: &mut Context<H>,
) {
    let Some(wy) = model
        .borrow()
        .tabs
        .get(idx)
        .and_then(|t| t.payload.md_wy.clone())
    else {
        return;
    };
    // 单飞/合并（大 rope）：已有整篇解析在途（异步整篇装配 loading，或 early/prefix
    // 整篇仍在途）时**不**再递增 seq / spawn 新任务，只记录最新待重喂快照；在途任务
    // 结束回调再启动一次最新快照的 follow-up。小 rope 保留同步语义（即时装好）。
    if rope.len() >= MD_WY_ASYNC_INSTALL_MIN_BYTES {
        let in_flight = {
            let m = model.borrow();
            let Some(tab) = m.tabs.get(idx) else {
                return;
            };
            tab.payload.md_wy_install.pending_full.is_some()
                && (wy.read(cx).is_loading()
                    || matches!(
                        tab.payload.md_wy_install.early,
                        Some(MdWyEarly::Pending { .. })
                    ))
        };
        if in_flight {
            if let Some(t) = model.borrow_mut().tabs.get_mut(idx) {
                t.payload.md_wy_install.pending_full_rope = Some(rope);
            }
            return;
        }
    }
    let seq = wy.update(cx, |w, _| {
        let s = w.next_install_seq();
        w.begin_install(s);
        s
    });
    if rope.len() < MD_WY_ASYNC_INSTALL_MIN_BYTES {
        // 同步小整篇：装好后预览 == 编辑区 → 解除在途标记（并清任何合并快照）。
        wy.update(cx, |w, _| {
            w.install_open(markdown_wysiwyg::WyEditor::open_from_rope(rope));
            w.finish_install(seq);
        });
        {
            let mut m = model.borrow_mut();
            if let Some(t) = m.tabs.get_mut(idx) {
                t.payload.md_wy_install.pending_full = None;
                t.payload.md_wy_install.pending_full_rope = None;
            }
            m.search_scan = None; // md_wy 整篇 Rope 换源 → 搜索缓存失效
        }
        crate::live::try_install_pending_live_from_md_wy(model, idx, cx);
        return;
    }
    {
        let mut m = model.borrow_mut();
        if let Some(t) = m.tabs.get_mut(idx) {
            t.payload.md_wy_install.pending_full = Some((seq, 0));
            // 新整篇任务取代旧待重喂快照（避免旧快照在完成后再触发一次多余 follow-up）。
            t.payload.md_wy_install.pending_full_rope = None;
        }
    }
    MD_WY_FULL_ROPE_ASYNC_SPAWNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    md_wy_spawn_async_install_rope(model, idx, wy, rope, seq, cx);
}

/// Step3：`md_wy_feed_full` 的后台装配（Str 版）。完成回调两层守卫，任一不满足即丢弃
/// 结果（不装错、不泄漏）：
///   1) **tab 归属**：该 tab 的 `md_wy` 仍指向 `wy`（未关闭 / 未重建实体 / 未切走）；
///   2) **装配代号**：`wy.install_state.seq` 仍 == `seq`（期间又有新装配 / 同步喂源 /
///      换源 → 旧装配作废，不装陈旧整篇；代号检查收敛进 [`WyEditor::begin_install`]）。
///
/// 满足才 `install_open` 并 [`WyEditor::finish_install`] 清在途。整篇 O(n) 解析
/// （`Doc::open` + 派生标记计数）在 `background_executor`，UI 只做 O(1) 快照 + 完成
/// 回调里的 `install_open`（对齐 toggle ON 的既有异步通道）。
fn md_wy_spawn_async_install<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    _tab_idx: usize,
    wy: Entity<WyEditor>,
    content: SharedString,
    seq: usize,
    cx: &mut Context<H>,
) {
    let model2 = model.clone();
    let wy_install = wy;
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { markdown_wysiwyg::WyEditor::open_from_str(content) })
            .await;
        let _ = this.update(cx, |_this, cx| {
            // 1) tab 归属守卫：按 md_wy 实体重新定位当前下标（后台期间可能关闭前序
            // tab / 重排；旧 idx 可能指向别的 tab，绝不能按旧 idx 读写）。实体已不在
            // （切走/关闭/重建）→ 直接丢弃，不触碰其它 tab 的标记。
            let Some(tab_idx) = model2
                .borrow()
                .tabs
                .iter()
                .position(|t| t.payload.md_wy.as_ref() == Some(&wy_install))
            else {
                return;
            };
            // 2) 装配代号陈旧世序（→ WyEditor 侧）：仍是最新代号才落盘。
            let current = wy_install.update(cx, |w, _| w.begin_install(seq));
            if current {
                wy_install.update(cx, |ed, _| {
                    ed.install_open(result);
                    ed.finish_install(seq);
                });
                {
                    let mut m = model2.borrow_mut();
                    if let Some(tab) = m.tabs.get_mut(tab_idx) {
                        // Step3：异步整篇落地 → 预览已 == 目标，解除在途标记（增量桥恢复）。
                        if tab.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                            tab.payload.md_wy_install.pending_full = None;
                        }
                    }
                    m.search_scan = None; // md_wy 异步整篇（Str）装好 → 搜索缓存失效
                }
                crate::live::try_install_pending_live_from_md_wy(&model2, tab_idx, cx);
                cx.notify();
                md_wy_launch_pending_followup(&model2, &wy_install, cx);
            } else {
                // 守卫不通过（换代后结果被丢弃）：若 pending_full 仍挂本代号则清掉悬空
                // 标记；已换新代号则保留新标记。
                let cleared = {
                    let mut m = model2.borrow_mut();
                    match m.tabs.get_mut(tab_idx) {
                        Some(tab)
                            if tab
                                .payload
                                .md_wy_install
                                .pending_full
                                .is_some_and(|(s, _)| s == seq) =>
                        {
                            tab.payload.md_wy_install.pending_full = None;
                            true
                        }
                        _ => false,
                    }
                };
                if cleared {
                    md_wy_launch_pending_followup(&model2, &wy_install, cx);
                }
            }
        });
    })
    .detach();
}

/// Step3：`md_wy_feed_full_rope` 的后台装配（Rope 版，守卫/落地同
/// [`md_wy_spawn_async_install`]；成功后清 pending_full 与在途）。
fn md_wy_spawn_async_install_rope<H: 'static>(
    model: &Rc<RefCell<AppModel>>,
    _tab_idx: usize,
    wy: Entity<WyEditor>,
    rope: Rope,
    seq: usize,
    cx: &mut Context<H>,
) {
    let model2 = model.clone();
    let wy_install = wy;
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { markdown_wysiwyg::WyEditor::open_from_rope(rope) })
            .await;
        let _ = this.update(cx, |_this, cx| {
            // 1) tab 归属守卫：按 md_wy 实体重新定位当前下标（后台期间可能关闭前序
            // tab / 重排；旧 idx 可能指向别的 tab，绝不能按旧 idx 读写）。
            let Some(tab_idx) = model2
                .borrow()
                .tabs
                .iter()
                .position(|t| t.payload.md_wy.as_ref() == Some(&wy_install))
            else {
                return;
            };
            // 2) 装配代号陈旧世序（→ WyEditor 侧）：仍是最新代号才落盘。
            let current = wy_install.update(cx, |w, _| w.begin_install(seq));
            if current {
                wy_install.update(cx, |ed, _| {
                    ed.install_open(result);
                    ed.finish_install(seq);
                });
                {
                    let mut m = model2.borrow_mut();
                    if let Some(tab) = m.tabs.get_mut(tab_idx) {
                        if tab.payload.md_wy_install.pending_full.is_some_and(|(s, _)| s == seq) {
                            tab.payload.md_wy_install.pending_full = None;
                        }
                    }
                    m.search_scan = None; // md_wy 异步整篇（Rope）装好 → 搜索缓存失效
                }
                crate::live::try_install_pending_live_from_md_wy(&model2, tab_idx, cx);
                cx.notify();
                // 在途期间被合并的编辑快照：只启动一次最新快照的 follow-up。
                md_wy_launch_pending_followup(&model2, &wy_install, cx);
            } else {
                // 守卫不通过（切走/关闭/换代）→ 若仍挂本代号则清空悬空标记；已换新代号保留。
                let cleared = {
                    let mut m = model2.borrow_mut();
                    match m.tabs.get_mut(tab_idx) {
                        Some(tab)
                            if tab
                                .payload
                                .md_wy_install
                                .pending_full
                                .is_some_and(|(s, _)| s == seq) =>
                        {
                            tab.payload.md_wy_install.pending_full = None;
                            true
                        }
                        _ => false,
                    }
                };
                if cleared {
                    md_wy_launch_pending_followup(&model2, &wy_install, cx);
                }
            }
        });
    })
    .detach();
}
