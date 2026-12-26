//! 多窗口角色与窗口集合（C1a）：以窗口 ID 为主键记录 `EditorApp` 窗口的弱实体句柄、
//! 窗口句柄与角色（主窗口 / 拖出拆分 / 专用媒体窗口），替代旧 `is_detached`/`session_persist`
//! 布尔对与注册表元组列表。纯数据、不接收 `cx`、不持强引用；跨窗遍历取 [`WindowSet::snapshot`]。

use gpui::{AnyWindowHandle, EntityId, WeakEntity, WindowId};

use super::EditorApp;

/// 窗口角色（三构造器逐一对应，值语义与旧 `(is_detached, session_persist)` 等价）：
/// - `Primary`：首个主窗口（旧 `is_detached=false, session_persist=true`），拖出选项卡=拆新窗。
/// - `Detached`：拖出拆分的独立文件窗口（旧 `is_detached=true, session_persist=false`），
///   拖出选项卡=还原回主窗口；无主窗口时允许自转正为 `Primary`。
/// - `Media`：专用媒体窗口（旧 `is_detached=false, session_persist=false`），普通拖拽语义
///   （非 `Detached`），但**不得**被当作主窗口选中或自转正。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowRole {
    Primary,
    Detached,
    Media,
}

/// 注册表单条：弱实体句柄（不续命）+ 窗口句柄 + 角色。
#[derive(Clone)]
pub struct WindowEntry {
    pub weak: WeakEntity<EditorApp>,
    pub handle: AnyWindowHandle,
    pub role: WindowRole,
}

/// 所有 `EditorApp` 窗口的纯数据集合（按窗口 id 去重、保持注册顺序）。
#[derive(Default)]
pub struct WindowSet {
    entries: Vec<WindowEntry>,
}

impl WindowSet {
    /// 登记一个窗口：同 `handle.window_id()` 已存在则原地替换（防重复登记），否则追加。
    pub fn register(&mut self, weak: WeakEntity<EditorApp>, handle: AnyWindowHandle, role: WindowRole) {
        let window_id = handle.window_id();
        if let Some(entry) = self.entries.iter_mut().find(|e| e.handle.window_id() == window_id) {
            entry.weak = weak;
            entry.handle = handle;
            entry.role = role;
        } else {
            self.entries.push(WindowEntry { weak, handle, role });
        }
    }

    /// 按窗口 id 移除条目（显式关闭/清理用）；不存在返回 `None`。
    pub fn remove_window(&mut self, window_id: WindowId) -> Option<WindowEntry> {
        let idx = self
            .entries
            .iter()
            .position(|e| e.handle.window_id() == window_id)?;
        Some(self.entries.remove(idx))
    }

    /// 按实体 id 更新角色（如 detached 自转正为 primary）；返回是否有条目被改动。
    pub fn set_role_by_entity(&mut self, entity_id: EntityId, role: WindowRole) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if entry.weak.entity_id() == entity_id && entry.role != role {
                entry.role = role;
                changed = true;
            }
        }
        changed
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, WindowEntry> {
        self.entries.iter()
    }

    /// 轻量快照（Vec 克隆）：避免跨窗 `entity.update` 期间持有全局注册表借用。
    pub fn snapshot(&self) -> Vec<WindowEntry> {
        self.entries.clone()
    }

    /// 清理弱句柄已失效（实体已释放）的条目。
    pub fn retain_weak(&mut self) {
        self.entries.retain(|e| e.weak.upgrade().is_some());
    }

    /// 首个主窗口条目（按注册顺序）。
    pub fn primary(&self) -> Option<&WindowEntry> {
        self.entries.iter().find(|e| e.role == WindowRole::Primary)
    }

    /// 最近创建的独立文件窗口条目（注册逆序；C1b 关闭/转正流程会用）。
    #[allow(dead_code)]
    pub fn latest_detached(&self) -> Option<&WindowEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.role == WindowRole::Detached)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_set_and_missing_lookups() {
        let mut set = WindowSet::default();
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert!(set.primary().is_none());
        assert!(set.latest_detached().is_none());
        assert!(set.remove_window(WindowId::from(0u64)).is_none());
        assert!(!set.set_role_by_entity(EntityId::from(0u64), WindowRole::Primary));
        assert!(set.snapshot().is_empty());
        set.retain_weak();
        assert!(set.is_empty());
    }
}
