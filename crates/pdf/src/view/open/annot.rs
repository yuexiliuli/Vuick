//! PDF 阅读器子模块：待保存模型（注释只进内存叠加层 + 撤销栈 + dirty 派生）。
//! 纯搬移自 `view/open.rs`（K205），逻辑逐字不变；可见性 `pub(crate)`→`pub(crate)`。

use super::super::*;

impl PdfViewer {
    // ---- 待保存模型（P1）：注释只进内存叠加层 + 页面操作内存级 + save() 才写盘 ----

    /// 追加一条**待保存**注释（只进内存叠加层 + 置脏；**零磁盘零重载**，`save()` 时才由
    /// worker 合并写盘）。`quads_pt` = 页内 PDF 点矩形 `[x0, y0, x1, y1]`（y 向上；每页
    /// 可传多个矩形即跨行选区）。
    pub fn add_annotation(
        &mut self,
        page_index: usize,
        kind: AnnotKind,
        quads_pt: Vec<[f32; 4]>,
        cx: &mut Context<Self>,
    ) {
        self.push_pending_annot(
            page_index,
            kind,
            quads_pt
                .into_iter()
                .map(|q| QuadPt {
                    x0: q[0],
                    y0: q[1],
                    x1: q[2],
                    y1: q[3],
                })
                .collect(),
            cx,
        );
    }
    /// 内部：把一条注释记入 pending + 撤销栈 + 置脏（页号越界 / 无几何 → 忽略）。零磁盘。
    pub(crate) fn push_pending_annot(
        &mut self,
        page_index: usize,
        kind: AnnotKind,
        quads_pt: Vec<QuadPt>,
        cx: &mut Context<Self>,
    ) {
        if page_index >= self.dims.len() {
            self.last_modify_error = Some(format!("页码越界：第 {page_index} 页"));
            return;
        }
        if quads_pt.is_empty() {
            return;
        }
        self.next_annot_id += 1;
        let annot = PendingAnnot {
            id: self.next_annot_id,
            page: page_index,
            kind,
            quads_pt,
        };
        self.pending_annots.push(annot.clone());
        self.undo_stack
            .push_back(UndoEntry::RemoveAnnot { id: annot.id });
        cx.notify();
    }
    /// 把一批注释（跨页选区）全部记入**待存**（Phase A 的批量落盘改为批量待存）：撤销栈
    /// 逐条记录、dirty 派生置真；**零磁盘零 reload**（叠加层渲染即时上屏）。
    pub(crate) fn submit_annotations(&mut self, items: Vec<AnnotateItem>, cx: &mut Context<Self>) {
        for item in items {
            self.push_pending_annot(item.page_index, item.kind, item.quads, cx);
        }
    }
    /// 是否有待保存修改（注释非空 || 页面操作计数非 0）。壳层关闭提示 / dirty 圆点用。
    pub fn is_dirty(&self) -> bool {
        !self.pending_annots.is_empty() || self.pending_page_ops != 0
    }
    /// 待存注释条数（测试 / 壳层断言）。
    pub fn pending_annot_count(&self) -> usize {
        self.pending_annots.len()
    }
    /// 当前「灰框」焦注释 id（右键「删除注释」用；None = 无）。
    pub fn focused_annot_id(&self) -> Option<u64> {
        self.focused_annot
    }
}
