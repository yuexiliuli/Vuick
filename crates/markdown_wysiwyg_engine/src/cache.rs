//! 行整形缓存 / `.notdef` 自愈状态机 / 泛型 LRU 核心 / 布局代数函数（引擎渲染面）。
//!
//! 自宿主 `markdown_wysiwyg::wysiwyg/cache.rs` 迁入（纯结构移动）：宿主经
//! `wysiwyg::cache` re-export 别名保持全部既有路径（`cache::RowShapeCache` /
//! `cache::NotdefRetry` / `cache::height_epoch` …）；宿主的 `MathSlotCache`/
//! `CodeParseCache`（依赖宿主 `MathSlot` / `CodeParseKey`）留宿主 `wysiwyg/cache_host.rs`，
//! 仍经本模块的 `LruCache`/`CacheWrite`/`identity_key` 复用泛型核心。
use std::borrow::Borrow;
use gpui::Pixels;
use crate::element;

/// 基础布局代：`(struct_ver, mermaid_zoom, shaping 宽)` 折成一个 u64——**结构性内容**/宽度/
/// mermaid 缩放 任一变 → 整篇重建；非结构性编辑不改 `struct_ver` → 布局跨键复用，只做
/// Fenwick 点更新。mermaid 缩放（`zgen`）也进代：缩放只影响单张卡片高，但块高存在基础
/// 布局数组里，必须整篇重建一次才一致（缩放是低频操作，可接受；不复用稀疏 delta 路线）。
/// **不含 `mgen` 与图片代（`images_gen`）**：数学排版就绪只改**卡片高**（走 `fold_plan`
/// 稀疏 delta）、图片占位→真实/拖拽改宽只改**含图块高**（走 `patch_pending_image_heights`
/// 稀疏定向覆写）——基础布局里数学/图片块的 base 是普通段/占位估算高，与就绪/改宽无关
/// ⟹ 把 `mgen`/`images_gen` 放这里会让每个公式光栅完成/每 tick 图片拖拽都触发全 139k 块
/// Pass1 重建（M3 A4 前 `images_gen` 曾在代里：拖拽每 tick 2-5ms/10 万块近全量估算）。
/// 纯算术混淆（不做 SipHash：15.9 万块逐块键构造会吃掉 ~200ms）。
/// `theme_gen`（主题/字号代）：字号变化会改变所有行高/折行，必须进布局代；
/// 几何主题切换（字号/字体/行高变化）一并换代，避免旧字号的基础布局高度被复用。
/// 纯颜色主题切换走 `color_gen`（仅进帧匹配 `Frame.cgen`，不进任何布局键）。
pub fn height_epoch(struct_ver: u64, width_bits: u32, zgen: u64, theme_gen: u64) -> u64 {
    RenderEpoch {
        struct_ver,
        mermaid_zoom_gen: zgen,
        theme_gen,
        ..Default::default()
    }
    .height_epoch(width_bits)
}

/// 渲染/布局缓存的**视觉输入代次快照**（显式清单）：一切影响缓存的视觉输入代次都在
/// 这里列出，各缓存键由本结构的方法统一生成，新增视觉输入时只改这里，避免漏拼进
/// 某个键（`height_epoch`/`fold_plan`/`shape_key`/`fp_sets`/giant pin/mermaid 布局）。
///
/// **各键的显式失效矩阵**（保留既有稀疏增量能力——不是所有代次都进每个键）：
/// - 基础布局代 `height_epoch/layout_key`：`struct_ver`、宽度、`mermaid_zoom_gen`、`theme_gen`；
///   不含 `images_gen`/`math_gen`（图片/公式走稀疏覆写与 fold_plan delta）。
/// - 折叠计划 `fold_plan_keys`：`layout_epoch` + `regions_ver`/`math_gen`/`fold_ver`/
///   `math_source_ver`/`theme_gen`；`marker_key` 不含 `layout_epoch`（marker 身份与宽度无关）。
/// - marker 集合 `fp_sets_key`：`regions_ver`、`regions_shift_ver`、`fold_ver`。
/// - 行整形 `shape_key`：宽度、`mermaid_zoom_gen`（主题/颜色变化由 `invalidate_shaping_caches` 清表）。
/// - 帧代数 `frame_gens`（宽度锚点四元组）：`content_gen`、`images_gen`、`math_gen`、`mermaid_zoom_gen`；
///   纯颜色代 `color_gen` 单独进 `Frame.cgen`（`Frame::matches_epoch` / `frame_matches`），
///   不进 `frame_gens`（颜色切换不改几何，不打断宽度重排锚点）。
/// - 字形缓存代 `glyph_gen`：TableCellShapeKey / MathFallbackKey（`glyph_gen()`）。
/// - mermaid 解析只依赖 source（缓存键 = source）；布局键含 `theme_gen`/`mermaid_zoom_gen`/
///   宽度/实际 zoom/源内容 hash。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderEpoch {
    pub content_gen: u64,
    pub struct_ver: u64,
    pub regions_ver: u64,
    pub regions_shift_ver: u64,
    pub fold_ver: u64,
    pub math_gen: u64,
    pub theme_gen: u64,
    /// 纯颜色主题切换代：不推进 `theme_gen` / 不清基础布局，只进 `Frame.cgen` 帧匹配
    /// （旧色帧失配重建，避免窄宽探测/缓存收编复用旧色活跃帧）。
    pub color_gen: u64,
    pub math_source_ver: u64,
    pub mermaid_zoom_gen: u64,
    pub images_gen: u64,
    pub glyph_gen: u64,
}

impl RenderEpoch {
    /// 显式清单（与字段一一对应；矩阵测试核对清单无遗漏）。
    pub const FIELD_NAMES: &'static [&'static str] = &[
        "content_gen",
        "struct_ver",
        "regions_ver",
        "regions_shift_ver",
        "fold_ver",
        "math_gen",
        "theme_gen",
        "color_gen",
        "math_source_ver",
        "mermaid_zoom_gen",
        "images_gen",
        "glyph_gen",
    ];

    /// 基础布局代（与前 `height_epoch` 公式逐位一致）。
    pub fn height_epoch(&self, width_bits: u32) -> u64 {
        let a = self.struct_ver ^ (width_bits as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let b = (width_bits as u64).wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ self.mermaid_zoom_gen.wrapping_mul(0x243F_6A88_85A3_08D3)
            ^ self.theme_gen.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let x = a ^ b.rotate_left(32);
        x ^ x >> 33
    }

    /// 布局代别名（`height_epoch` 的统一命名入口）。
    pub fn layout_key(&self, width_bits: u32) -> u64 {
        self.height_epoch(width_bits)
    }

    /// 基础布局的**宽度族键**：与 [`Self::layout_key`] 同源但**不含 `struct_ver`**——
    /// 结构编辑换代后仍能按同一宽度/主题/缩放族找到编辑前布局，供增量 Pass1 复用。
    pub fn layout_family_key(&self, width_bits: u32) -> u64 {
        let mut e = *self;
        e.struct_ver = 0;
        e.height_epoch(width_bits)
    }

    /// 行整形缓存键：宽度 + mermaid 缩放。
    pub fn shape_key(&self, width_bits: u32) -> u64 {
        (width_bits as u64) ^ self.mermaid_zoom_gen
    }

    /// `fold_plan` 缓存键 `(key, marker_key)`（公式与迁移前逐位一致）。
    pub fn fold_plan_keys(&self, layout_epoch: u64) -> (u64, u64) {
        let key = layout_epoch
            ^ self.regions_ver.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ self.math_gen.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ self.fold_ver.wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ self.math_source_ver.wrapping_mul(0x2545_F491_4F6C_DD1D)
            ^ self.theme_gen.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let marker_key = self.regions_ver.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ self.math_gen.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ self.fold_ver.wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ self.math_source_ver.wrapping_mul(0x2545_F491_4F6C_DD1D)
            ^ self.theme_gen.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (key, marker_key)
    }

    /// `FoldPlanSets`（marker 集合）缓存键。
    pub fn fp_sets_key(&self) -> u64 {
        self.regions_ver.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ self.regions_shift_ver.wrapping_mul(0x296C_4EA9_6BE3_A5F1)
            ^ self.fold_ver.wrapping_mul(0x517C_C1B7_2722_0A95)
    }

    /// 帧缓存代四元组（`Frame.rgen/igen/mgen/zgen`）。
    pub fn frame_gens(&self) -> (u64, u64, u64, u64) {
        (
            self.content_gen,
            self.images_gen,
            self.math_gen,
            self.mermaid_zoom_gen,
        )
    }

    /// 字形排版缓存代（TableCell / MathFallback 键的 `generation`）。
    pub fn glyph_generation(&self) -> u64 {
        self.glyph_gen
    }

    /// mermaid 布局缓存键：源内容 hash + 主题代 + 宽度 + 实际缩放 + mermaid 缩放代。
    pub fn mermaid_layout_key(&self, source_hash: u64, width_bits: u32, zoom_bits: u32) -> u64 {
        let a = source_hash ^ (width_bits as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let b = (zoom_bits as u64).wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ self.theme_gen.wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ self.mermaid_zoom_gen.wrapping_mul(0x243F_6A88_85A3_08D3);
        let x = a ^ b.rotate_left(32);
        x ^ x >> 33
    }
}

/// 与 element prepaint 同式的可视带量程（q=512）：缩放锚定偏移写回后据此推导新带，
/// 保证 `prepare_font_zoom` 重建的帧与 measure/prepaint 一致（避免跨界二次重建与
/// `shape_band` 瞬态不一致）。`top` = 元素局部 y 的视口顶部（内容坐标）。
pub fn zoom_band_for_top(top: f32, viewport_h: Pixels) -> (f32, f32) {
    let q = 512.;
    let vh = viewport_h.as_f32().max(1.);
    (
        (((top - vh) / q).floor() * q).max(0.),
        ((top + 2. * vh) / q).ceil() * q,
    )
}

// ═══ 泛型 LRU 核心 ═══
// 三份手抄 LRU（RowShape / MathSlot / CodeParse）的「(clock,key) BTreeSet + 满容量淘汰 +
// 插入摘旧钟 + CacheWrite{old,evicted}」收敛于此。语义差异（查询是否 touch——MathSlot
// 是 `get` 不 touch / 外部 `touch`；淘汰是否返回——RowShape 需释放内部资源；键是否
// "携带代"）由各缓存**薄封装**保留（见 [`RowShapeCache`]/[`MathSlotCache`]/
// [`CodeParseCache`]），泛型核心只承担三份共有的「BTreeSet LRU + 满容量淘汰 + 插入
// 摘旧钟 + CacheWrite」。逐字段与三份旧实现对齐，行为零变化。

// `LruKey` 原为「`Clone + Ord + Hash + Eq`」的私有标记 trait；跨 crate 后因宿主的
// `CodeParseKey`（= `(SharedString, SharedString)` 类型别名）无法为外部 tuple 补
// 外部 trait 的 impl（orphan 规则）而移除——直接以四项 supertrait 作为
// `LruCache`/`LruEntry` 的泛型界，语义与旧标记 trait 逐字等同，`u64`/`SharedString`/
// `CodeParseKey` 均天然满足。

/// 一个缓存条目：值 + 最近使用钟 + 供 BTreeSet 组合键的 key。
///
/// `key` 对两类缓存分别为：
/// - RowShape（内容寻址 + 换代）：条目键 = 缓存键（内容指纹），换代的代键随值
///   `RowShapeEntry.key` 携带——重插同指纹时旧条目被摘钟、新条目复用同一 key ⇒
///   `(clock, key)` 组合键恒唯一（clock 更换即同 key 也严格有序）。
/// - MathSlot / CodeParse（简单键）：条目键 = 缓存键本身（`identity`）。
pub struct LruEntry<K: Clone + Ord + std::hash::Hash + Eq, V> {
    last_seen: u32,
    key: K,
    value: V,
}

/// 泛型 LRU 缓存（时钟序 BTreeSet 淘汰：对数找最久未用、对数插——替代每次满缓存插入
/// 全表扫 `min(last_seen)` 的 O(cap)）。读/写语义差异由各缓存薄封装决定：
/// - [`LruCache::get`]：不改顺序的纯查询（MathSlot paint 热路径、CodeParse `contains`）；
/// - [`LruCache::get_with_touch`]：命中即换新钟（MathSlot 外部 `touch`、CodeParse
///   `lookup`、RowShape 命中读）；
/// - [`LruCache::put`]：满容量且键不在场 → 淘汰 BTreeSet 队首（最久未用）；已存在同名
///   条目（换代重插）先摘旧钟。返回覆盖旧槽 + 被淘汰槽（[`CacheWrite`]）。
pub struct LruCache<K: Clone + Ord + std::hash::Hash + Eq, V, S = std::collections::hash_map::RandomState> {
    /// 缓存键 → 条目（`RowShapeCache.entries` 测试断言读它）。
    pub(crate) entries: std::collections::HashMap<K, LruEntry<K, V>, S>,
    /// `(last_seen, key)` 升序 LRU 索引：首元素即最久未用条目；组合键用 `key` 解
    /// `last_seen` 相同（u32 clock 回绕后）的歧义，淘汰顺序确定。
    lru: std::collections::BTreeSet<(u32, K)>,
    cap: usize,
    clock: u32,
}

impl<K: Clone + Ord + std::hash::Hash + Eq, V: Clone, S: Default + std::hash::BuildHasher>
    LruCache<K, V, S>
{
    pub fn new(cap: usize) -> Self {
        Self {
            entries: std::collections::HashMap::default(),
            lru: std::collections::BTreeSet::new(),
            cap,
            clock: 0,
        }
    }

    /// 纯查询（O(1)，不移动 LRU 次序；paint/形状热路径）。`Q: Borrow<K>` 使
    /// `&str`/`&u64` 等借键直接命中 HashMap，**零分配**（MathSlot 旧实现同款）。
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        self.entries.get(key).map(|e| &e.value)
    }

    /// 命中：更新访问钟并返回条目。内部换钟 = 移除旧 `(last_seen, key)` 再插新钟
    /// （`clock` 单调进、组合键唯一 → 绝不残留过期键）。
    pub fn get_with_touch<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        let e = self.entries.get_mut(key)?;
        let last = e.last_seen;
        e.last_seen = self.clock;
        self.lru.remove(&(last, e.key.clone()));
        self.lru.insert((self.clock, e.key.clone()));
        self.clock = self.clock.wrapping_add(1);
        Some(&mut e.value)
    }

    /// 标记「最近使用」（键不在场则 no-op）。`clock` 换钟同 [`Self::get_with_touch`]。
    pub fn touch<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        let Some(e) = self.entries.get_mut(key) else {
            return;
        };
        let last = e.last_seen;
        e.last_seen = self.clock;
        self.lru.remove(&(last, e.key.clone()));
        self.lru.insert((self.clock, e.key.clone()));
        self.clock = self.clock.wrapping_add(1);
    }

    /// 插入/替换：满容量且键不在场 → LRU 淘汰 BTreeSet 队首（最久未用条目，`evicted`
    /// 交调用方释放，如 `MathSlot::Ready` 位图纹理）；已存在同名条目（换代重插）先摘
    /// 旧钟再重插（`old` = 被覆盖旧值）。`key_of` 给条目写 key（RowShape 的 content 键
    /// 派生；MathSlot/CodeParse 恒 `identity`）。
    pub fn put(
        &mut self,
        key: K,
        value: V,
        key_of: impl Fn(&K, &V) -> K,
    ) -> CacheWrite<V> {
        let mut evicted = None;
        if self.entries.len() >= self.cap
            && !self.entries.contains_key(&key)
            && let Some((_, k)) = self.lru.iter().next()
        {
            let k = k.clone();
            let last = self.entries[&k].last_seen;
            self.lru.remove(&(last, k.clone()));
            evicted = self.entries.remove(&k).map(|e| e.value);
        }
        let old = if let Some(e) = self.entries.get(&key) {
            let last = e.last_seen;
            self.lru.remove(&(last, key.clone()));
            Some(e.value.clone())
        } else {
            None
        };
        let entry_key = key_of(&key, &value);
        self.entries.insert(
            key.clone(),
            LruEntry {
                last_seen: self.clock,
                key: entry_key,
                value,
            },
        );
        self.lru.insert((self.clock, key));
        self.clock = self.clock.wrapping_add(1);
        CacheWrite { old, evicted }
    }

    /// 按键移除（返回被移除的值；测试/定向作废用）。
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        let e = self.entries.remove(key)?;
        self.lru.remove(&(e.last_seen, e.key));
        Some(e.value)
    }

    /// 全部取走并清空（换源 / 主题色变化整批清除；调用方负责释放 `Ready` 纹理）。
    pub fn drain_all(&mut self) -> Vec<V> {
        self.lru.clear();
        self.entries.drain().map(|(_, e)| e.value).collect()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        self.entries.contains_key(key)
    }

    pub fn keys(&self) -> std::collections::hash_map::Keys<'_, K, LruEntry<K, V>> {
        self.entries.keys()
    }
}

/// 一次缓存写入的结果：覆盖的旧槽 + 被 LRU 淘汰的槽。淘汰槽（`MathSlot::Ready` 的
/// 位图纹理）由调用方负责释放（`cx.drop_image`）——本仓唯一带 GPU 纹理的缓存值。
pub struct CacheWrite<T> {
    pub old: Option<T>,
    pub evicted: Option<T>,
}

pub fn identity_key<K: Clone, V>(k: &K, _v: &V) -> K {
    k.clone()
}

/// 一整行（块）的**整形内容缓存**（内容寻址，键 = 块内容指纹 `block_content_id`）。
/// 滚动/带重建时复用已整形块，不再把可视带整批重 shape（`shape_line` ）并为每个代码块
/// 重跑 syntect——结构密集代码文档「滚动每档 65ms」的主因（对齐 `view` 的行虚拟化复用
/// + `editor` 「只重排变更区」的原则）。
///
/// - 键 = 内容指纹（kind/跨度/**块自身全部源码字节**，见 `frame::block_content_id`）^
///   换代键 `key`（宽度/mermaid 缩放）：**不随块下标/行号位移**——结构编辑（Enter/合并）
///   后位移但内容未变的块指纹不变 → 命中旧行，免整带重排（旧实现按块下标键，结构编辑让
///   后缀块下标全位移 → 整带 miss 重排 ~6ms debug）；内容真正变化的块指纹变 → 自然 miss。
///   修复后（P1-C1）指纹含**中段/单行正文**，不再只看首+次末行（同首/次末行、中段不同
///   的两块此前同键 → 错误复用前块整形行）。
/// - 内容变化靠指纹覆盖；数学就绪/图片尺寸给特定块换高 → `invalidate_ids` 定向作废；
///   换源/主题字号变化 → 整体 `clear`。
/// - 结构性编辑（块数/块序变）/ 换源 / 主题字号变化 → 整体 `clear`。
/// - caret 严格落在**含行内公式的文本行**时会 reveal（shape 依赖光标）→ 该行不缓存
///   （调用方 `caret_dep` 判定）。
/// - 容量上限见 [`config::limits::SHAPED_ROW_CACHE_CAP`]，超出按最近最少使用淘汰。
///   淘汰用 `lru` 索引（`(last_seen, id)` 组合键升序 `BTreeSet`）取首元素 = 最久未用条目，
///   O(log cap)/插——替代旧实现每次满缓存插入都全表扫 `min(last_seen)` 的 O(cap)（滚动超
///   大文档 ≈14k 次插 × 16k 表项比较）。
pub struct RowShapeCache {
    /// 内容指纹 → 条目（`frame::block_content_id` 键；`shape_rows_has` 测试断言读它）。
    pub entries: LruCache<u64, RowShapeEntry, rustc_hash::FxBuildHasher>,
}

#[derive(Clone)]
pub struct RowShapeEntry {
    key: u64,
    row: std::rc::Rc<element::ShapedRow>,
}

impl RowShapeCache {
    pub fn new(cap: usize) -> Self {
        Self {
            entries: LruCache::new(cap),
        }
    }
    /// 命中：更新访问钟并返回 `Rc`（浅克隆即可取得行，heavy 数据全是 Arc/Rc）。
    /// 键换代（`RowShapeEntry.key != 查询 key`）→ 不命中、也不移动 LRU 次序。
    pub fn get(&mut self, id: u64, key: u64) -> Option<std::rc::Rc<element::ShapedRow>> {
        // 键在场且一致才更新访问钟（换代不 touch）；先只读判定再取行克隆。
        if !self.key_mismatch_unchecked(id, key) {
            return None;
        }
        let row = self.entries.entries.get_mut(&id).unwrap().value.row.clone();
        self.entries.touch(&id);
        Some(row)
    }
    /// 键在场且一致（换代/key 一致才更新访问钟）。
    fn key_mismatch_unchecked(&self, id: u64, key: u64) -> bool {
        self.entries
            .entries
            .get(&id)
            .is_some_and(|e| e.value.key == key)
    }
    /// 该块存在**但键已换代**（宽度/mermaid 缩放变化把旧行逐出）——与"从未缓存"区分：
    /// 换代重排时旧 `settled/verified/attempts` 判决对应的是上一代结果，应作废重来。
    pub fn key_mismatch(&self, id: u64, key: u64) -> bool {
        self.entries
            .entries
            .get(&id)
            .is_some_and(|e| e.value.key != key)
    }
    /// 插入（新行）；容量满时淘汰 LRU 索引首元素（最久未用条目）。返回缓存的 `Rc`。
    /// 换代重插同指纹：旧条目被摘钟后新条目复用同一 cache 键（`(clock, id)` 组合键恒
    /// 唯一，见 [`LruEntry`] 注释）。本缓存不向调用方返回淘汰/覆盖的旧行（旧实现同；
    /// 行内 heavy 数据是 Arc/Rc，局部丢弃即释放引用）。
    pub fn put(
        &mut self,
        id: u64,
        key: u64,
        row: element::ShapedRow,
    ) -> std::rc::Rc<element::ShapedRow> {
        let rc = std::rc::Rc::new(row);
        let _ = self.entries.put(
            id,
            RowShapeEntry {
                key,
                row: rc.clone(),
            },
            identity_key,
        );
        rc
    }
    /// 逐个作废（数学就绪/内容变化的受影响块；键 = 内容指纹）。
    pub fn invalidate_ids(&mut self, ids: &[u64]) {
        for &b in ids {
            self.entries.remove(&b);
        }
    }
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 含 `.notdef`（回退未命中）块的**真实平台重排次数**上限。gpui 的 `LineLayoutCache`
/// 把平台 `layout_line` 结果按 `(text, font, runs)` 键缓存、与 wrap-width 无关——扰动
/// 宽度永远打不到 DWrite（115c131 的失败根因）。因此自愈改走「冷却一帧」：每次真实
/// 重排后让该键一帧不被引用 → 两帧缓存自然淘汰 → 下一次重排才是新键、真打到平台。
/// 连续 `NOTDEF_RETRY_ATTEMPTS` 次真实平台重排仍坏 → 判定字符确实无字形（正确显示
/// tofu），落入 `settled` 从此不再重排空转。冷启动 DWrite 首次 shape 回退字形可能给
/// .notdef、第二次同 (font,size) 即正常——**自愈约 3 帧就够**；8 次（≈0.27s@30fps）
/// 比 3 帧仍富余、又比旧值 15 次（≈0.5s）减半冗余（M5-B4 瘦身）；重试仅在真 notdef
/// 时才占预算，普通文本零成本。
pub const NOTDEF_RETRY_ATTEMPTS: u32 = 8;

// ═══ M4 跳过归档：本仓 P1 冷启动 emoji 缺陷的**永久驻留防御**（勿删）═══
// P1 冷启动 emoji：Windows COLR 光栅失败被字模缓存钉住，上游 zed（含 93d7456）未修；
// M4 vendor gpui_windows+[patch] 已决定跳过 → 本组件为本仓永久驻留防御，勿删；若升级
// gpui 或引入 vendor 修复可整体移除并删除本注释。
// 本类型（+ `NOTDEF_RETRY_ATTEMPTS`）与宿主 `warm.rs`、宿主 Pass2 的 notdef/回退校验
// 桥接同属这套防御体系：`verified`（非零占位字形校验）、`last`（冷却帧几何复用防闪跳）、
// `cool_start`/`verify_cool`（冷却一帧破 LineLayoutCache 自愈）共为一块，改任何一处
// 前先读 `WY_NOTDEF_DEBUG` 实测取证（`docs/debug-envs.md`），勿各自裁剪。

/// `.notdef`（回退未命中）坏块的自愈状态机（被宿主 [`element::build_frame`] Pass2 驱动）。
/// 每次「真实平台重排」出 notdef 后登记一次并转冷却；冷却帧**不调用 gpui shape**——
/// 让 `LineLayoutCache` 里该 (text,font,runs) 键自然过期（两帧缓存只在当前/上一帧存
/// 活），下一次重排才是全新键、真的重新打到 DWrite。回退解析成功（或任何冷却行恢复）
/// 即整体标记「回退已温」，此后 notdef = 确无字形、直接入缓存不再空转。
#[derive(Default)]
pub struct NotdefRetry {
    /// 块 → 已做的真实平台重排次数（达到 [`NOTDEF_RETRY_ATTEMPTS`] 上限 → `settled`）。
    pub attempts: rustc_hash::FxHashMap<usize, u32>,
    /// 处于冷却帧的块（下一帧不 shape，复用 `last` 几何）。
    pub cooling: rustc_hash::FxHashSet<usize>,
    /// 已判定「确无字形」的块：命中缓存时不再当 miss 重排（稳定，避免空转）。
    pub settled: rustc_hash::FxHashSet<usize>,
    /// 冷却帧用于继续显示的上一份 notdef 行（几何与新鲜重排一致，不闪跳）。
    pub last: rustc_hash::FxHashMap<usize, std::rc::Rc<element::ShapedRow>>,
    /// 已做过「回退字形校验重排」的块：冷启动首次 shape 用到回退字体（❗⚠✅ 等）时，
    /// DWrite 可能给非零但错误的占位字形（非 .notdef，glyph id≠0 检测不到）→ 冷却一次
    /// 强制第二次真实重排并缓存那次结果；标记后直接走正常缓存。
    pub verified: rustc_hash::FxHashSet<usize>,
}

impl NotdefRetry {
    /// 单块状态整体作废（内容编辑/前缀保留外块）。
    pub fn clear_block(&mut self, block: usize) {
        self.attempts.remove(&block);
        self.cooling.remove(&block);
        self.settled.remove(&block);
        self.verified.remove(&block);
        self.last.remove(&block);
    }

    /// 干净排成功后的收尾：清 notdef 重试循环（attempts/cooling/settled/last），
    /// **保留**回退校验标记 `verified`。同一（text,font,runs）的回退字形解析与折行宽无关，
    /// 一次校验即长期有效（`verified` 的原始语义就是「已做第二次真实重排、此后直接走正常
    /// 缓存」）。若连 verified 一起清掉，任何一次缓存 miss 重建（滚动/点击清帧/宽度换代）
    /// 都会重新走 `fallback-verify`「首排不缓存→冷却→次排」——而首排回退字形 advance 不稳定
    /// （真机实测书尾注释章 [!90] 行 776 vs 782，差 6px）→ 同一行相邻帧按两种 wrap 显示
    /// （句号跨行翻转）。`clear_stale`（换代）/`retain_prefix`（编辑）才是 verified 的正确
    /// 回收点。
    pub fn clear_notdef_keep_verified(&mut self, block: usize) {
        self.attempts.remove(&block);
        self.cooling.remove(&block);
        self.settled.remove(&block);
        self.last.remove(&block);
    }

    /// 「换代」作废：块被**新代**键重新整形前，清掉上一代的判决（attempts/settled/
    /// verified/last），**保留**冷却位——冷却帧仍复用上一份几何，换代重排不闪跳。
    /// 作用：图片解码完成触发 `igen` 换代重建时，若某块曾在 DWrite 退化期（解码卡顿
    /// 窗口）被误判 `settled`（预算烧光）或 `verified`（非零占位字形），换代后重新
    /// 校验/重试即可自愈，不再整次运行永久豆腐块。
    pub fn clear_stale(&mut self, block: usize) {
        self.attempts.remove(&block);
        self.settled.remove(&block);
        self.verified.remove(&block);
        self.last.remove(&block);
    }

    /// 前缀保留：结构编辑后下标 < `keep` 的块未位移，重试/冷却/settled 状态保留。
    pub fn retain_prefix(&mut self, keep: usize) {
        if keep == 0 {
            self.clear();
            return;
        }
        self.attempts.retain(|&k, _| k < keep);
        self.cooling.retain(|&k| k < keep);
        self.settled.retain(|&k| k < keep);
        self.verified.retain(|&k| k < keep);
        self.last.retain(|&k, _| k < keep);
    }

    pub fn clear(&mut self) {
        self.attempts.clear();
        self.cooling.clear();
        self.settled.clear();
        self.verified.clear();
        self.last.clear();
    }
}

/// 冷启动回退自愈诊断：`WY_NOTDEF_DEBUG=1` 时把首启探针/重试/给出的过程打到 stderr，
/// 用于在真实 Windows 首启复现 `.notdef` 豆腐块问题时拿到确切证据（不开启则零开销）。
#[inline]
pub fn notdef_debug(args: std::fmt::Arguments<'_>) {
    if std::env::var_os("WY_NOTDEF_DEBUG").is_some() {
        eprintln!("[WY-NOTDEF] {args}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::WyRenderModel;
    use crate::theme::WyTheme;

    fn test_theme() -> WyTheme {
        use markdown::view::style::StyleParams;
        let sp = StyleParams {
            mono: "monospace".into(),
            fg: gpui::Hsla::default(),
            muted_fg: gpui::Hsla::default(),
            code_bg: gpui::Hsla::default(),
            code_inline_fg: gpui::Hsla::default(),
            code_inline_bg: gpui::Hsla::default(),
            divider: gpui::Hsla::default(),
            accent: gpui::Hsla::default(),
            link: gpui::Hsla::default(),
            quote_bg: gpui::Hsla::default(),
            table_head_bg: gpui::Hsla::default(),
            mermaid_accents: [gpui::Hsla::default(); 6],
            mermaid_border: gpui::Hsla::default(),
            para_size: gpui::px(16.),
            para_line: gpui::px(23.2),
            code_size: gpui::px(14.),
            code_line: gpui::px(20.8),
            is_dark: false,
        };
        WyTheme::from_style(
            &sp,
            gpui::font(gpui::SharedString::from("monospace")),
            gpui::px(16.),
        )
    }

    fn dummy_row(src_line: usize) -> element::ShapedRow {
        use std::rc::Rc;
        element::ShapedRow {
            src_line,
            src_lines: src_line..src_line + 1,
            wrapped: Rc::new(Vec::new()),
            has_non_ascii: false,
            sub_heights: vec![gpui::px(20.)],
            byte_map: Rc::new(Vec::new()),
            editable: false,
            multi_offsets: Rc::new(Vec::new()),
            code_ranges: Rc::new(Vec::new()),
            lh: gpui::px(20.),
            x_off: gpui::px(0.),
            align_offsets: Rc::new(Vec::new()),
            height: gpui::px(20.),
            top: gpui::px(0.),
            kind: markdown::ir::IrKind::Paragraph,
            quoted: false,
            table: None,
            table_edit: None,
            image: None,
            mm: None,
            extra: Rc::new(element::RowExtra::default()),
        }
    }

    fn fb_layout(max_line_w: f32) -> std::rc::Rc<crate::model::MathFallbackLayout> {
        std::rc::Rc::new(crate::model::MathFallbackLayout {
            lines: Vec::new(),
            n: 0,
            max_line_w,
        })
    }

    /// 统一键生成器的**显式失效矩阵**（纯键层面）：每个代次只进它应当影响的键，
    /// 未受影响键保持不变（防新增视觉输入漏拼 / 误清）。
    #[test]
    fn render_epoch_key_matrix_matches_expected_invalidation() {
        let base = RenderEpoch::default();
        let width = 600.0f32.to_bits();
        let e0_layout = base.height_epoch(width);
        let e0_shape = base.shape_key(width);
        let e0_fold = base.fold_plan_keys(e0_layout);
        let e0_fp = base.fp_sets_key();
        let e0_frame = base.frame_gens();
        let e0_mer = base.mermaid_layout_key(1234, width, 1.0f32.to_bits());

        // 逐字段单点变化，断言「受影响键变 / 未受影响键不变」。
        let cases: [(&str, RenderEpoch); 12] = [
            ("content_gen", RenderEpoch { content_gen: 1, ..base }),
            ("struct_ver", RenderEpoch { struct_ver: 1, ..base }),
            ("regions_ver", RenderEpoch { regions_ver: 1, ..base }),
            ("regions_shift_ver", RenderEpoch { regions_shift_ver: 1, ..base }),
            ("fold_ver", RenderEpoch { fold_ver: 1, ..base }),
            ("math_gen", RenderEpoch { math_gen: 1, ..base }),
            ("theme_gen", RenderEpoch { theme_gen: 1, ..base }),
            ("color_gen", RenderEpoch { color_gen: 1, ..base }),
            ("math_source_ver", RenderEpoch { math_source_ver: 1, ..base }),
            ("mermaid_zoom_gen", RenderEpoch { mermaid_zoom_gen: 1, ..base }),
            ("images_gen", RenderEpoch { images_gen: 1, ..base }),
            ("glyph_gen", RenderEpoch { glyph_gen: 1, ..base }),
        ];
        assert_eq!(RenderEpoch::FIELD_NAMES.len(), cases.len(), "清单与矩阵同步");
        for (name, e) in cases {
            assert_eq!(
                name,
                // 与 FIELD_NAMES 顺序一致核对（仅防清单漂移）
                RenderEpoch::FIELD_NAMES[cases.iter().position(|(n, _)| *n == name).unwrap()],
            );
            let layout = e.height_epoch(width);
            let shape = e.shape_key(width);
            let fold = e.fold_plan_keys(layout);
            let fp = e.fp_sets_key();
            let frame = e.frame_gens();
            let mer = e.mermaid_layout_key(1234, width, 1.0f32.to_bits());

            let exp_layout = matches!(name, "struct_ver" | "theme_gen" | "mermaid_zoom_gen");
            let exp_shape = matches!(name, "mermaid_zoom_gen");
            let exp_fp = matches!(name, "regions_ver" | "regions_shift_ver" | "fold_ver");
            let exp_fold_key = matches!(
                name,
                "regions_ver" | "fold_ver" | "math_gen" | "math_source_ver" | "theme_gen"
                    | "struct_ver" | "mermaid_zoom_gen"
            );
            let exp_marker = matches!(
                name,
                "regions_ver" | "fold_ver" | "math_gen" | "math_source_ver" | "theme_gen"
            );
            let exp_frame = matches!(name, "content_gen" | "images_gen" | "math_gen" | "mermaid_zoom_gen");
            let exp_mer = matches!(name, "theme_gen" | "mermaid_zoom_gen");

            assert_eq!(layout != e0_layout, exp_layout, "{name}: layout_epoch 失效矩阵");
            assert_eq!(shape != e0_shape, exp_shape, "{name}: shape_key 失效矩阵");
            assert_eq!(fp != e0_fp, exp_fp, "{name}: fp_sets_key 失效矩阵");
            assert_eq!(fold.0 != e0_fold.0, exp_fold_key, "{name}: fold_plan key 失效矩阵");
            assert_eq!(fold.1 != e0_fold.1, exp_marker, "{name}: fold marker_key 失效矩阵");
            assert_eq!(frame != e0_frame, exp_frame, "{name}: frame_gens 失效矩阵");
            assert_eq!(mer != e0_mer, exp_mer, "{name}: mermaid_layout_key 失效矩阵");
            assert_eq!(e.glyph_generation() != base.glyph_generation(), name == "glyph_gen");
            assert_eq!(e.color_gen != base.color_gen, name == "color_gen");
        }
        // 宽度与源内容显式入各自键；不同宽度不误改 mermaid 解析（解析键仅源）。
        assert_ne!(base.height_epoch(700.0f32.to_bits()), e0_layout);
        assert_ne!(base.shape_key(700.0f32.to_bits()), e0_shape);
        assert_ne!(
            base.mermaid_layout_key(5678, width, 1.0f32.to_bits()),
            e0_mer
        );
        assert_ne!(
            base.mermaid_layout_key(1234, width, 2.0f32.to_bits()),
            e0_mer
        );
    }

    /// 模型事务入口矩阵：各 `invalidate_*` 只清应清缓存、只推进应推进代次；
    /// glyph/notdef 重试不清行整形/布局；主题变化清 FoldPlan/TableCell/MathFallback；
    /// 换源/全量失效清 RowShape/Mermaid 缓存。
    #[test]
    fn model_invalidation_transactions_matrix_preserves_unrelated_caches() {
        use crate::cache::RowShapeCache;
        let _ = std::any::type_name::<RowShapeCache>();
        let rd = std::cell::RefCell::new(WyRenderModel::new(test_theme()));
        let width = 600.0f32.to_bits();

        // 填充代表缓存：RowShapeCache 一条、MathFallbackCache 一条、mermaid 解析/卡高一条。
        {
            let rdg = rd.borrow();
            rdg.shape_rows.borrow_mut().put(42, 0, dummy_row(0));
            rdg.math_fallback_cache.borrow_mut().put(
                crate::model::MathFallbackKey {
                    latex: "x".into(),
                    font: gpui::Font::default(),
                    font_size_bits: 16.0f32.to_bits(),
                    color_bits: [0; 4],
                    generation: 0,
                },
                fb_layout(10.),
            );
        }
        let _ = crate::mermaid_cache::card_height(&rd, "graph TD\nA-->B");
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1);
        assert_eq!(rd.borrow().math_fallback_cache.borrow().len(), 1);
        assert_eq!(rd.borrow().mermaid_cache.borrow().parsed_len(), 1);

        // 1) glyph / notdef 重试：推进 glyph_gen + 清 TableCell/MathFallback；不清 RowShape/FoldPlan/Mermaid。
        let g0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_glyph_caches();
        let g1 = rd.borrow().render_epoch();
        assert_eq!(g1.glyph_gen, g0.glyph_gen + 1);
        assert_eq!(rd.borrow().math_fallback_cache.borrow().len(), 0, "glyph 换代清数学回退");
        assert_eq!(rd.borrow().table_cell_cache.borrow().len(), 0, "glyph 换代清表格单元");
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1, "glyph 换代不误清行整形");
        assert_eq!(g1.height_epoch(width), g0.height_epoch(width), "glyph 换代不改布局代");
        assert_eq!(g1.fold_plan_keys(g0.height_epoch(width)), g0.fold_plan_keys(g0.height_epoch(width)));
        assert_eq!(rd.borrow().mermaid_cache.borrow().parsed_len(), 1, "glyph 换代不误清 mermaid");

        // 2) 图片尺寸：只改帧代，不进基础布局代 / fold 键 / 整型键。
        let i0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_images();
        let i1 = rd.borrow().render_epoch();
        assert_ne!(i1.frame_gens(), i0.frame_gens());
        assert_eq!(i1.height_epoch(width), i0.height_epoch(width), "图片高走稀疏覆写不进布局代");
        assert_eq!(i1.fold_plan_keys(i1.height_epoch(width)), i0.fold_plan_keys(i0.height_epoch(width)));
        assert_eq!(i1.shape_key(width), i0.shape_key(width));
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1);

        // 3) 数学就绪 / source：只影响 fold_plan 键（与 source 同），不进布局代/fp_sets。
        let m0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_math_ready();
        let m1 = rd.borrow().render_epoch();
        assert_ne!(m1.frame_gens(), m0.frame_gens());
        assert_ne!(
            m1.fold_plan_keys(m0.height_epoch(width)).0,
            m0.fold_plan_keys(m0.height_epoch(width)).0
        );
        assert_eq!(m1.fp_sets_key(), m0.fp_sets_key(), "数学就绪不改 marker 集合");
        assert_eq!(m1.height_epoch(width), m0.height_epoch(width));
        let s0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_math_source();
        let s1 = rd.borrow().render_epoch();
        assert_ne!(
            s1.fold_plan_keys(s0.height_epoch(width)).1,
            s0.fold_plan_keys(s0.height_epoch(width)).1
        );
        assert_eq!(s1.fp_sets_key(), s0.fp_sets_key());
        assert_eq!(s1.frame_gens(), s0.frame_gens(), "math_source 不进帧代");

        // 4) 结构编辑 / 区域 / 折叠：各进各自键，不误清 RowShape。
        let p0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_struct();
        let p1 = rd.borrow().render_epoch();
        assert_ne!(p1.height_epoch(width), p0.height_epoch(width), "结构编辑换布局代");
        assert_eq!(p1.fp_sets_key(), p0.fp_sets_key());
        assert_eq!(p1.fold_plan_keys(p1.height_epoch(width)).1, p0.fold_plan_keys(p0.height_epoch(width)).1, "结构编辑 marker_key 不变");
        let r0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_regions();
        let r1 = rd.borrow().render_epoch();
        assert_ne!(r1.fp_sets_key(), r0.fp_sets_key());
        assert_ne!(r1.fold_plan_keys(r0.height_epoch(width)).1, r0.fold_plan_keys(r0.height_epoch(width)).1);
        assert_eq!(r1.height_epoch(width), r0.height_epoch(width));
        let sh0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_regions_shift();
        let sh1 = rd.borrow().render_epoch();
        assert_ne!(sh1.fp_sets_key(), sh0.fp_sets_key());
        assert_eq!(sh1.fold_plan_keys(sh0.height_epoch(width)), sh0.fold_plan_keys(sh0.height_epoch(width)));
        let f0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_fold();
        let f1 = rd.borrow().render_epoch();
        assert_ne!(f1.fp_sets_key(), f0.fp_sets_key());
        assert_ne!(f1.fold_plan_keys(f0.height_epoch(width)).1, f0.fold_plan_keys(f0.height_epoch(width)).1);
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1, "区域/折叠/结构事务自身不清行整形");

        // 5) mermaid zoom：布局代/整形键/fold 键/布局键变化；marker_key 不变；解析缓存保留。
        let z0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_mermaid_zoom();
        let z1 = rd.borrow().render_epoch();
        assert_ne!(z1.height_epoch(width), z0.height_epoch(width));
        assert_ne!(z1.shape_key(width), z0.shape_key(width));
        assert_ne!(
            z1.mermaid_layout_key(9, width, 1.0f32.to_bits()),
            z0.mermaid_layout_key(9, width, 1.0f32.to_bits())
        );
        assert_ne!(z1.fold_plan_keys(z1.height_epoch(width)).0, z0.fold_plan_keys(z0.height_epoch(width)).0);
        assert_eq!(z1.fold_plan_keys(z1.height_epoch(width)).1, z0.fold_plan_keys(z0.height_epoch(width)).1);
        assert_eq!(rd.borrow().mermaid_cache.borrow().parsed_len(), 1, "缩放不重解析源");

        // 6) 主题变化事务：theme_gen 推进、FoldPlan 清空、布局代与 fold 键变化（字形缓存
        //    留给随后全量 invalidate_shaping_caches 统一清一次）；全量失效清 RowShape +
        //    Mermaid + MathFallback 且 glyph_gen 只推进一次（不得双增）。
        *rd.borrow().fp_sets.borrow_mut() = None;
        rd.borrow().math_fallback_cache.borrow_mut().put(
            crate::model::MathFallbackKey {
                latex: "theme-probe".into(),
                font: gpui::Font::default(),
                font_size_bits: 16.0f32.to_bits(),
                color_bits: [0; 4],
                generation: 0,
            },
            fb_layout(10.),
        );
        let t0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_theme();
        let t1 = rd.borrow().render_epoch();
        assert_eq!(t1.theme_gen, t0.theme_gen + 1);
        assert_eq!(t1.color_gen, t0.color_gen + 1, "几何主题变化同步推进颜色代");
        assert_eq!(t1.glyph_gen, t0.glyph_gen, "主题事务自身不推进字形代（由全量塑形失效统一推进）");
        assert_ne!(t1.height_epoch(width), t0.height_epoch(width));
        assert_ne!(t1.fold_plan_keys(t1.height_epoch(width)).0, t0.fold_plan_keys(t0.height_epoch(width)).0);
        assert_ne!(t1.fold_plan_keys(t1.height_epoch(width)).1, t0.fold_plan_keys(t0.height_epoch(width)).1);
        assert_eq!(rd.borrow().math_fallback_cache.borrow().len(), 1, "主题事务自身不清字形缓存");
        rd.borrow().invalidate_shaping_caches();
        let t2 = rd.borrow().render_epoch();
        assert_eq!(t2.glyph_gen, t0.glyph_gen + 1, "主题 + 全量塑形失效整对只推进字形代一次");
        assert_eq!(rd.borrow().math_fallback_cache.borrow().len(), 0, "全量失效清数学回退缓存");
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 0, "主题/换源全量清行整形");
        assert_eq!(rd.borrow().mermaid_cache.borrow().parsed_len(), 0, "全量失效清 mermaid 缓存");

        // 7) 内容编辑：只推进 content_gen / 帧代，不清布局/行整形缓存（内容寻址自然 miss）。
        rd.borrow().shape_rows.borrow_mut().put(43, 0, dummy_row(1));
        let c0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_content();
        let c1 = rd.borrow().render_epoch();
        assert_eq!(c1.content_gen, c0.content_gen + 1);
        assert_ne!(c1.frame_gens(), c0.frame_gens());
        assert_eq!(c1.height_epoch(width), c0.height_epoch(width));
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1);

        // 8) 纯颜色主题：只推进 color_gen（帧匹配用 Frame.cgen）；不进布局/整形/fold/
        //    mermaid 键、不推 theme_gen/glyph_gen/宽度锚点四元组（无重排理由）。
        let col0 = rd.borrow().render_epoch();
        rd.borrow().invalidate_color();
        let col1 = rd.borrow().render_epoch();
        assert_eq!(col1.color_gen, col0.color_gen + 1);
        assert_eq!(col1.theme_gen, col0.theme_gen, "纯颜色切换不得推进 theme_gen");
        assert_eq!(col1.glyph_gen, col0.glyph_gen, "颜色事务自身不推进字形代");
        assert_eq!(col1.frame_gens(), col0.frame_gens(), "color_gen 不进宽度锚点四元组");
        assert_eq!(col1.height_epoch(width), col0.height_epoch(width), "颜色切换不得改布局代");
        assert_eq!(col1.shape_key(width), col0.shape_key(width), "颜色切换不得改整形键");
        assert_eq!(
            col1.fold_plan_keys(col1.height_epoch(width)),
            col0.fold_plan_keys(col0.height_epoch(width)),
            "颜色切换不得改折叠计划键"
        );
        assert_eq!(
            col1.mermaid_layout_key(9, width, 1.0f32.to_bits()),
            col0.mermaid_layout_key(9, width, 1.0f32.to_bits()),
            "颜色切换不得改 mermaid 布局键"
        );
        assert_eq!(rd.borrow().shape_rows.borrow().len(), 1, "颜色事务自身不清行整形");
    }
}
