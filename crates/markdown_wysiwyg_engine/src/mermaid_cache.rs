//! Mermaid 解析/布局/卡高的引擎级缓存：同一 source 一次 parse 反复复用（卡高/Pass1 →
//! Pass2 shape 布局），布局再按 `(source, theme_gen, width, zoom)` 缓存为 `Rc<MmLayout>`
//! 供 `ShapedRow.mm` 直接共享。
//!
//! 失效语义：
//! - 解析缓存键 = 源文本本身：源码编辑后新文本自然 miss；旧条目按 FIFO 上界淘汰。
//! - 卡高只依赖解析结果，随解析缓存同条目保存。
//! - 布局缓存键走统一 [`crate::cache::RenderEpoch::mermaid_layout_key`]（源 hash +
//!   theme_gen + width + 实际 zoom + mermaid_zoom_gen）→ 几何主题/字号、宽度、缩放变化必 miss；
//!   源内容变化必 miss。换源后旧源仍键一致（语义等价），新源按新键计算。
//! - **纯颜色主题切换**不推进 `theme_gen`（只推 `color_gen`）；mermaid 解析/布局/卡高
//!   缓存依赖 `invalidate_shaping_caches` 整体清空（含解析缓存）让新色生效——键层面
//!   不会因纯颜色切换 miss。

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use gpui::{Pixels, Window, px};
use markdown_wysiwyg_mermaid::{
    MmLayout, MmTheme, MermaidParsed, mermaid_card_height_parsed, mm_layout_from_parsed,
    parse_mermaid, scale_mm_layout,
};

use crate::model::WyRenderModel;
use crate::theme::WyTheme;

/// 解析缓存条目上限（每块源码字符串 + 解析图；长会话防无界）。
pub const MERMAID_PARSED_CACHE_CAP: usize = 256;
/// 布局缓存条目上限。
pub const MERMAID_LAYOUT_CACHE_CAP: usize = 64;

pub struct MermaidParsedEntry {
    pub parsed: MermaidParsed,
    pub card_height: Pixels,
}

pub struct MermaidLayoutEntry {
    pub layout: Rc<MmLayout>,
}

#[derive(Default)]
pub struct MermaidCache {
    parsed: HashMap<String, Rc<MermaidParsedEntry>>,
    parsed_order: VecDeque<String>,
    layout: HashMap<u64, Rc<MermaidLayoutEntry>>,
    layout_order: VecDeque<u64>,
}

impl MermaidCache {
    pub fn clear(&mut self) {
        self.parsed.clear();
        self.parsed_order.clear();
        self.layout.clear();
        self.layout_order.clear();
    }

    pub fn parsed_len(&self) -> usize {
        self.parsed.len()
    }

    pub fn layout_len(&self) -> usize {
        self.layout.len()
    }

    fn get_or_parse(&mut self, source: &str) -> Rc<MermaidParsedEntry> {
        if let Some(e) = self.parsed.get(source) {
            return e.clone();
        }
        let parsed = parse_mermaid(source);
        let card_height = mermaid_card_height_parsed(&parsed);
        let entry = Rc::new(MermaidParsedEntry {
            parsed,
            card_height,
        });
        while self.parsed.len() >= MERMAID_PARSED_CACHE_CAP {
            let Some(old) = self.parsed_order.pop_front() else {
                break;
            };
            self.parsed.remove(&old);
        }
        self.parsed_order.push_back(source.to_string());
        self.parsed.insert(source.to_string(), entry.clone());
        entry
    }

    fn get_layout(&self, key: u64) -> Option<Rc<MmLayout>> {
        self.layout.get(&key).map(|e| e.layout.clone())
    }

    fn put_layout(&mut self, key: u64, layout: Rc<MmLayout>) {
        if self.layout.contains_key(&key) {
            self.layout.insert(key, Rc::new(MermaidLayoutEntry { layout }));
            return;
        }
        while self.layout.len() >= MERMAID_LAYOUT_CACHE_CAP {
            let Some(old) = self.layout_order.pop_front() else {
                break;
            };
            self.layout.remove(&old);
        }
        self.layout_order.push_back(key);
        self.layout
            .insert(key, Rc::new(MermaidLayoutEntry { layout }));
    }
}

fn source_hash(source: &str) -> u64 {
    use std::hash::Hasher as _;
    let mut h = rustc_hash::FxHasher::default();
    h.write(source.as_bytes());
    h.finish()
}

/// 取（或解析并缓存）卡高（未乘 zoom；无窗口）。同一 source 只 parse 一次。
pub fn card_height(rd: &RefCell<WyRenderModel>, source: &str) -> Pixels {
    let rdg = rd.borrow();
    let cached = rdg.mermaid_cache.borrow().parsed.get(source).cloned();
    if let Some(e) = cached {
        rdg.mermaid_parsed_hits
            .set(rdg.mermaid_parsed_hits.get() + 1);
        return e.card_height;
    }
    rdg.mermaid_parsed_misses
        .set(rdg.mermaid_parsed_misses.get() + 1);
    rdg.mermaid_cache.borrow_mut().get_or_parse(source).card_height
}

/// shape 期取「未缩放卡高 + 已缩放且按宽度/主题缓存共享的布局」。
/// 布局命中返回同一 `Rc`（`ShapedRow.mm` 零深拷贝共享）；卡高/解析同样缓存复用。
pub fn shape_card(
    rd: &RefCell<WyRenderModel>,
    window: &Window,
    theme: &WyTheme,
    source: &str,
    zoom: f32,
    width: Pixels,
) -> (Pixels, Rc<MmLayout>) {
    let area_w =
        (f32::from(width) - 2. * f32::from(px(config::markdown::CONTENT_EDGE_PAD_X_PX))).max(1.);
    let width_bits = f32::from(width).to_bits();
    let zoom_bits = zoom.to_bits();
    let shash = source_hash(source);
    let (rdg_key, cached_parsed, cached_layout) = {
        let rdg = rd.borrow();
        let key = rdg
            .render_epoch()
            .mermaid_layout_key(shash, width_bits, zoom_bits);
        let parsed = rdg.mermaid_cache.borrow().parsed.get(source).cloned();
        let layout = rdg.mermaid_cache.borrow().get_layout(key);
        (key, parsed, layout)
    };
    let entry = if let Some(e) = cached_parsed {
        let rdg = rd.borrow();
        rdg.mermaid_parsed_hits
            .set(rdg.mermaid_parsed_hits.get() + 1);
        e
    } else {
        {
            let rdg = rd.borrow();
            rdg.mermaid_parsed_misses
                .set(rdg.mermaid_parsed_misses.get() + 1);
        }
        let parsed_entry = {
            let rdg = rd.borrow();
            let mut mc = rdg.mermaid_cache.borrow_mut();
            mc.get_or_parse(source)
        };
        parsed_entry
    };
    if let Some(layout) = cached_layout {
        let rdg = rd.borrow();
        rdg.mermaid_layout_hits
            .set(rdg.mermaid_layout_hits.get() + 1);
        return (entry.card_height, layout);
    }
    {
        let rdg = rd.borrow();
        rdg.mermaid_layout_misses
            .set(rdg.mermaid_layout_misses.get() + 1);
    }
    let mm_theme = MmTheme::from(theme);
    let mut mm = mm_layout_from_parsed(window, &mm_theme, &entry.parsed, 0., 0., area_w);
    scale_mm_layout(&mut mm, zoom, area_w);
    let rc = Rc::new(mm);
    {
        let rdg = rd.borrow();
        rdg.mermaid_cache.borrow_mut().put_layout(rdg_key, rc.clone());
    }
    (entry.card_height, rc)
}

/// 清空 mermaid 解析/布局缓存（换源/全量失效时调用）。
pub fn clear(rd: &RefCell<WyRenderModel>) {
    rd.borrow().mermaid_cache.borrow_mut().clear();
}
