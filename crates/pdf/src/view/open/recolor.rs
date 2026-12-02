//! PDF 阅读器子模块：画布背景 + 纸墨重着色（参数推送/刷新可见集/R8 门控翻转重栅）。
//! 纯搬移自 `view/open.rs`（K205），逻辑逐字不变；可见性 `pub(crate)`→`pub(crate)`。

use super::super::*;

impl PdfViewer {
    /// 设置阅读画布背景色。
    ///
    /// **notify 契约**：纯状态 setter，**不自 `notify`**（与 [`Self::set_recolor`] 的自
    /// notify 不对称是有意的——本方法常与 `set_recolor` / 调用方手动 `cx.notify()` 成批
    /// 配合，自 notify 会造成重复重绘）。调用方须自行触发重绘（如 `shell_pdf::bg::
    /// apply_background` 内 `set_background`/`clear_background` + `set_recolor` 后统一
    /// `cx.notify()`）。
    pub fn set_background(&mut self, bg: Hsla) {
        self.bg = Some(bg);
    }
    /// 清空显式画布背景（回退默认）：`bg` 置 `None` → render 回落 [`Self::default_canvas`]
    /// （= 跟随主题 `window_bg`）。PDF 右键「背景色 → 默认」用；主题切换时 default 档也
    /// 走它保持跟随（显式档跳过，见 chrome.rs `refresh_theme_ui` 守卫）。
    /// **notify 契约**：同 [`Self::set_background`]（纯状态 setter，不自 notify，调用方
    /// 自行触发重绘）。
    pub fn clear_background(&mut self) {
        self.bg = None;
    }
    /// 设置**页面位图显示层**纸墨重着色（`None` = 直通无重着色；只改显示像素、绝不写回
    /// 文件）。`Some`：本阅读器重着色状态更新，把新参数推给 worker（置参数）并请求一次
    /// **重着色刷新**，随后触发一帧重渲。
    ///
    /// 【切档不重栅决策留痕：取代旧 `invalidate_recolored_caches` 全量重栅路径】
    /// 旧语义：变更 → 清全窗页槽缓存 + 重置门控 → 下一帧按新参数重派 → worker 重调 pdfium
    /// 全量重栅（夜间档加载慢的根因）。新语义：worker 缓存**未着色原图**，本方法只把新参数
    /// 推给 worker，并对[当前显示槽需要的可见集](Self::current_recolor_scope)（可见页
    /// 在位封面 + 在位瓦片）现算新着色副本回传——**不失效缓存槽、不重置调度门控、
    /// 不重调 pdfium 栅格、不刷窗外/已淘汰条目**；`window_sig`/`window_settled`
    /// 仅作「触发一帧调度来收集重着色结果并重绘」的复位（调度因 view 缓存命中而不再派新
    /// 栅格请求）。同参短值 → 空操作。
    pub fn set_recolor(&mut self, recolor: Option<RecolorParams>, cx: &mut Context<Self>) {
        if self.recolor == recolor {
            return;
        }
        // P2：记录翻转前的 R8 门控（GPU + FullBand + ink），用于切档后判定是否需重栅。
        let old_r8 = crate::recolor::luma_gate_active(self.recolor, self.gpu_recolor);
        self.recolor = recolor;
        // W1：世代随参数**实际变更** +1（在 worker 推送之前，保证 view 世代 ≥ worker 世代；
        // GPU 门控下结果恒为 raw 不涉着色竞态，但世代保持单调无副作用）。view 是世代唯一
        // 真源：worker 采纳本方法推送时携带的最终世代（评审 BLOCK 对齐）。
        self.recolor_epoch += 1;
        if let Some(w) = self.worker.as_ref() {
            // 按本文档键控（worker 侧按 DocId，多窗口互不干扰）：
            // 置参数（不回传）——之后栅格化/重着色刷新一律按新参数。
            w.set_recolor(self.doc_id, recolor, self.recolor_epoch);
            if !self.gpu_recolor {
                // CPU 通道：重着色刷新，圈定「显示槽真实需要的可见集」只刷它（窗外/已淘汰
                // 条目保留在 raw 缓存，滚回重取时现算）。scope 按近中心页排序 → worker 分批
                // 分帧回传时首批即首可视页（首帧尽早呈现）。
                self.obs.recolor_scope = self.current_recolor_scope();
                self.obs.recolor_received.clear();
                let rx = w.request_recolor_refresh(self.doc_id, self.obs.recolor_scope.clone());
                self.pending_recolor = Some(rx);
            }
            // T4 GPU 通道：同门控内的切档只改图片元素参数（着色在 GPU 绘制时完成）→ 0 重算
            // 0 重栅，不发起重着色刷新（worker 又不会现算新副本——门控下它本就跳过 CPU 着色）。
        }
        // P2 GPU 通道 R8 门控翻转：位图数据格式（luma 1BPP ↔ BGRA 4BPP）已变，不能只换图元
        // 参数（旧格式位图被新参数读取 = 错色）——受影响页**重栅化一次**（用户已接受）。
        if self.gpu_recolor
            && old_r8 != crate::recolor::luma_gate_active(self.recolor, self.gpu_recolor)
        {
            self.invalidate_page_bitmaps_for_r8_flip();
        }
        // 旧的「清槽重栅失效」已由「重着色刷新」取代（见上方决策留痕）：只复位门控，让
        // 下一帧走一次调度来收集回传结果并重绘；不碰 slots / pending / 在途请求。
        self.window_sig = None;
        self.window_settled = false;
        cx.notify();
    }
    /// **R8 门控翻转 → 受影响页重栅化一次**（P2 接受口径）：R8 位图（单通道亮度 1BPP）与
    /// BGRA（4BPP）是**不同数据格式**，不能只改图元参数混显（luma 数据被按 `sample.rgb`
    /// 读取 = 错色）——门控翻转（`ink` 开↔关 / FullBand 深浅切换）清空显示槽位图 + 丢弃
    /// 在途请求，下一帧按新格式重派栅格。同门控内的参数微调（纸/墨色值变化）不触发
    /// （位图格式没变、只改 shader 参数，0 重栅）。旧纹理经 `pending_drops` 显式下线。
    fn invalidate_page_bitmaps_for_r8_flip(&mut self) {
        let mut drops: Vec<std::sync::Arc<gpui::RenderImage>> = Vec::new();
        for slot in self.slots.iter_mut() {
            if let Some(arc) = slot.cover.take() {
                drops.push(arc);
            }
            if let Some(arc) = slot.prev_cover.take() {
                drops.push(arc);
            }
            // D2 高倍过渡活基随 R8 门控翻转一并回收（旧格式马赛克不得混新格式重栅，K14）。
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
            slot.cover_scale = 0.0;
            slot.tile_scale = 0.0;
            slot.tile_bytes = 0;
            slot.thumb_loading = false;
            slot.mid_loading = false;
            for (_, ts) in slot.tiles.drain() {
                drops.push(ts.image);
            }
        }
        self.pending_drops.extend(drops);
        // 丢弃在途请求（rx drop → 结果作废），避免旧格式结果晚到覆盖新槽位。
        self.pending_cover.clear();
        self.pending_tiles.clear();
        self.pending_mid.clear();
        self.pending_thumb.clear();
        self.pending_prefetch_cover.clear();
        self.tile_bytes = 0;
    }
    /// 当前**显示槽需要的重着色刷新可见集**（可见集定义）：遍历全部页槽，只收「在位的
    /// 页面内容」——在位封面 + 在位瓦片（中清/缩略是快速拖动瞬态占位，不是"正在看"的内容，
    /// 不参与本次重着色刷新；窗外/已淘汰条目保留在 worker raw 缓存，滚回需要时再现算，
    /// 互不污染）。顺序按「离当前首可见页的距离」升序（先刷新首可视页；worker 分批分帧
    /// 按此序回传，首批即首可视页的封面/瓦片）。
    fn current_recolor_scope(&self) -> Vec<RecolorKey> {
        // 排序中心 = 当前首可见页（`current_page` 为 1 基）。
        let center = self
            .current_page()
            .map(|(first, _)| first.saturating_sub(1))
            .unwrap_or(0);
        let mut pages: Vec<(usize, u64)> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.cover.is_some() || !s.tiles.is_empty())
            .map(|(p, _)| (p, (p as i64 - center as i64).unsigned_abs()))
            .collect();
        pages.sort_by_key(|&(p, d)| (d, p));
        let mut scope = Vec::new();
        for (page, _) in pages {
            let slot = &self.slots[page];
            if slot.cover.is_some() {
                scope.push(RecolorKey {
                    kind: RawKind::Cover,
                    page,
                    row: 0,
                    col: 0,
                });
            }
            for &(row, col) in slot.tiles.keys() {
                scope.push(RecolorKey {
                    kind: RawKind::Tile,
                    page,
                    row,
                    col,
                });
            }
        }
        scope
    }
    /// 当前纸墨重着色参数（`None` = 直通）。测试 / shell 断言用。
    pub fn recolor(&self) -> Option<RecolorParams> {
        self.recolor
    }
    /// 当前画布背景色（`set_background` 传入；None = 未设置 → render 回落 `default_canvas`）。
    pub fn background(&self) -> Option<Hsla> {
        self.bg
    }
    /// 画布默认底色：亮 #F5F5F5 / 暗 #202020（中性灰阶，与外壳 `window_bg` 同源；
    /// 应用启动后 `set_background` 会用 ChromeColors 覆盖，此处仅兜底）。
    pub(crate) fn default_canvas(cx: &App) -> Hsla {
        ui::theme::window_bg(cx)
    }
    /// 页面“卡片”配色：纸面白 / 深色纸面，配中性边框（只动 chrome 边框，纸面不改）。
    /// 已收编：`ui::content_colors::PDF_PAPER_*`（读纸偏好评级，属 config 非 chrome——
    /// 与 `shell_pdf::bg` 用户 PDF 背景偏好同源，随处现观感自然存在；暗
    /// `0x1f2937`/`0x484848`、亮白/`0xe0e0e0` 均非既有 theme token 同值）。
    pub(crate) fn page_card_colors(cx: &App) -> (Hsla, Hsla) {
        if ui::theme::Theme::global(cx).is_dark() {
            (
                ui::content_colors::PDF_PAPER_BG_DARK,
                ui::content_colors::PDF_PAPER_BORDER_DARK,
            )
        } else {
            (
                ui::content_colors::PDF_PAPER_BG_LIGHT,
                ui::content_colors::PDF_PAPER_BORDER_LIGHT,
            )
        }
    }
}
