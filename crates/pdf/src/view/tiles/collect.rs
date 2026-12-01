//! PDF 阅读器子模块：在途结果回收（瓦片/封面/重着色/缩略/中清）。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。

#![allow(clippy::too_many_arguments)]

use super::super::*;

/// W2：封面**连续失败**达此阈值即拉黑该页（加入 `cover_blacklist`，回退瓦片供给、
/// 停止盲目重试封面）。取 3：首载 1 次失败可容忍（pdfium 偶发 OOM），连续 3 次基本
/// 判定「封面机不可达」，再等只会让该页永久停在占位/模糊（评审 t3 发现）。
const COVER_FAIL_BLACKLIST_THRESHOLD: u32 = 3;

impl PdfViewer {
    // ---- 在途结果回收 ----

    /// 回收已完成的在途瓦片结果：worker 回传 RGBA → 重建 `RenderImage` 装入对应页槽
    /// （密度守卫：请求时的 `scale` ≠ 当前 `scale` → 丢弃，缩放已变）。替换旧瓦片时
    /// 旧纹理走 `pending_drops` 显式下线。返回是否有新瓦片入槽（调用方决定重绘）。
    pub(crate) fn collect_tile_results(&mut self, scale_factor: f32) -> bool {
        let finished = collect_finished(&mut self.pending_tiles, |(_, _, rx)| rx.try_recv());
        if finished.is_empty() {
            return false;
        }
        let mut any = false;
        for (key, res) in finished {
            let req_scale = self
                .pending_tiles
                .remove(&key)
                .map(|(s, _, _)| s)
                .unwrap_or(0.0);
            let (page, row, col) = key;
            let Some(res) = res else {
                continue;
            };
            if page >= self.dims.len() {
                continue;
            }
            // W1：CPU 回退路径下，切档（SetRecolor/RecolorRefresh）与在途渲染结果走两条
            // mpsc 无总体次序——worker 按**出队当时** recolor 着色，若该结果晚于新世代
            // 刷新条目到达，会覆盖新鲜槽位却无后续纠正。世代号守卫：回传世代 ≠ 当前 →
            // 旧着色结果丢弃（GPU 门控下结果恒为 raw，着色在绘制时，guard 跳过零开销）。
            if !self.gpu_recolor && res.recolor_epoch != self.recolor_epoch {
                continue;
            }
            let scale = render_scale(
                self.page_card_display_w(page),
                scale_factor,
                self.dims[page].0,
            );
            // 结果一致性守卫：回传格号/页号必须与请求一致、页位图尺寸必须与当前密度
            // 同宗（否则丢弃，防错位拼片）。
            if res.page != page || res.row != row || res.col != col {
                continue;
            }
            let cur_bmp = page_bitmap_size(self.dims[page], scale);
            if res.full_w != cur_bmp.0 || res.full_h != cur_bmp.1 {
                continue;
            }
            if (req_scale - scale).abs() > 1e-4 {
                continue; // 缩放/DPI 已变 → 过期密度瓦片丢弃
            }
            let Ok(img) = crate::pdf::wrap_render_image(res.bgra, res.w, res.h, res.luma) else {
                continue;
            };
            if let Some(slot) = self.slots.get_mut(page) {
                // R4：降级页不接受新瓦片（预算释放、显示由 0.5 均匀底提供）——否则 in-flight
                // 旧瓦片晚到会重填槽、被逐出/重派震荡。
                if self.degraded.contains(&page) {
                    self.pending_drops.push(img);
                    continue;
                }
                // 该页此时已有同密度整页封面 → 瓦片冗余（调度侧已不派新的，此处兜底收到
                // 封面到位前/后仍可能在途的老瓦片）：直接回收，不占内存不占显存。
                if slot.cover.is_some() && (slot.cover_scale - scale).abs() <= 1e-4 {
                    self.pending_drops.push(img);
                    continue;
                }
                let ts = TileSlot {
                    image: img,
                    x0: res.x0,
                    y0: res.y0,
                    w: res.w,
                    h: res.h,
                };
                let est = ts.bytes();
                if let Some(old) = slot.tiles.insert((row, col), ts) {
                    slot.tile_bytes = slot.tile_bytes.saturating_sub(old.bytes());
                    self.tile_bytes = self.tile_bytes.saturating_sub(old.bytes());
                    self.pending_drops.push(old.image);
                }
                slot.tile_bytes = slot.tile_bytes.saturating_add(est);
                self.tile_bytes = self.tile_bytes.saturating_add(est);
                any = true;
            }
        }
        any
    }

    /// 回收已完成的在途**封面**结果：worker 回传整页（屏幕密度）BGRA → 装入 `slot.cover`
    /// （首屏锐化，先于瓦片到达；密度守卫：过期即弃）。返回是否有新封面入槽。
    pub(crate) fn collect_cover_results(&mut self, scale_factor: f32) -> bool {
        let finished = collect_finished(&mut self.pending_cover, |(_, _, _, rx)| rx.try_recv());
        let mut any = false;
        for (page, res) in finished {
            let (req_scale, req_epoch) = self
                .pending_cover
                .remove(&page)
                .map(|(s, e, _g, _)| (s, e))
                .unwrap_or((0.0, 0));
            let Some(res) = res else {
                // W2：封面**渲染失败**（worker 返回 None：pdfium 页取不到 / OOM 等）→ 计失败
                // 并连续达阈值拉黑（不再盲目重试，回退瓦片供给）。旧实现仅 remove 后 continue，
                // 每帧盲重试、瓦片又因 skip_covered 永不再派 → 该页停在占位/模糊。
                // **NIT**：仅当前世代请求的失败计数——旧世代请求（切档前入队）的失败不反映
                // 当前参数供给能力，避免旧色失败误拉黑；GPU 门控无世代守卫，恒计（raw 失败
                // 与世代无关）。
                if !self.gpu_recolor && req_epoch != self.recolor_epoch {
                    continue;
                }
                self.cover_failed(page);
                continue;
            };
            if page >= self.dims.len() {
                continue;
            }
            // R4：降级页不接受新封面（退休的 cap cover 不重填；其显示由 0.5 均匀底供给）。
            if self.degraded.contains(&page) {
                continue;
            }
            let cscale = cover_scale(
                self.dims[page],
                self.page_card_display_w(page),
                scale_factor,
            );
            // **P1 ③（邻居降密可采）**：封面可接受密度 = 满密度 **或** 邻居降档密度
            // （`COVER_SCALE_CAP_NEIGHBOR`）。可见页请求满密度、邻居页请求降档——收集侧无
            // 需区分「当前是否可见」即可接受两者（真正过期档 = 两者都不匹配 → 走 S4 桥）。
            // 可见↔邻居档间翻转由下次 `schedule_covers` 的 stale 判定（旧档 → 桥 → 重派新档）
            // 自愈，入视不闪白。
            let want = |s: f32| {
                (s - cscale).abs() <= 1e-4
                    || (s - cscale.min(config::pdf::COVER_SCALE_CAP_NEIGHBOR)).abs() <= 1e-4
            };
            // W1：同 `collect_tile_results` 的世代守卫——旧着色封面晚到即弃。
            if !self.gpu_recolor && res.recolor_epoch != self.recolor_epoch {
                continue;
            }
            // **缩放全程清晰（Folio 同款）：armed 期到达的满密封面不再丢弃**——当前 cscale
            // 的封面经下方 want 分支入 `slot.cover`（到即上屏，缩放期屏显每档贴近目标密度）；
            // 被「下一档超车」的中间档封面走下方 S4 桥进 `prev_cover`（1/1.12≈0.89 密度比
            // 拉伸兜底），屏显恒为「接近目标密度的满密位图」——无 0.5 preview 糊底、无
            // 「松手才满密骤跳」的墙。旧「armed 一律丢弃」守卫（手势期零满密换底，第 4 轮
            // 单点根因修法）已删——那是「只 pin 手势前那张、不动中间档」的旧合同；本线改为
            // 「每档当前 cscale 满密重栅、前后档走桥桥接」的新合同（判别式：恢复该守卫 →
            // 满密永远到不了槽 → T2/zoom_armed_current_scale_cover_lands_in_slot 红）。
            // **gate-off 纯净对照**：`VUICK_PDF_ZOOM_FULL_DISPATCH=0` 时 armed 期仍保持旧
            // 「一律丢弃」——与 dispatch 侧回落 preview-only（ensure.rs）完全对称，让回退
            // 模式逐字节等价于本线改动前；默认 on 时（`!enabled()==false`）本守卫不命中，
            // 照常走下方 want/!want → 到即上屏 / S4 桥，默认路径不受影响。
            if self.zoom_armed && !config::pdf::zoom_full_dispatch_enabled() {
                continue; // 移除了 pending（非封面失败，不计数）
            }
            if !want(req_scale) {
                // 缩放/DPI 已变 → 本密度封面过期。**S4 最新档桥**：过期封面正是本手势的
                // 中间档（req_scale ≠ 当前 cscale），且该页当前档封面尚未入槽 → 比「手势前
                // 旧封面」更贴近当前显示密度的中间档，转存进有界 `prev_cover` 槽（覆盖旧桥，
                // 至多一档 1.12 拉伸），而不是直接丢弃让屏显继续用「手势前旧封面」复利拉伸
                // （1.12^k 雾）。最终档封面入槽后见下方既有 `prev_cover.take()` 自动回收。
                // 缩小（req_scale > cscale）同理。z 过期若该页当前档封面已入槽则不覆盖
                // （新封面即锐，桥无用）。
                if self.slots[page].cover.is_none()
                    && let Ok(img) =
                        crate::pdf::wrap_render_image(res.bgra, res.width, res.height, res.luma)
                    && let Some(s) = self.slots.get_mut(page)
                    && let Some(prev) = s.prev_cover.replace(img)
                {
                    self.pending_drops.push(prev);
                }
                continue; // 移除 pending（非封面失败，不计数）
            }
            let (w, h) = (res.width, res.height);
            let Ok(img) = crate::pdf::wrap_render_image(res.bgra, w, h, res.luma) else {
                // W2：建图失败视同封面失败（计数路径同上）。
                self.cover_failed(page);
                continue;
            };
            if let Some(s) = self.slots.get_mut(page) {
                if let Some(old) = s.cover.replace(img) {
                    self.pending_drops.push(old);
                }
                // 新密度封面到位 → 旧密度兜底底图（prev_cover）随之下线回收。
                if let Some(prev) = s.prev_cover.take() {
                    self.pending_drops.push(prev);
                }
                s.cover_scale = req_scale; // 实际渲染密度（可见满密度 / 邻居降档，P1 ③）
                // **T1**：封面 = 全页同密度整页位图，覆盖整页 → **不再在封面到位时把该页
                // 已示瓦片整体作废/drain**（旧语义「同密度封面一到即清空瓦片」= 把「瓦片
                // 先派」的成果一轮作废，恰是首屏双重栅格税的后半段；封面先行后本分支应
                // 已无瓦片）。保留的瓦片与封面同密度、显示外观逐像素一致；统一由
                // `evict_tiles` 的「同密度封面冗余」每帧清扫回收（内存回归守卫
                // `double_hold == 0` 不变，封面与瓦片不会长期双份驻留）。
                // 中清占位仍随封面到位回收（低清占位被整页锐化封面取代；存量由
                // `mid_lru` 预算兜底，此处只清本页那份）。
                let _ = (w, h);
                if let Some(old) = s.mid.take() {
                    self.mid_lru.retain(|&p| p != page);
                    self.pending_drops.push(old);
                }
                // **F2**：封面到位 = 该页显示由整页封面供给 → 同页缩略图同时回收（省每页
                // ~0.37MB，取消「封面+缩略」双份驻留）。回看路径在封面被逐后才走缩略图
                // （`page_base_image` 链 cover→prev_cover→mid→thumb）属既有语义，此处只
                // 回收「已被覆盖」页的冗余缩略。⚠️ 封面退位后该页底图靠 `evict_covers` 的
                // 有界 prev_cover 桥（方向翻位的反向邻居）或 mid/thumb；封面可负担页无瓦片，
                // 若既无桥又无低清占位（更远窗外页回翻重渲期间）仍可能瞬时落「加载中」。
                if let Some(old) = s.thumb.take() {
                    self.pending_drops.push(old);
                }
                // **F4**：满密度封面到位 = 该页显示由整页封面供给 → 同页空闲预取走廊封面
                // 同时回收（廊封面只是高速平移切入的瞬时底图，满封面接管即下线，不双份驻留）。
                if let Some(old) = s.prefetch_cover.take() {
                    self.pending_drops.push(old);
                }
                // W2（NIT 注释修正）：封面成功到位 → 清失败计数与黑名单。主恢复路径其实是
                // 「滚出封面窗」（`evict_covers` 窗外页复位，瓦片供给已接管）；此处只处理
                // 「拉黑时仍有在途请求、其后恰好成功」的边角（不常见但无害，恢复封面供给）。
                self.cover_recovered(page);
                any = true;
            }
        }
        any
    }

    /// W2：封面失败计数 → 拉黑。连续失败达 [`COVER_FAIL_BLACKLIST_THRESHOLD`] 后把该页
    /// 加入 `cover_blacklist`（`plan_tiles_in_window` 对该页回退瓦片供给、`schedule_covers`
    /// 不再盲目重试）；已拉黑页再次失败不再递增（幂等——已进入瓦片供给，重试无意义）。
    /// **复位路径**：拉黑页由 `schedule_covers` 停派封面，封面成功几乎不可达——实际复位
    /// 走「滚出封面窗」（`evict_covers` 窗外页清黑名单/计数，回滚时重新尝试封面）。
    fn cover_failed(&mut self, page: usize) {
        if page >= self.dims.len() || self.cover_blacklist.contains(&page) {
            return;
        }
        let n = self.cover_failures.entry(page).or_insert(0);
        *n += 1;
        if *n >= COVER_FAIL_BLACKLIST_THRESHOLD {
            self.cover_blacklist.insert(page);
        }
    }

    /// W2：封面成功到位 → 清失败计数与黑名单（该页恢复封面供给；见 `cover_failed` 的
    /// 复位路径说明——成功复位是「拉黑时仍有在途请求且恰成功」的边角，主路径是滚出封面窗）。
    fn cover_recovered(&mut self, page: usize) {
        self.cover_failures.remove(&page);
        self.cover_blacklist.remove(&page);
    }

    /// 回收**重着色刷新**结果（切档不重栅主路径）：worker 把「已缓存未着色原图 → 按新参数
    /// 现算的着色副本」逐条回传，本方法按 `kind` 替换对应槽位显示位图（旧图走 `pending_drops`
    /// 显式下线）。密度守卫与各 `collect_*` 同宗：
    /// - 封面：`entry.scale` 与当前 `cover_scale` 不符 → 丢弃（缩放已变，旧密度不会显示）；
    /// - 瓦片：槽内**已有**同格瓦片才替换（view 侧槽位即「正在显示」的真值；已被淘汰/
    ///   密度失效的格不入新图，避免把过期密度的原图重新塞回），并按新尺寸更新字节账；
    /// - 中清/缩略：槽内已有相应占位才替换。
    ///
    /// 通道 drain 到 `Disconnected`（worker 发完）即清 `pending_recolor`（泵随之自停）。
    /// 返回是否有位图被替换（调用方决定重绘）。
    pub(crate) fn collect_recolor_results(&mut self, scale_factor: f32) -> bool {
        let Some(rx) = self.pending_recolor.as_ref() else {
            return false;
        };
        let mut any = false;
        let mut done = false;
        loop {
            let entry = match rx.try_recv() {
                Ok(e) => e,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            };
            // 回归计数：记录收到的条目 key（含被守卫丢弃者）——「切档只刷可见集」断言：
            // 收到的集合 == 请求的可见集 scope（窗外/已淘汰条目不回传）。
            self.obs.recolor_received
                .push((entry.kind, entry.page, entry.row, entry.col));
            if entry.page >= self.dims.len() {
                continue;
            }
            let Ok(img) = render_image_from_bgra(entry.bgra, entry.w, entry.h) else {
                continue;
            };
            let page = entry.page;
            match entry.kind {
                RawKind::Cover => {
                    let cscale = cover_scale(
                        self.dims[page],
                        self.page_card_display_w(page),
                        scale_factor,
                    );
                    if (entry.scale - cscale).abs() > 1e-4 {
                        self.pending_drops.push(img);
                        continue;
                    }
                    if let Some(s) = self.slots.get_mut(page)
                        // 只替换「当前正在显示的封面」：页槽无封面（瓦片驱动）时不把整页
                        // 封面塞回，避免重着色刷新把显示模式从「瓦片」翻成「封面」。
                        && s.cover.is_some()
                    {
                        if let Some(old) = s.cover.replace(img) {
                            self.pending_drops.push(old);
                        }
                        // 旧密度封面兜底（prev_cover）在封面刷新时一并回收（新封面即时覆盖）。
                        if let Some(prev) = s.prev_cover.take() {
                            self.pending_drops.push(prev);
                        }
                        s.cover_scale = entry.scale;
                        any = true;
                    } else {
                        self.pending_drops.push(img);
                    }
                }
                RawKind::Tile => {
                    let Some(s) = self.slots.get_mut(page) else {
                        self.pending_drops.push(img);
                        continue;
                    };
                    let Some(old) = s.tiles.get_mut(&(entry.row, entry.col)) else {
                        // 该格当前不在显示槽（已被淘汰/密度失效）→ 不把过期密度的原图塞回。
                        self.pending_drops.push(img);
                        continue;
                    };
                    let ts = TileSlot {
                        image: img,
                        x0: entry.x0,
                        y0: entry.y0,
                        w: entry.w,
                        h: entry.h,
                    };
                    let old_bytes = old.bytes();
                    let new_bytes = ts.bytes();
                    s.tile_bytes = s
                        .tile_bytes
                        .saturating_sub(old_bytes)
                        .saturating_add(new_bytes);
                    self.tile_bytes = self
                        .tile_bytes
                        .saturating_sub(old_bytes)
                        .saturating_add(new_bytes);
                    let old_img = std::mem::replace(old, ts).image;
                    self.pending_drops.push(old_img);
                    any = true;
                }
                RawKind::Mid => {
                    if let Some(s) = self.slots.get_mut(page)
                        && let Some(old) = s.mid.replace(img.clone())
                    {
                        self.mid_lru.retain(|&p| p != page);
                        self.mid_lru.push_back(page);
                        self.pending_drops.push(old);
                        any = true;
                    } else {
                        self.pending_drops.push(img);
                    }
                }
                RawKind::Thumb => {
                    if let Some(s) = self.slots.get_mut(page)
                        && let Some(old) = s.thumb.replace(img.clone())
                    {
                        self.pending_drops.push(old);
                        any = true;
                    } else {
                        self.pending_drops.push(img);
                    }
                }
            }
        }
        if done {
            self.pending_recolor = None;
        }
        any
    }

    /// 回收已完成的在途 **L0 缩略图**结果：worker 回传低清 BGRA → 装入 `slot.thumb`
    /// （纯内存占位，不落盘）。非阻塞：仅检查已就绪通道；返回是否有新缩略图入槽。
    ///
    /// WARN-2（评审接受项）：无 recolor 世代守卫——切档前入队的旧色缩略可能短暂落槽闪
    /// 旧色；瞬态、随后被覆盖，可接受。
    pub(crate) fn collect_thumb_results(&mut self) -> bool {
        let finished = collect_finished(&mut self.pending_thumb, |(_, rx)| rx.try_recv());
        let mut any = false;
        for (i, res) in finished {
            self.pending_thumb.remove(&i);
            match res {
                Some(res) => {
                    let (w, h) = (res.width, res.height);
                    if let Some(s) = self.slots.get_mut(i) {
                        s.thumb_loading = false;
                        if let Ok(img) = crate::pdf::wrap_render_image(res.bgra, w, h, res.luma) {
                            s.thumb = Some(img);
                        }
                        any = true;
                    }
                }
                None => {
                    if let Some(s) = self.slots.get_mut(i) {
                        s.thumb_loading = false; // 失败，允许之后重试
                    }
                }
            }
        }
        any
    }

    /// 回收已完成的在途 **L0.5 中清页**结果：worker 回传 ~520px BGRA → 装入 `slot.mid`
    /// （快速拖动占位底图）。非阻塞；返回是否有新中清入槽（调用方决定重绘）。
    ///
    /// WARN-2（评审接受项）：无 recolor 世代守卫——切档前入队的旧色中清可能短暂落槽闪
    /// 旧色；瞬态、随后被当前世代封/瓦片接管，可接受。
    pub(crate) fn collect_mid_results(&mut self) -> bool {
        let finished = collect_finished(&mut self.pending_mid, |(_, rx)| rx.try_recv());
        let mut any = false;
        for (i, res) in finished {
            self.pending_mid.remove(&i);
            match res {
                Some(res) => {
                    let (w, h) = (res.width, res.height);
                    if let Some(s) = self.slots.get_mut(i) {
                        s.mid_loading = false;
                        if let Ok(img) = crate::pdf::wrap_render_image(res.bgra, w, h, res.luma) {
                            // 替换旧中清：旧纹理走 pending_drops 显式下线
                            if let Some(old) = s.mid.replace(img) {
                                self.pending_drops.push(old);
                            }
                            self.mid_lru.retain(|&p| p != i);
                            self.mid_lru.push_back(i);
                        }
                        any = true;
                    }
                }
                None => {
                    if let Some(s) = self.slots.get_mut(i) {
                        s.mid_loading = false; // 失败，允许之后重试
                    }
                }
            }
        }
        any
    }
}