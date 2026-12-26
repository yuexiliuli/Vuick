// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vuick contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

use super::*;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;

use markdown_wysiwyg_math;

use crate::markdown::parse::RowKind;

/// 一个围栏的最近解析请求（代码块解析「节流/合并」注册表条目，字段见
/// [`WyEditor::request_code_parse`] / [`WyEditor::sync_code_parse`]）。
/// `request_code_parse` 每次请求**覆盖**条目——即「跨键合并到最近一次」：未 spawn 的旧
/// 内容键被最新键取代；`in_flight` 跨覆盖保留，防同围栏旧键在途期间并发提新键。
pub(crate) struct CodeParseReg {
    /// 最近一次请求的内容键 `(语言, 代码全文)`。
    key: CodeParseKey,
    /// 最近一次请求时围栏是否未闭合（开放态延后；否则闭合立即）。
    open: bool,
    /// 最近一次请求时刻（开放态节流窗口判定：静止 ≥ 窗口才 spawn）。
    last_ts: Instant,
    /// 该围栏是否有一枚在途解析任务（任一旧键）；完成回调释放后下帧才评估新键。
    in_flight: bool,
}

/// WyEditor 数学排版 / mermaid 缩放 / 代码高亮后台解析（M2.1 自 mod.rs 拆出）。
impl WyEditor {
    /* ---------- 数学排版（LaTeX → RenderImage；参考 zorite 的 MathStore） ---------- */

    /// 在途排版任务的唯一落槽入口（可测）：先核 `claim_epoch`（换源/主题色变化后旧任务
    /// 必须弃置），再核槽仍为 `Loading`（未被 LRU 淘汰/清空）；写入 `slot` 并返回
    /// 「是否 Loading→Ready/Failed 完成」。任一校验不过 → `Err(slot)` 由调用方登记
    /// `queue_math_drop` 释放位图纹理（不复活旧槽）。
    pub(crate) fn apply_math_slot_result(
        &self,
        key: &str,
        slot: MathSlot,
        claim_epoch: u64,
    ) -> Result<bool, MathSlot> {
        if self.math_epoch.get() != claim_epoch {
            return Err(slot);
        }
        let mut slots = self.math_slots.borrow_mut();
        if !matches!(slots.get(key), Some(MathSlot::Loading)) {
            return Err(slot);
        }
        Ok(slots
            .insert(key.to_string().into(), slot)
            .old
            .is_some_and(|old| matches!(old, MathSlot::Loading)))
    }

    /// 把一张「应丢弃」的 Ready 位图登记进 `pending_math_drop`（下一帧 `sync_math`
    /// 统一 `drop_image` 释放）。三点共用（换源守卫不新鲜 / 占位槽被淘汰 / 主题色换变）
    /// ——收敛「散点直 push」为单一入口（K10 副作用集中注入；K14 的 `cx.defer`/
    /// 帧末统一释放姿势不变）。
    pub(crate) fn queue_math_drop(&self, img: Arc<RenderImage>) {
        self.pending_math_drop.borrow_mut().push(img);
    }

    /// K14 窗口感知释放：`sync_math` 在 paint（窗口回调）期被调，当前窗口被 gpui 临时移出
    /// `App.windows`（vendor app.rs:3146 `update_window_erased` take）。此时直接
    /// `App::drop_image(None)` 只遍历 `App.windows`（app.rs:3103）→ 当前窗口 sprite atlas
    /// 条目漏删（纹理只涨不降）。统一 `cx.defer` 延后到本帧效果循环末尾——`trail` 已把窗口
    /// 复位回 `App.windows`（app.rs:3190）→ `drop_image(None)` 全窗口遍历即覆盖当前窗口。
    /// 与 `install_open` 换源「脏标记延帧释放」同款「帧末统一释放」姿势（K10/K14，P1-C5）。
    fn defer_math_atlas_drop(&self, cx: &mut Context<Self>, img: Arc<RenderImage>) {
        cx.defer(move |cx| {
            cx.drop_image(img, None);
        });
    }

    /// 换源脏标记消费：置脏的下一帧经 [`WyEditor::render`]（`impl Render`，宿主每帧
    /// 重绘入口，带 `window`）到这里统一 `clear` 释放旧文档图片纹理。——`install_open`
    /// 无 cx/window，gpui `RetainAllImageCache::clear` 需要 `&mut Window`，故延迟到每帧；
    /// 与 `sync_math` 的 `pending_math_drop` **同款「脏标记 + 每帧统一 flush」姿势**
    ///（K10 副作用集中注入）。仅消费标志，无脏返回；换源全清正确——此刻新源图片尚未
    /// load，缓存里全是旧文档图。
    pub(crate) fn flush_image_cache_drop(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.image_cache_dirty.replace(false) {
            self.image_cache.update(cx, |c, cx| c.clear(window, cx));
            // 缓存整清（换源场景）：旧文档图片失败记录同步清空，旧失败不落新文档（D1）。
            self.rd.borrow().image_retries.borrow_mut().clear();
        }
    }

    /// 公式排版槽（元素 build/paint 只读查询）。
    pub(crate) fn math_slots(&self) -> Rc<RefCell<MathSlotCache>> {
        self.math_slots.clone()
    }

    /// 排版完成代数（Loading→Ready/Failed 自增，纳入帧缓存键）。
    pub(crate) fn math_gen(&self) -> u64 {
        self.rd.borrow().math_gen.get()
    }

    /// 读某块 `$$` 卡的「最近就绪位图」钉（`src_line` → 位图 + 尺寸）。
    /// 仅供宿主测试消费的旧签名转发（生产无调用）→ allow 压 dead_code 告警。
    #[allow(dead_code)]
    pub(crate) fn math_pin(&self, src_line: usize) -> Option<BlockMathPin> {
        self.rd.borrow().math_pins.borrow().get(&src_line).cloned()
    }

    /// 录制/更新某块 `$$` 卡的最近就绪位图钉（Ready 命中或就绪绘制时调用）——
    /// 算法体已随引擎迁 `markdown_wysiwyg_engine::frame::set_math_pin`。
    pub(crate) fn set_math_pin(&self, src_line: usize, image: Arc<RenderImage>, w: f32, h: f32) {
        markdown_wysiwyg_engine::frame::set_math_pin(&self.rd, src_line, image, w, h);
    }

    /// 清空数学卡位图钉（换源 / 结构编辑 / 主题色变化：行号或颜色失效）。
    pub(crate) fn clear_math_pins(&self) {
        self.rd.borrow_mut().math_pins.borrow_mut().clear();
    }
    /* ---------- Mermaid 图：滚轮逐块缩放（缩放值随块源码行存，重排用） ---------- */

    /// 某 mermaid 围栏块的缩放（缺省 1.0）。
    pub(crate) fn mermaid_zoom(&self, src_line: usize) -> f32 {
        self.rd
            .borrow()
            .mermaid_zoom
            .borrow()
            .get(&src_line)
            .copied()
            .unwrap_or(1.0)
    }

    /// 设置某围栏块缩放并自增缩放代（纳入帧缓存/基础布局代 → 整帧+块高按新比例重建）。
    pub(crate) fn set_mermaid_zoom(&self, src_line: usize, z: f32) {
        self.rd
            .borrow_mut()
            .mermaid_zoom
            .borrow_mut()
            .insert(src_line, z);
        self.rd.borrow().invalidate_mermaid_zoom();
    }

    /// mermaid 缩放代数（进帧缓存键 + 基础布局代）；保留旧读口供测试/诊断。
    #[allow(dead_code)]
    pub(crate) fn mermaid_zoom_gen(&self) -> u64 {
        self.rd.borrow().mermaid_zoom_gen.get()
    }

    /// 当前获得焦点的 mermaid 卡（`src_line`）；`None` = 无（滚轮在 mermaid 上将继续滚动）。
    pub(crate) fn focused_mermaid(&self) -> Option<usize> {
        self.focused_mermaid
    }

    /// 测试用：直接设置 mermaid 焦点行（真实入口为点击卡片 `on_mouse_down`）。
    #[cfg(test)]
    pub(crate) fn set_focused_mermaid_for_test(&mut self, line: Option<usize>) {
        self.focused_mermaid = line;
    }

    /* ---------- 代码块高亮：后台 syntect 整块解析（把 debug 下 ~300ms/块移出主线程） ---------- */

    /// 查代码块高亮解析缓存：就绪返回高亮 run，否则按 NotReady 处理。命中即 touch
    /// （最近使用：shape 期对带内代码块调用，LRU 以此判定淘汰面）。
    pub(crate) fn code_parse_lookup(&self, lang: &str, code: &str) -> CodeParseLookup {
        let mut m = self.code_parse.lock().unwrap();
        let key: CodeParseKey = (lang.into(), code.into());
        match m.lookup(&key) {
            Some(CodeParseState::Done(runs)) => CodeParseLookup::Ready(runs.clone()),
            _ => CodeParseLookup::NotReady,
        }
    }

    /// 代码块整块解析的节流窗口：同一围栏连续键入（内容逐击变化）时，窗口内多次触发
    /// 合并为一次解析；未闭合的开放态围栏延后到「内容静止 ≥ 本窗口」才发起，闭合则取消
    /// 延迟立即解析。参照 StreamMark.CodeBlockState.HighlightThrottle = 40ms。
    const CODE_PARSE_THROTTLE: Duration = Duration::from_millis(40);

    /// 节流时钟：生产用真实墙钟；测试可注入覆盖（确定性断言，K26——禁真后台时钟竞态）。
    fn code_parse_clock_now(&self) -> Instant {
        self.code_parse_clock_override
            .get()
            .unwrap_or_else(Instant::now)
    }

    /// 判定某源行所属代码块是否「围栏未闭合」（开放态）。开放 = 关闭围栏行的下标
    /// （`src_line + code行数 + 1`）已到/越过文档末尾——增量解析器把未闭合围栏折叠到
    /// EOF（`parse/rows` 的 while 循环消费到 body 末尾），故「闭合行存不存在」即开关态。
    /// 闭合 = 后续可一次整块着色（取消节流）；未闭合 = 内容仍在生长，延后到静止再解析。
    /// 参照 StreamMark.CodeBlockState 的 `isOpen`。仅 Code 块有意义；非 Code 一律按
    /// 「已闭合」→ 立即解析。
    fn fence_is_open(&self, src_line: usize) -> bool {
        let doc = &self.doc;
        let bi = doc.block_index_for_line(src_line);
        match doc.block_meta(bi) {
            Some(m) if m.kind == RowKind::Code => {
                (m.src_line as usize + m.aux as usize + 1) >= doc.line_count()
            }
            _ => false,
        }
    }

    /// shape 期登记一个需要后台解析的代码块（幂等：已就绪则跳过）。`src_line` 供完成时的
    /// 带内门控使用。只登记到节流注册表、**不立即 spawn**——`sync_code_parse` 按「开放态
    /// 延后 / 闭合立即 / 运行中合并」调速：大围栏快速键入不产生多份整块解析。
    pub(crate) fn request_code_parse(&self, lang: &str, code: &str, src_line: usize) {
        let key: CodeParseKey = (lang.into(), code.into());
        // 已就绪（Done）：无需再解析；顺带清掉可能残留的节流登记（防 sync 评估旧键）。
        if matches!(
            self.code_parse.lock().unwrap().lookup(&key),
            Some(CodeParseState::Done(_))
        ) {
            self.code_parse_reg.borrow_mut().remove(&src_line);
        } else {
            // 开放态 = 围栏未闭合（延后到静止）；闭合态 = 下次 sync 立即解析。
            let open = self.fence_is_open(src_line);
            let now = self.code_parse_clock_now();
            let mut reg = self.code_parse_reg.borrow_mut();
            // 覆盖 = 跨键合并（并入最近一次）；保留 in_flight：旧键在途期间新键不并发。
            let in_flight = reg.get(&src_line).is_some_and(|r| r.in_flight);
            reg.insert(
                src_line,
                CodeParseReg {
                    key,
                    open,
                    last_ts: now,
                    in_flight,
                },
            );
        }
        // 捕获请求时刻该块的**内容指纹**（`block_content_id`：kind+跨度+首末行文本）——
        // 不随块下标/行号位移。`on_code_parse_ready` 完成回调按此钉作废整形缓存，替代
        // 「当刻 `src_line → block`」反查：增量编辑行平移后旧 src_line 反查会作废同一
        // 位置的无关块、漏作废真正的内容块（P1-7 编辑错位）。同块重复请求以最新一次
        // 内容为准（覆盖钉即可）。
        let cid = frame::block_content_id(&self.doc, self.doc.block_index_for_line(src_line));
        self.code_parse_pins.borrow_mut().insert(src_line, cid);
    }

    /// 消费本帧登记的代码块后台解析请求（paint 期调用，对齐 `sync_math` 的可见带
    /// 懒解析）。调度仿 StreamMark.CodeBlockState 的三机制：
    /// - **时间节流**：窗口（[Self::CODE_PARSE_THROTTLE]）内多次触发合并为一次；
    /// - **开放态合并**：未闭合围栏（内容持续变化）延后到静止 ≥ 窗口才 spawn；运行中
    ///   结果对过时内容做定向作废（`on_code_parse_ready` 按内容指纹，见下）；
    /// - **闭合立即**：闭合/定格内容取消延迟立即 spawn；
    /// - **运行中合并**：同围栏有在途解析（`in_flight`/cache Pending）时**不并发**提新键，
    ///   在途完成后仅评估**最近一次**登记键（未开始的旧键并入最新）。
    /// 每键只 spawn 一个任务（同内容键可由多个相同代码块登记 → 完成后对全部 src_line
    /// 定向作废再上色）。syntect 整块解析是纯计算 → background executor 跑，完成后写缓存
    /// 并定向作废该块整形缓存 + 失效帧 → 主线程下一帧用高亮行重建该块。
    pub(crate) fn sync_code_parse(&mut self, cx: &mut Context<Self>) {
        let now = self.code_parse_clock_now();
        let cache = self.code_parse.clone();
        // 第一遍：对每个登记围栏做「spawn / 延后 / 撤登记（Done）」判定，按键归并
        // （同一内容键的相同代码块合并为一个解析任务，完成时对全部副本定向作废）。
        let mut to_spawn: Vec<(CodeParseKey, Vec<usize>)> = Vec::new();
        let mut drop_lines: Vec<usize> = Vec::new();
        {
            let mut reg = self.code_parse_reg.borrow_mut();
            for (&src, e) in reg.iter_mut() {
                let state = cache.lock().unwrap().lookup(&e.key).cloned();
                match state {
                    // 已就绪：撤登记（内容已解析，shape 直接命中缓存，无需再解析）。
                    Some(CodeParseState::Done(_)) => drop_lines.push(src),
                    // 已在途：同键不重复 spawn（保留登记，完成回调负责释放）。
                    Some(CodeParseState::Pending) => {}
                    None => {
                        // 同围栏仍有一枚在途任务（旧键）：不并发提新键——等完成回调清
                        // `in_flight` 后，下帧只评估最近的登记键（跨键运行合并）。
                        if e.in_flight {
                            continue;
                        }
                        // 闭合立即（取消节流延迟）；开放态需内容静止 ≥ 窗口才 spawn。
                        let spawn_now = !e.open
                            || now.saturating_duration_since(e.last_ts)
                                >= Self::CODE_PARSE_THROTTLE;
                        if !spawn_now {
                            continue; // 窗口内：延后（下帧再判）。
                        }
                        match to_spawn.iter_mut().find(|(k, _)| *k == e.key) {
                            Some((_, lines)) => lines.push(src),
                            None => to_spawn.push((e.key.clone(), vec![src])),
                        }
                        e.in_flight = true;
                    }
                }
            }
        }
        for l in drop_lines {
            self.code_parse_reg.borrow_mut().remove(&l);
        }
        // spawn 每枚键（每键一个后台整块解析；占位 Pending 防重复）。
        for (key, src_lines) in to_spawn {
            let (lang, code) = key.clone();
            {
                let mut m = cache.lock().unwrap();
                if !m.contains_key(&key) {
                    let _ = m.insert(key.clone(), CodeParseState::Pending);
                }
            }
            self.code_parse_spawn_count
                .set(self.code_parse_spawn_count.get() + 1);
            if self.code_parse_no_spawn.get() {
                // 测试模式：只登记不真跑后台（确定性断言，K26）——完成由测试经
                // `finish_code_parse` 模拟。
                continue;
            }
            // 换源守卫代号：request 后若 `install_open` 换过源，本次解析结果即属旧文档。
            let claim_epoch = self.code_epoch.get();
            let cache2 = cache.clone();
            cx.spawn(async move |this, cx| {
                // 内层 async move 需要 'static 自有值：克隆一份进去，外层保留原值插缓存。
                let lang2 = lang.clone();
                let code2 = code.clone();
                let result: Option<syntax::CodeLineRuns> = cx
                    .background_executor()
                    .spawn(async move { syntax::parse_code_lines(lang2.as_ref(), code2.as_ref()) })
                    .await;
                // 换源守卫：跨了 `install_open`（epoch 变）的旧任务不写新文档缓存、也
                // 不按旧 `src_line` 作废新文档的块（否则跨源斜错位作废）。
                let fresh = this
                    .update(cx, |e, _| e.code_epoch.get() == claim_epoch)
                    .unwrap_or(false);
                if !fresh {
                    return;
                }
                {
                    let mut m = cache2.lock().unwrap();
                    let _ = m.insert((lang.clone(), code.clone()), CodeParseState::Done(result));
                }
                let _ = this.update(cx, |e, ecx| {
                    e.finish_code_parse(&src_lines, &(lang.clone(), code.clone()), ecx)
                });
            })
            .detach();
        }
    }

    /// 代码块解析任务完成的收尾：先释放节流注册表（清在途标志 / 移除已就绪登记），再走
    /// 既有 [`Self::on_code_parse_ready`] 定向作废 + 带内门控。`key` = 本任务解析的键：
    /// 期间内容未变（登记仍指本键）→ 登记已完成，直接移除；内容又变（登记已覆盖为新键）
    /// → 只清在途标志，让下帧评估新键（运行中合并：不并发、不丢更新）。测试模拟完成
    /// 也走本入口。
    pub(crate) fn finish_code_parse(
        &mut self,
        src_lines: &[usize],
        key: &CodeParseKey,
        cx: &mut Context<Self>,
    ) {
        {
            let mut reg = self.code_parse_reg.borrow_mut();
            for &s in src_lines {
                let newer = reg.get(&s).is_some_and(|e| &e.key != key);
                if newer {
                    if let Some(e) = reg.get_mut(&s) {
                        e.in_flight = false;
                    }
                } else {
                    reg.remove(&s);
                }
            }
        }
        // 写入「上一份就绪高亮」钉：本任务完成后该块内容即「最新已解析版本」，shape 的
        // NotReady 分支（内容再次被编辑、新键 MISS）复用此 runs 撑住彩色（压闪烁）。
        // 只存 Code 块（src_lines 在解析期间行号位移时如实取当前块）；只存
        // `Done(Some(..))`——语言无高亮（None）等价「无旧可复用」，不占钉。值记录
        // aux + 语言供消费方「同块判定」（字符编辑不改变行数/语言 → 可用；
        // 换块/换语言 → 不复用，防跨块残留）。
        if let Some(CodeParseState::Done(Some(runs))) =
            self.code_parse.lock().unwrap().lookup(key).cloned()
        {
            let lang = key.0.clone();
            let mut stale = self.code_parse_stale.borrow_mut();
            for &s in src_lines {
                let bi = self.doc.block_index_for_line(s);
                if let Some(m) = self.doc.block_meta(bi) {
                    if m.kind == RowKind::Code {
                        stale.insert(m.src_line as usize, (m.aux, lang.clone(), runs.clone()));
                    }
                }
            }
        }
        self.on_code_parse_ready(src_lines, cx);
    }

    /// 测试注入：固定节流时钟（`Some` = 用该值作「当前时刻」，`None` = 回真实墙钟）。
    #[cfg(test)]
    pub(crate) fn code_parse_set_clock(&self, t: Option<Instant>) {
        self.code_parse_clock_override.set(t);
    }

    /// 测试注入：把代码块解析调度状态归零（缓存/注册表/钉/stale/spawn 计数），使判别式断言
    /// 不被 `add_window_view` 首次 paint 自动 request+spawn 的中间态干扰（确定性，K26）。
    #[cfg(test)]
    pub(crate) fn code_parse_reset_for_test(&self) {
        self.code_parse.lock().unwrap().clear();
        self.code_parse_reg.borrow_mut().clear();
        self.code_parse_pins.borrow_mut().clear();
        self.code_parse_stale.borrow_mut().clear();
        self.code_parse_stale_hits.set(0);
        self.code_parse_spawn_count.set(0);
    }

    /// 代码块「上一份就绪高亮」查询（shape NotReady 分支复用旧 runs 的宿主实现；非
    /// `WyRenderHost::code_parse_stale` 的另有壳名——后者转发本方法）。同块判定：`src_line`
    /// 处仍须是 Code 块且围栏代码行数（aux）、语言未变（字符编辑不改变两者）→ 复用；
    /// 换块（含删除重建为段落）/换语言/行数增减 → `None`（陈旧结果不跨块）。
    /// 命中即自增 `code_parse_stale_hits`（测试判别「shape 走了陈旧复用分支」）。
    pub(crate) fn code_parse_stale_runs(
        &self,
        lang: &str,
        src_line: usize,
    ) -> Option<syntax::CodeLineRuns> {
        let bi = self.doc.block_index_for_line(src_line);
        let m = self.doc.block_meta(bi)?;
        if m.kind != RowKind::Code {
            return None;
        }
        let aux = m.aux;
        let stale = self.code_parse_stale.borrow();
        match stale.get(&src_line) {
            Some((s_aux, s_lang, runs)) if *s_aux == aux && s_lang.as_ref() == lang => {
                self.code_parse_stale_hits
                    .set(self.code_parse_stale_hits.get() + 1);
                Some(runs.clone())
            }
            _ => None,
        }
    }

    /// 测试访问：`code_parse_stale_runs` 命中复用次数（判别式断言 NotReady 走了陈旧复用）。
    #[cfg(test)]
    pub(crate) fn code_parse_stale_hits(&self) -> u64 {
        self.code_parse_stale_hits.get()
    }

    /// 测试注入：真跑后台解析改为只登记（`spawns` 照计、缓存占位 Pending）——确定性断言
    /// 用，完成由 `finish_code_parse` 手动模拟（K26 规避真后台竞态）。
    #[cfg(test)]
    pub(crate) fn code_parse_set_no_spawn(&self, v: bool) {
        self.code_parse_no_spawn.set(v);
    }

    /// 已发起的代码块解析任务计数（判别式断言：快键合并后 spawn 次数有界）。
    #[cfg(test)]
    pub(crate) fn code_parse_spawns(&self) -> u64 {
        self.code_parse_spawn_count.get()
    }

    /// 测试访问：围栏开关态（判别式断言：编辑闭合围栏后开放位翻转）。
    #[cfg(test)]
    pub(crate) fn fence_dbg_open(&self, src_line: usize) -> bool {
        self.fence_is_open(src_line)
    }

    /// 一个/多个代码块高亮就绪：**定向作废这些块的行整形缓存条目**（替代旧
    /// 「`code_parse_gen` 恒自增 + 进全局 shape_key」：全局键在代码块内每键打字（内容变 →
    /// 新内容解析完成 → gen++）时会让**整带所有块**（含无关段落）全量 miss 重排，真实
    /// 窗口顶部密集带 24-34ms/键、`bf.shape` 6-8ms）。改动后仅这些代码块（的旧纯文本
    /// 缓存行）被删，本帧/滚回带内由 Pass2 以新高亮重排该块，其余块保持命中。
    /// `src_lines` 可能是多个（内容完全相同的重复代码块共享同一解析键）。仅当任一
    /// src_line 仍在本帧带内（`frame.rows` 含它）才立即 `frame=None + notify` 强制本帧
    /// 换高亮——带外完成只删缓存、不打断帧（对齐 `on_math_ready` 的带内门控，消除多块
    /// 并发完成时的重建 churn）。
    pub(crate) fn on_code_parse_ready(&mut self, src_lines: &[usize], cx: &mut Context<Self>) {
        // 用「请求时刻捕获的块内容指纹」作废整形缓存，不用当刻 `src_line → block` 反查：
        // 增量编辑行平移后旧 src_line 反查会作废同一位置的无关块、漏作废真正的内容块
        // （P1-7 编辑错位）。指纹不随块下标/行号位移；块内容已变则旧指纹自然不匹配、
        // 作废无害（新内容早已按新指纹另排）。未登记钉（测试直接模拟就绪 / 换源后
        // 残留）回退当刻反查兜底——内容未变的块指纹等价，作废目标一致。
        let mut used: Vec<(usize, u64)> = Vec::new();
        let mut ids: Vec<u64> = Vec::new();
        {
            let pins = self.code_parse_pins.borrow();
            for &s in src_lines {
                match pins.get(&s) {
                    Some(&cid) => {
                        ids.push(cid);
                        used.push((s, cid));
                    }
                    None => ids.push(frame::block_content_id(
                        &self.doc,
                        self.doc.block_index_for_line(s),
                    )),
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        self.rd
            .borrow_mut()
            .shape_rows
            .borrow_mut()
            .invalidate_ids(&ids);
        let in_band = self.rd.borrow().frame.borrow().as_ref().is_some_and(|f| {
            f.rows.iter().any(|r| {
                let cid =
                    frame::block_content_id(&self.doc, self.doc.block_index_for_line(r.src_line));
                ids.contains(&cid)
            })
        });
        if in_band {
            *self.rd.borrow_mut().frame.borrow_mut() = None;
            cx.notify();
        }
        // 消费钉（一次性）：仅当钉仍等于本次所用指纹才删（期间同 src_line 有新请求
        // 覆盖为更新指纹 → 留给新任务的完成回调用）。
        {
            let mut pins = self.code_parse_pins.borrow_mut();
            for (s, cid) in used {
                if pins.get(&s) == Some(&cid) {
                    pins.remove(&s);
                }
            }
        }
    }
    /// 对**当前带内可见**公式发起离屏排版——按「只渲染窗口可见区域」原则（对齐
    /// `view`/`editor`）：不再开篇全量 claim 全篇 ~1.3 万公式。旧实现每个公式后台
    /// 光栅 10-20ms（debug），全量累计数百 CPU-秒 → 打满后台线程、UI 帧被拖慢 →
    /// 「还是很卡顿」。
    ///
    /// 消费**窗口化 `frame.rows`**（已整形的带内行：`extra.card = Math{latex}` 是块
    /// 卡片、`extra.inline_maths[].latex` 是行内公式）——滚入带的公式由 shape/splice
    /// 带出 → 这里按需 claim → 就绪后 `mgen++` 重建帧（卡片/行内 spacer 换真位图）。
    /// 幂等：已占用槽（含 Loading/Failed）不重复发起；主题色变化清缓存强制重排。
    /// 每次 paint 前调一次成本 = iterate `frame.rows`（≤ 带内行数）+ contains_key。
    pub(crate) fn sync_math(&mut self, cx: &mut Context<Self>, frame: &element::Frame) {
        // 换源（`install_open`）清 `math_slots` 收拢的旧文档公式位图纹理：本帧统一
        // `drop_image` 释放（install_open 无 cx，释放延迟到每帧这里；Arc 未 drop 前
        // 字节仍在、可重传，不丢渲染）。
        let pending = std::mem::take(&mut *self.pending_math_drop.borrow_mut());
        for img in pending {
            // K14：paint 期当前窗口不在 `App.windows` → defer 到帧末窗口复位后再 drop。
            self.defer_math_atlas_drop(cx, img);
        }
        let color = math_color(&self.rd.borrow().theme);
        let color_changed = self.math_color.borrow().as_ref() != Some(&color);
        if color_changed {
            self.math_color.borrow_mut().replace(color);
            // 主题色变化：旧位图颜色失效 → 槽与钉一并清空重渲；位图纹理同步
            // `drop_image` 释放（旧实现只 clear 槽、纹理留在 sprite atlas 只涨不降，
            // 反复切主题累积内存）。
            let old = self.math_slots.borrow_mut().drain_all();
            for s in old {
                if let MathSlot::Ready(img, _, _) = s {
                    // K14：同上——paint 期当前窗口漏删，帧末统一释放再 drop。
                    self.defer_math_atlas_drop(cx, img);
                }
            }
            // 主题色变化：旧位图颜色失效 → 钉一并清空（否则 Loading 期会画旧色）。
            self.clear_math_pins();
            // 主题色变化同时推进换代：与换源同语义，旧色在途任务的 claim_epoch 已过期
            // → 完成时被 `apply_math_slot_result` 拒写，不会晚到覆盖新色的 Loading/Ready 槽。
            self.math_epoch.set(self.math_epoch.get().wrapping_add(1));
        }
        // 遍历带内块 + 行内公式源（键 = 去定界符后的源码，同 zorite 的 MathStore）。
        // 不构造 sources Vec、不预克隆 LaTeX：已占用槽在稳态只做 touch/get（零堆分配），
        // 仅真正 claim Loading 时才复制键/源码并登记后台排版。
        for row in &frame.rows {
            let src_line = row.src_line;
            if let Some(element::BlockCard::Math { latex, .. }) = &row.extra.card {
                let s = latex.trim();
                if !s.is_empty() && s != "$$" {
                    let key = markdown_wysiwyg_engine::shape::block_math_key_ref(s);
                    self.sync_math_source(
                        cx,
                        key.as_ref(),
                        false,
                        config::math::MATH_PAD,
                        s,
                        src_line,
                        color,
                    );
                }
            }
            for m in &row.extra.inline_maths {
                let lx = m
                    .key
                    .as_ref()
                    .strip_prefix("inline:")
                    .unwrap_or(m.key.as_ref());
                if !lx.is_empty() {
                    self.sync_math_source(
                        cx,
                        m.key.as_ref(),
                        true,
                        config::math::INLINE_MATH_PAD,
                        lx,
                        src_line,
                        color,
                    );
                }
            }
        }
        // 行内注册表只保留仍在排版槽 LRU 中的键（含 Loading/Ready/Failed）：槽被淘汰或
        // 换源/换主题清空后的旧键不再出现在带内也永不会收到完成回调 → 裁掉，避免按编辑
        // 次数无限增长；仍保留 Ready 项直到 LRU 淘汰，保证完成回调/手动重放仍能按注册
        // 时捕获的块指纹精确作废（P1-7 行平移语义不变）。注册表规模因此受槽容量上界约束。
        {
            let slots = self.math_slots.borrow();
            self.inline_math_rows
                .borrow_mut()
                .retain(|k, _| slots.get(k.as_ref()).is_some());
        }
    }

    /// `sync_math` 的单公式处理：已占用槽（Ready/Loading/Failed，稳态绝大多数）只
    /// touch/get、不克隆键/LaTeX / 不入 Vec；仅 miss 才复制键与源码并 spawn 排版。
    #[allow(clippy::too_many_arguments)]
    fn sync_math_source(
        &mut self,
        cx: &mut Context<Self>,
        key: &str,
        is_inline: bool,
        pad: f32,
        latex: &str,
        src_line: usize,
        color: Hsla,
    ) {
        let mut slots = self.math_slots.borrow_mut();
        // 带内公式统一 touch：带内 = 最近使用，LRU 不赶在途/正在显示的公式
        // （Ready/Loading/Failed 一致；滚出带外久未回来的公式不再被 touch）。
        slots.touch(key);
        match slots.get(key) {
            Some(MathSlot::Ready(img, w, h)) => {
                // 已就绪（滚动回带/刷新帧）：同步录制该块「最近就绪位图」钉，
                // 使后续逐键 Loading 期有旧图可钉（防 Unicode 回退闪跳）。
                let pin = (img.clone(), *w, *h);
                drop(slots);
                self.set_math_pin(src_line, pin.0, pin.1, pin.2);
                return;
            }
            // Loading/Failed 已占用：幂等不重复发起。
            Some(_) => return,
            None => {}
        }
        let key_ss: SharedString = key.to_owned().into();
        // claim Loading：容量满且键不在场 → LRU 淘汰最久未用条目，其 Ready 位图
        // 纹理 defer 帧末 `drop_image` 释放（防纹理只涨不降；paint 期窗口感知见
        // `defer_math_atlas_drop`）。
        let write = slots.insert(key_ss.clone(), MathSlot::Loading);
        if let Some(MathSlot::Ready(img, _, _)) = write.evicted {
            // K14：同上——LRU 淘汰位图同为 paint 期释放，帧末统一 drop。
            self.defer_math_atlas_drop(cx, img);
        }
        drop(slots);
        // 行内公式仅在**真正 claim Loading** 时登记「所在行 + 块内容指纹」→ 完成时
        // 按指纹定向作废该行整形缓存（见 `inline_math_rows` 注释）。指纹在注册时刻
        // 捕获、随行平移稳定——`on_math_ready` 不再用当刻 `src_line → block` 反查
        // （P1-7）。已就绪/已在途的重复入带不重复登记。
        if is_inline {
            let mut rows = self.inline_math_rows.borrow_mut();
            let v = rows.entry(key_ss.clone()).or_default();
            if !v.iter().any(|(s, _)| *s == src_line) {
                let cid =
                    frame::block_content_id(&self.doc, self.doc.block_index_for_line(src_line));
                v.push((src_line, cid));
            }
        }
        // 离屏排版（纯 CPU；与 zorite `ensure_math_loaded` 同构）。
        let latex_owned = latex.to_owned();
        let color2 = color;
        // 换源守卫代号：claim 后若 `install_open` 换过源，本次光栅结果即属旧文档。
        let claim_epoch = self.math_epoch.get();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // 行内先试 `\textstyle …`（大算子转上下标、只压算子）；包层解析
                    // 失败（如某些环境命令）则回退原样排版，避免把好公式降级成 Unicode。
                    if is_inline {
                        let ts = format!("\\textstyle {latex_owned}");
                        markdown_wysiwyg_math::render_latex_with_pad(
                            &ts,
                            config::math::MATH_FONT_SIZE,
                            config::math::MATH_DPR,
                            color2,
                            pad,
                        )
                        .or_else(|| {
                            markdown_wysiwyg_math::render_latex_with_pad(
                                &latex_owned,
                                config::math::MATH_FONT_SIZE,
                                config::math::MATH_DPR,
                                color2,
                                pad,
                            )
                        })
                    } else {
                        markdown_wysiwyg_math::render_latex_with_pad(
                            &latex_owned,
                            config::math::MATH_FONT_SIZE,
                            config::math::MATH_DPR,
                            color2,
                            pad,
                        )
                    }
                    .map(|r| (r.image, r.width, r.height))
                })
                .await;
            let slot = match result {
                Some((img, w, h)) => MathSlot::Ready(img, w, h),
                None => MathSlot::Failed,
            };
            // 换源/主题色换代守卫：旧任务不写新文档槽、不触发就绪——新文档/新色会
            // 自行 claim/重排；其 Ready 位图纹理登记待释放。槽仍须为 Loading（未被
            // LRU 淘汰 / 清空），否则同样弃置结果。完成时 `math_gen` 由 `on_math_ready`
            // 自增，使帧/折叠计划按**真实位图高**重建（旧 `.is_none()` 恒假使卡片永远
            // 停在回退高 42px）。
            let applied = this
                .update(cx, |e, _| {
                    e.apply_math_slot_result(key_ss.as_ref(), slot, claim_epoch)
                })
                .unwrap_or(Ok(false));
            let became_ready = match applied {
                Ok(ready) => ready,
                Err(MathSlot::Ready(img, _, _)) => {
                    let _ = this.update(cx, |e, _| e.queue_math_drop(img));
                    false
                }
                Err(_) => false,
            };
            if became_ready {
                let _ = this.update(cx, |e, ecx| e.on_math_ready(&key_ss, ecx));
            }
        })
        .detach();
    }

    /// 一个公式排版完成：自增代数 → 帧缓存失效（下次 measure 以真实高度重建）。
    /// **定向作废**：行内公式（`"inline:…"`）→ 删除包含它的行整形缓存条目（行内
    /// spacer 宽/撑高依赖 slot 由 Loading→Ready 换代，不删则滚回带内命中旧行永不换
    /// 真图）。`$$` 显示块行在 Pass2 被 blocked、不入 `shape_rows`，无需作废。替代旧
    /// 「`mgen` 进全局 shape_key」——每个公式完成会让整带所有块（含无关段落）全 miss
    /// 重排一次（headless 实测 67/68 行整带重排）。
    /// **带门控**：完成的公式不在当前带内 → 只置代数 + 定向作废（保持候选高度一致，
    /// 滚动回带时由自然重建带上），不立即失效帧/重绘——滚过一片公式区时几十个后台光栅
    /// 完成不再各自打断一帧（消除数学密集段的滚动/空转卡顿）。在带内才立即失效（本帧换真图）。
    pub(crate) fn on_math_ready(&mut self, key: &str, cx: &mut Context<Self>) {
        if key.starts_with("inline:") {
            // 用「claim 时捕获的块内容指纹」作废（P1-7，见 `inline_math_rows` 注释）——
            // 不用当刻 `src_line → block` 反查：增量编辑行平移后旧 src_line 反查会作废
            // 同一位置的无关块、漏作废真正含该公式的块。带内行再按其**内容**（键相等）
            // 找到当前帧中仍含该公式的块补钉（行平移后注册时 src_line 已旧，但帧内行
            // 按内容匹配帧行块指纹仍精确覆盖）。
            let mut pinned: Vec<(usize, u64)> = Vec::new();
            // 按注册时的块指纹作废；注册表清理由 `sync_math` 末尾按槽态统一裁剪
            // （此处不删：P1-7 场景下带外手动回调/重复回调仍需按注册指纹作废）。
            if let Some(v) = self.inline_math_rows.borrow().get(key) {
                pinned.extend(v.iter().copied());
            }
            if let Some(f) = self.rd.borrow().frame.borrow().as_ref() {
                for r in &f.rows {
                    if r.extra.inline_maths.iter().any(|m| m.key.as_ref() == key) {
                        let cid = frame::block_content_id(
                            &self.doc,
                            self.doc.block_index_for_line(r.src_line),
                        );
                        pinned.push((r.src_line, cid));
                    }
                }
            }
            if !pinned.is_empty() {
                let mut ids: Vec<u64> = pinned.iter().map(|&(_, c)| c).collect();
                ids.sort_unstable();
                ids.dedup();
                self.rd
                    .borrow_mut()
                    .shape_rows
                    .borrow_mut()
                    .invalidate_ids(&ids);
            }
        }
        let in_band = self.rd.borrow().frame.borrow().as_ref().is_some_and(|f| {
            f.rows.iter().any(|r| {
                if let Some(element::BlockCard::Math { latex, .. }) = &r.extra.card
                    && markdown_wysiwyg_engine::shape::block_math_key_ref(latex).as_ref() == key
                {
                    return true;
                }
                r.extra.inline_maths.iter().any(|m| m.key.as_ref() == key)
            })
        });
        self.rd.borrow().invalidate_math_ready();
        if in_band {
            *self.rd.borrow_mut().frame.borrow_mut() = None;
            cx.notify();
        }
    }
}
