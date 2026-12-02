//! PDF 阅读器子模块：资源释放（关闭标签页/丢弃视图时 drop_image + 关闭 worker 文档）。
//! 纯搬移自 `view/open.rs`（K205），逻辑逐字不变。

use super::super::*;

impl PdfViewer {
    /// 释放所有已上传的 GPU 纹理（关闭标签页 / 丢弃视图时调用），关闭 worker 侧文档。
    pub fn release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 文档关闭/释放 → 先清进行中的切换轻过渡覆盖层（其图来自将被 drain 的槽位 Arc，
        // 随下方整批 take 转 pending_drops 下线，防覆盖层画到已 drop 的纹理）。槽位于下方
        // 整批 take，故最先执行。
        self.switch_overlay = None;
        let mut drops = std::mem::take(&mut self.pending_drops);
        for slot in self.slots.iter_mut() {
            if let Some(arc) = slot.cover.take() {
                drops.push(arc);
            }
            if let Some(arc) = slot.prev_cover.take() {
                drops.push(arc);
            }
            // D2 高倍过渡活基随文档释放一并回收（防显存/提交内存缓慢累积，K14）。
            slot.zoom_base.drain(..).for_each(|ts| drops.push(ts.image));
            slot.zoom_base_scale = 0.0;
            if let Some(arc) = slot.thumb.take() {
                drops.push(arc);
            }
            if let Some(arc) = slot.mid.take() {
                drops.push(arc);
            }
            if let Some(arc) = slot.prefetch_cover.take() {
                drops.push(arc);
            }
            for (_, ts) in slot.tiles.drain() {
                drops.push(ts.image);
            }
            slot.tile_bytes = 0;
        }
        for arc in drops {
            cx.drop_image(arc, Some(window));
        }
        if let Some(worker) = &self.worker
            && self.doc_id != 0
        {
            worker.close(self.doc_id);
            self.doc_id = 0;
        }
        // 文本层与选区随文档一起释放
        self.text_pages.clear();
        self.text_lru.clear();
        self.pending_text.clear();
        // 图片盒缓存与选中图片随文档一起释放
        self.image_pages.clear();
        self.image_lru.clear();
        self.pending_images.clear();
        self.selected_image = None;
        self.pending_thumb.clear();
        self.pending_mid.clear();
        self.pending_tiles.clear();
        self.pending_cover.clear();
        self.pending_prefetch_cover.clear();
        // 网格模式随文档释放复位到单列 + 清空网格缩略图/在途（防关闭后残留卡图引用）。
        self.grid_mode = false;
        self.clear_grid_resources();
        // 2026-12-02（K177）：关档/释放清网格入场阅读锚（文档已释放，锚无意义）。
        self.grid_entry_reading = None;
        // wave5：文档已释放 → 选中集随网格会话一并清空（防反向复用旧页码集合）。
        self.grid_selected.clear();
        self.grid_anchor = None;
        // wave8 评审 R1：关闭/释放时清「保持网格」待办位——防上一文档页操作残留的
        // `grid_hold_on_reload` 让**下一文档**加载时意外进入网格模式。
        self.grid_hold_on_reload = false;
        // L1/L2：大跳/停稳状态随文档释放复位（worker 侧 navigate_gen 已在 `worker.close` 内
        // 清掉，nav_gen 单调递增不碍复用——worker 采纳 max，旧世代永不误 drop 新请求）。
        self.jump_armed = false;
        self.jump_target = None;
        self.last_center_page = None;
        self.stop_small_frames = 0;
        // S1/S3：缩放手势状态随文档释放复位（`adjust_zoom` 置位、防抖到期清零）。
        self.zoom_armed = false;
        self.zoom_idle_frames = 0;
        // 网格**独立缩放**随文档释放复位（网格会话语义；同文档内存重载 `apply_loaded` 期间保持）。
        self.grid_zoom = 1.0;
        // Z2：缩放世代随文档释放复位（worker 镜像侧重置到 0，新档从 0 起）。
        self.zoom_epoch = 0;
        self.obs.prefetch_reqs = 0;
        self.obs.loading_placeholder_hits.set(0);
        self.obs.grid_placeholder_hits.set(0);
        self.pending_recolor = None;
        self.obs.recolor_scope.clear();
        self.obs.recolor_received.clear();
        self.tile_bytes = 0;
        // 快速态随文档释放复位：若 release 前处于 fast 态（`update_fast_flag` 置位、滚动骤停
        // 未及 EMA 衰减），不自清 `prev_fast`/`speed_state` 会让 `pump_still_needed` 的
        // `prev_fast` 分支恒真 → 自刷新泵 16ms 周期持续 `refresh_windows` + 强 `this: Entity`
        // 永不 drop（关闭标签页后的僵尸泵，P1-C10 H2）。复位到 Idle 同时保全
        // 「`prev_fast` ≡ `speed_state.is_fast()`」的派生布尔不变式（见 `update_fast_flag`）。
        self.prev_fast = false;
        self.speed_state = SpeedState::Idle;
        self.tile_pump_running = false;
        self.mid_lru.clear();
        self.sel_anchor = None;
        self.sel_active = None;
        self.selecting = false;
        self.sel_card = None;
        // 待保存状态随文档一起释放（关闭标签 = 放弃待存；磁盘从未被触碰）
        self.pending_annots.clear();
        self.undo_stack.clear();
        self.pending_page_ops = 0;
        self.focused_annot = None;
        // 检索随文档一起释放
        self.search_query.clear();
        self.search_matches.clear();
        self.search_pending = None;
    }
}
