//! 文本输入 / IME：`EntityInputHandler` 实现（经 `EditorElement::paint` 里的
//! `window.handle_input` 挂钩）+ `paste_text` 程序化粘贴。
//!
//! IME 状态机本体已收敛到 `ime`（M2.5 双份合一，按 byte 计算）：本文件只
//! 实现 [`ImeTextHost`] 适配层（byte 语义、rope 支撑的 O(log n) UTF-16 换算、经
//! `insert_edit` 落地 + undo 意图）+ 编辑器专属几何（组合窗口定位/点命中）。

use std::ops::Range;

use gpui::{
    Bounds, ClipboardItem, Context, EntityInputHandler, Pixels, Point, TextInputConfiguration,
    UTF16Selection, Window, point, px, size,
};

use crate::editor::Edit;
use crate::editor::Selection;
use crate::editor::undo::EditIntent;
use crate::editor::view::{CARET_WIDTH_PX, CodeEditor, EditorEvent};
use ime::{self, ImeTextHost};

impl CodeEditor {
    /// 在选区处粘贴（归一化 CRLF→LF；程序化/应用侧调用）。
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.insert_edit(self.selection.range(), &normalized, EditIntent::Atomic, cx);
    }
}

// -------------------------------------------------------------------------
// IME / 文本输入
// -------------------------------------------------------------------------

/// 共享 IME 状态机的 byte 语义宿主适配层：编辑器内部坐标本来就是 byte，
/// UTF-16 换算走 rope（O(log n)），编辑落地经 `insert_edit`（携带 undo 意图）。
impl ImeTextHost for CodeEditor {
    fn len_utf16(&self) -> usize {
        self.buffer.len_utf16()
    }

    fn byte_to_utf16(&self, byte: usize) -> usize {
        self.buffer.byte_to_utf16(byte)
    }

    fn utf16_to_byte(&self, offset_utf16: usize) -> usize {
        self.buffer.utf16_to_byte(offset_utf16)
    }

    fn text_in_bytes(&self, range: Range<usize>) -> Option<String> {
        Some(self.buffer.text_in_range(range).to_string())
    }

    fn selection_bytes(&self) -> Range<usize> {
        self.selection.range()
    }

    fn selection_reversed(&self) -> bool {
        self.selection.reversed()
    }

    fn set_selection_bytes(&mut self, range: Range<usize>) {
        self.selection = Selection::from_range(range.start, range.end);
        // IME/平台显式改选区 → 同步查找锚点。
        self.sync_find_anchor_from_selection();
        self.caret.kick();
    }

    fn marked_bytes(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    fn set_marked_bytes(&mut self, range: Option<Range<usize>>) {
        let ended = range.is_none();
        self.marked_range = range;
        if ended {
            // marked 清空 = 组合结束（提交/取消/unmark）：组合锚定与截断深度复位，
            // 防下一组合跳过锚定（提交/取消路径已自行 truncate；unmark 无缓冲回滚 →
            // 组合期间逐条 Atomic 保留可撤销 = 安全兜底，见 `clear_ime_compose`）。
            self.clear_ime_compose();
        }
    }

    fn apply_edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        intent: EditIntent,
        cx: &mut Context<Self>,
    ) {
        // 只读门：IME 组合更新/提交/取消直接接管 apply_edit_synced（绕过 insert_edit），
        // 必须在最前拦截；组合中切只读后同样不再落任何字符。
        if self.readonly {
            return;
        }
        // IME 宿主入口（`ime::replace` 唯一调用点）：`Atomic` = 组合更新（mark=true），
        // `Typing` = 直输/组合提交（mark=false）。组合期间每次更新逐条压栈（Atomic
        // 永不合并 = 安全兜底），组合提交/取消时截断回组合起点、重建/丢弃撤销单元。
        match intent {
            EditIntent::Atomic if text.is_empty() => {
                // 组合取消（`ime::replace` 空替换分支）：把组合内容删回组合前状态，
                // 不留撤销单元、清组合状态。
                self.cancel_ime_compose(range, cx);
            }
            EditIntent::Atomic => {
                if self.ime_compose_undo_depth.is_none() {
                    // 组合首条更新：先把组合前滞留 pending 落盘、锚定组合起点。
                    self.begin_ime_compose(range.clone());
                }
                self.insert_edit(range, text, intent, cx);
            }
            EditIntent::Typing if self.ime_compose_undo_depth.is_some() => {
                // 组合提交：接管为「整段组合 = 单一撤销单元」。
                self.commit_ime_compose(range, text, cx);
            }
            _ => self.insert_edit(range, text, intent, cx),
        }
    }
}

impl CodeEditor {
    /// 组合首条更新：把组合前滞留的未提交事务落盘（保证截断深度含组合前全部已输入
    /// 内容——否则首条 Atomic 的 `start_tx` 会把它并入组合段、组合提交截断时被误删），
    /// 再记录「已提交栈长」为截断深度 + 组合起点净编辑锚点，照常进编辑主链。
    fn begin_ime_compose(&mut self, range: Range<usize>) {
        self.undo.commit((self.selection.anchor, self.selection.head));
        self.ime_compose_undo_depth = Some(self.undo.committed_len());
        let old_text = self.buffer.text_in_range(range.clone()).to_string();
        self.ime_compose_anchor = Some((
            range.start,
            old_text,
            (self.selection.anchor, self.selection.head),
        ));
    }

    /// 组合提交：接管 `insert_edit` 的自动记录——应用最终替换 → 截断回组合起点 →
    /// 重建单条净 `Edit`（组合前被替换文本 → 最终提交文本）为「整段组合 = 一个撤销
    /// 单元」，并复刻 `insert_edit` 尾段（last_edit/选区/caret/查找失效/通知）。
    fn commit_ime_compose(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let Some(depth) = self.ime_compose_undo_depth else {
            // 防御：无组合状态却收到提交（异常时序）→ 走普通编辑主链。
            self.insert_edit(range, text, EditIntent::Typing, cx);
            return;
        };
        let anchor = self.ime_compose_anchor.take();
        // 应用最终替换（组合内容 → 提交文本；通常净零改动，因末次组合更新已是提交文本）。
        let edit = self.apply_edit_synced(range, text);
        let head = edit.inserted_range().end;
        // 截断回组合起点：丢弃组合期间逐条 Atomic 事务 + 滞留 pending。
        self.undo.truncate_to(depth);
        let (start, old_text, before_sel) = anchor.unwrap_or((
            edit.start,
            edit.old_text.clone().to_string(),
            (self.selection.anchor, self.selection.head),
        ));
        let net = Edit {
            start,
            old_text: old_text.into(),
            new_text: text.into(),
        };
        // 「整段组合 = 单一撤销单元」：Typing 意图、组合前选区、单条净编辑。
        self.undo.start_tx(EditIntent::Typing, before_sel);
        self.undo.push_edit(net);
        // 组合提交永不与后续打字合并（对齐 ui/input「IME 组合提交：各自独立一组」）。
        self.undo.set_cooperative(false);
        // last_edit 记**物理**提交替换区间（当前组合文本 → 提交文本），供预览增量
        // 同步；组合前锚点的净编辑区间只用于撤销单元（组合期间每次 Atomic 已把组合
        // 文本同步进预览，再按组合前区间重放会残留/重复组合文本）。
        self.last_edit = Some((edit.start, edit.replaced_range().end, head));
        self.selection.place(head);
        self.caret.kick();
        self.reveal_caret();
        self.find_edit_invalidate(cx);
        self.clear_ime_compose();
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    /// 组合取消（IME 空替换）：空替换把组合内容删回组合前状态（`ime::replace` 的
    /// 取消分支），截断回组合起点并清状态。组合前**替换了非空选区**时（`anchor.old_text`
    /// 非空），取消 = 对该选区的净删除——按 commit 路径同款姿势重建一条净删除撤销
    /// 单元，否则原选区文本被永久丢弃、undo 无处找回（对齐 WYSIWYG `finish` 的
    /// `text != pre_text` 守卫）。纯插入中取消（无净变更）不落单元。无组合状态时
    /// 退化为普通原子删除。
    fn cancel_ime_compose(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let Some(depth) = self.ime_compose_undo_depth else {
            self.insert_edit(range, "", EditIntent::Atomic, cx);
            return;
        };
        let anchor = self.ime_compose_anchor.take();
        // 应用取消替换（组合内容 → 空；先删组合文本，选区还原交给撤销单元，见下）。
        let edit = self.apply_edit_synced(range, "");
        let head = edit.inserted_range().end;
        // 截断回组合起点：丢弃组合期间逐条 Atomic 事务 + 滞留 pending。
        self.undo.truncate_to(depth);
        // last_edit 记**物理**取消区间（组合文本被删，供预览增量同步）。
        let old_end = edit.replaced_range().end;
        self.last_edit = Some((edit.start, old_end, head));
        // 组合前替换了非空选区 → 取消 = 对该选区的净删除，重建单一撤销单元
        // （对齐 commit 路径：Typing + 组合前选区 + 单条净 Edit + 永不合并），
        // 否则原选区文本被永久丢弃、undo 无处找回。纯插入中取消无净变更、不落单元。
        if let Some((start, old_text, before_sel)) = anchor
            && !old_text.is_empty()
        {
            let net = Edit {
                start,
                old_text: old_text.into(),
                new_text: "".into(),
            };
            self.undo.start_tx(EditIntent::Typing, before_sel);
            self.undo.push_edit(net);
            self.undo.set_cooperative(false);
        }
        self.selection.place(head);
        self.caret.kick();
        self.reveal_caret();
        self.find_edit_invalidate(cx);
        self.clear_ime_compose();
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }
}

impl EntityInputHandler for CodeEditor {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        true
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.len_utf16())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(ime::selected_text_range(self))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        ime::marked_text_range(self)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        ime::text_for_range(self, range_utf16)
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 提交/直输会结束一次 IME 组合：Windows 提交候选时只发
        // `replace_text_in_range(None, …)`（不调 unmark_text），共享核心在
        // 提交后清掉 marked_range——否则下一次组合会把已提交文本当成旧 marked
        // 区域再次替换（回归见 `editor::tests::view::ime_composition_*`）。
        ime::replace(self, range, text, None, false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `None` 区间 = 替换当前 marked（正在组合的）文本；没有任何 marked 时
        // 首个字符才落在普通选区上。`new_selected_range` 相对组合文本起点，
        // 语义与 AppKit setMarkedText 一致（见 `ime::replace`）。
        ime::replace(self, range_utf16, new_text, new_selected_range, true, cx);
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        ime::unmark(self);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let off = self
            .buffer
            .utf16_to_byte(range_utf16.start.min(self.buffer.len_utf16()));
        let row = self.buffer.line_of_offset(off);
        let byte_col = off - self.buffer.line_start(row);
        let lh = self.line_height.as_f32().max(1.);
        // 顶部与行高都在视觉空间：逻辑行先映射成视觉行再算 y（折叠体塌缩到首行）。
        let (top_abs, off_px) = self.abs_scroll_top();
        let vis = self.folds.visual_row(row);
        let y = (vis as f32 - top_abs as f32) * lh - off_px;
        // 字形真实宽度（IME 组合窗口/预选高亮定位不能再用等宽列近似，否则中文错位）。
        // Normal = 既有整行 row_layout；Long/Extreme = RowCumWidths 前缀宽索引
        // （`row_x_for_byte`，byte_col==0 快路径 0.0，不物化/不整行 shape）。
        let x_text = self
            .row_x_for_byte(window, row, byte_col)
            .unwrap_or_else(|| byte_col as f32 * self.char_width.as_f32().max(1.));
        let x = self.gutter_width_px.as_f32() + x_text - self.hscroll_px();
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(x),
                element_bounds.origin.y + px(y),
            ),
            size(px(CARET_WIDTH_PX), px(lh)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let local = point - self.element_bounds.origin;
        Some(
            self.buffer
                .byte_to_utf16(self.offset_at_point(local, window)),
        )
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        // 编辑器现状不在此处 notify（`set_selection_bytes` 已负责光标），保持原样。
        ime::set_selected_text_range(self, range_utf16);
    }

    fn paste(&mut self, item: ClipboardItem, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            self.insert_edit(self.selection.range(), &normalized, EditIntent::Atomic, cx);
        }
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration::default()
    }
}
