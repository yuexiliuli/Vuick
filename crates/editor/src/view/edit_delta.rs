//! 编辑增量失效描述（B1a：`hl_dirty` 强类型化；B1b：统一编辑提交增量）。

/// 最近一次编辑对语法高亮的影响范围：编辑前最小受影响行、编辑后首个未变尾部行、
/// 净行增量。由编辑/撤销/重做写、`build_rows` 取走喂给 [`crate::editor::highlight::Highlighter::set_dirty`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HlDirty {
    pub(super) min_row: usize,
    pub(super) tail_new: usize,
    pub(super) delta: i64,
}

impl HlDirty {
    /// 适配 `Highlighter::set_dirty(Option<(usize, usize, i64)>)` 的旧元组形态。
    pub(super) fn as_tuple(self) -> (usize, usize, i64) {
        (self.min_row, self.tail_new, self.delta)
    }
}

/// 一次编辑（或一批合并后的编辑）的显式行级增量描述。所有字段由调用方直接给出，
/// 不做大文本重扫：`first_old`/`last_old` 为编辑前受影响行闭区间、`new_rows` 为替换
/// 文本行数（`>= 1`）、`edits` 为构成该增量的编辑次数（`!= 1` 时高亮回落整段重解析）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EditDelta {
    pub(super) first_old: usize,
    pub(super) last_old: usize,
    pub(super) new_rows: usize,
    pub(super) edits: usize,
}

impl EditDelta {
    /// 单次编辑增量（`edits = 1`）。
    pub(super) fn new(first_old: usize, last_old: usize, new_rows: usize) -> Self {
        debug_assert!(new_rows >= 1);
        Self {
            first_old,
            last_old,
            new_rows,
            edits: 1,
        }
    }

    /// 新文在受影响包络内的换行数（= 新文行数 − 1）。
    pub(super) fn insert_lines(self) -> usize {
        self.new_rows.saturating_sub(1)
    }

    /// 净行增量（新行数 − 旧行数）。
    pub(super) fn line_delta(self) -> i64 {
        let removed_rows = self.last_old.saturating_sub(self.first_old) + 1;
        self.new_rows as i64 - removed_rows as i64
    }

    /// 编辑后首个未变尾部行（`first_old + new_rows`，饱和防溢出）。
    pub(super) fn tail_new(self) -> usize {
        self.first_old.saturating_add(self.new_rows)
    }

    /// 仅单次编辑可精确表示高亮增量；多次编辑合并（`edits != 1`）返回 `None`
    /// （编辑器槽留空走整段重解析回落）。
    pub(super) fn to_hl_dirty(self) -> Option<HlDirty> {
        if self.edits != 1 {
            return None;
        }
        Some(HlDirty {
            min_row: self.first_old,
            tail_new: self.tail_new(),
            delta: self.line_delta(),
        })
    }
}

/// 行结构提交后的换行段表失效策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WrapPolicy {
    /// 常规路径：按需 `wrap_sync_after_rows`（O(可视行) 估计重建）。
    Normal,
    /// 大档快路径：只做 O(1) `set_total` + `mark_edit` 恒等占位，不做估计重建。
    FastIdentity,
    /// 不动换行段表。
    Skip,
}

/// 一次编辑提交的派生状态副作用开关。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EditEffects {
    pub(super) publish_hl: bool,
    pub(super) wrap: WrapPolicy,
}

/// 编辑 mutation 前的快照（供 [`EditDelta`] 提交判断行/可视行是否变化）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EditOrigin {
    pub(super) prev_rows: usize,
    pub(super) visual_before: usize,
}

#[cfg(test)]
mod tests {
    use super::{EditDelta, EditEffects, EditOrigin, HlDirty, WrapPolicy};

    fn delta(first_old: usize, last_old: usize, new_rows: usize) -> EditDelta {
        EditDelta::new(first_old, last_old, new_rows)
    }

    #[test]
    fn empty_line_insert_stays_single_row() {
        let d = delta(0, 0, 1);
        assert_eq!(d.insert_lines(), 0);
        assert_eq!(d.line_delta(), 0);
        assert_eq!(d.tail_new(), 1);
        assert_eq!(d.to_hl_dirty().unwrap().as_tuple(), (0, 1, 0));
    }

    #[test]
    fn single_line_replace_has_zero_line_delta() {
        let d = delta(5, 5, 1);
        assert_eq!(d.insert_lines(), 0);
        assert_eq!(d.line_delta(), 0);
        assert_eq!(d.tail_new(), 6);
    }

    #[test]
    fn multiline_insert_and_newline_plus_one() {
        let multiline = delta(2, 2, 4);
        assert_eq!(multiline.insert_lines(), 3);
        assert_eq!(multiline.line_delta(), 3);
        assert_eq!(multiline.tail_new(), 6);
        assert_eq!(multiline.to_hl_dirty().unwrap().as_tuple(), (2, 6, 3));

        let plus_one = delta(3, 3, 2);
        assert_eq!(plus_one.insert_lines(), 1);
        assert_eq!(plus_one.line_delta(), 1);
        assert_eq!(plus_one.tail_new(), 5);
        assert_eq!(plus_one.to_hl_dirty().unwrap().as_tuple(), (3, 5, 1));
    }

    #[test]
    fn first_line_last_line_and_eof_positions() {
        let first = delta(0, 0, 3);
        assert_eq!(first.insert_lines(), 2);
        assert_eq!(first.line_delta(), 2);
        assert_eq!(first.tail_new(), 3);

        let last = delta(99, 99, 1);
        assert_eq!(last.insert_lines(), 0);
        assert_eq!(last.line_delta(), 0);
        assert_eq!(last.tail_new(), 100);

        let eof_delete = delta(0, 9, 1);
        assert_eq!(eof_delete.insert_lines(), 0);
        assert_eq!(eof_delete.line_delta(), -9);
        assert_eq!(eof_delete.tail_new(), 1);
        assert_eq!(eof_delete.to_hl_dirty().unwrap().as_tuple(), (0, 1, -9));
    }

    #[test]
    fn line_delta_increase_delete_and_zero() {
        let increase = delta(1, 2, 5);
        assert_eq!(increase.line_delta(), 3);

        let delete = delta(4, 7, 2);
        assert_eq!(delete.line_delta(), -2);

        let same = delta(4, 6, 3);
        assert_eq!(same.line_delta(), 0);
    }

    #[test]
    fn tail_new_saturates_at_max() {
        let d = delta(usize::MAX, usize::MAX, 2);
        assert_eq!(d.tail_new(), usize::MAX);
        assert_eq!(d.to_hl_dirty().unwrap().tail_new, usize::MAX);
    }

    #[test]
    fn to_hl_dirty_some_only_for_single_edit() {
        let single = delta(2, 4, 3);
        assert_eq!(
            single.to_hl_dirty(),
            Some(HlDirty {
                min_row: 2,
                tail_new: 5,
                delta: 0,
            })
        );

        let multi = EditDelta {
            first_old: 2,
            last_old: 4,
            new_rows: 3,
            edits: 2,
        };
        assert_eq!(multi.to_hl_dirty(), None);
    }

    #[test]
    fn hl_dirty_as_tuple() {
        let d = HlDirty {
            min_row: 7,
            tail_new: 12,
            delta: 3,
        };
        assert_eq!(d.as_tuple(), (7, 12, 3));
    }

    #[test]
    fn effects_and_origin_are_constructible() {
        assert_eq!(
            EditEffects {
                publish_hl: true,
                wrap: WrapPolicy::Normal,
            },
            EditEffects {
                publish_hl: true,
                wrap: WrapPolicy::Normal,
            }
        );
        assert_eq!(
            EditOrigin {
                prev_rows: 10,
                visual_before: 8,
            },
            EditOrigin {
                prev_rows: 10,
                visual_before: 8,
            }
        );
        let _ = WrapPolicy::FastIdentity;
        let _ = WrapPolicy::Skip;
    }
}
