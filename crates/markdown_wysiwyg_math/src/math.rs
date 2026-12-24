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

//! WYSIWYG「数学」整形族：行内 `$…$` 的 splice（spacer 占位 + reveal-on-caret）、
//! LaTeX→Unicode 展平、`LaTeX` 显示块（卡片）排版本体。
//! 原居 `markdown-wysiwyg` 的 `wysiwyg/math/mod.rs`，随数学专项拆为独立 crate
//! `wy_math_render`。host 侧（markdown-wysiwyg）的整形消费（shape/paint/hit）经
//! `pub use wy_math_render::{…}` 重导出调用，本模块只管「数学」的显示化。
//! Mermaid 图已先迁出为独立 crate `wy_mermaid`（parse/layout/paint 三分离）。

// 公式渲染布局类型较长 → 放行
#![allow(clippy::type_complexity)]

use std::ops::Range;
use std::sync::Arc;

use gpui::{Hsla, Pixels, RenderImage, SharedString, TextRun, Window};

use crate::MAX_MATH_INPUT_CHARS;

use markdown::parse::inline_style;

/// 一个 LaTeX 公式的排版产物（键 = 公式源码 LaTeX；参考 zorite 的 `MathStore::Slot`）。
/// （自 host `wysiwyg/types.rs` 随迁；`Loading` → `Ready`/`Failed` 自增 host 的
/// `math_gen`，纳入帧缓存键。）
#[derive(Clone)]
pub enum MathSlot {
    /// 排版已开始，位图未回（paint 回退 Unicode 文本；结束自增 `math_gen`）。
    Loading,
    /// 已就绪：位图 + 逻辑（pre-DPR）px 尺寸。
    Ready(Arc<RenderImage>, f32, f32),
    /// 排版失败（回退 Unicode 文本，不再重试）。
    Failed,
}

/// 行内（`$…$`）公式的排版槽键：与块公式（键 = latex 原样）分开，行内用紧凑
/// `INLINE_PAD` 光栅（否则小公式也被 PAD 顶高、撑行）。`latex` 从不以 `inline:` 起头，
/// 不冲突。（自 host `wysiwyg/types.rs` 随迁。）
pub fn inline_math_key(latex: &str) -> SharedString {
    format!("inline:{latex}").into()
}

/// 渲染列 → 源列（byte_map 查值；越界钳到末端哨兵 = 源段尾）。
/// （自 host `wysiwyg/element/geom.rs` 随迁：`splice_math_text` 反查公式源区间用；
/// host 的 hit/byte_map 测试亦经重导出取用，纯函数无 window/theme 依赖。）
pub fn display_to_source(byte_map: &[usize], dcol: usize) -> usize {
    let idx = dcol.min(byte_map.len().saturating_sub(1));
    *byte_map.get(idx).unwrap_or(byte_map.last().unwrap_or(&0))
}

/// 源列 → 渲染列（与 `display_to_source` 互逆；与 engine `element::geom` 的
/// `source_to_display` 同实现，host/engine 侧经各自重导出取用同口径）。
pub fn source_to_display(byte_map: &[usize], scol: usize) -> usize {
    byte_map.partition_point(|&b| b < scol)
}

/// 行内 `$…$` 数学：splice 后的 spacer 位置 + 要绘制的 LaTeX 文本。
/// （不 derive Debug：`RenderImage` 未实现 `Debug`。）
#[derive(Clone)]
pub struct InlineMathText {
    /// spacer 起始渲染字节。
    pub display_off: usize,
    /// spacer 字节数（= 空格数；双击命中盒宽度用它）。
    pub len: usize,
    /// 该公式在**源文档中的字节区间**（含定界符 `$…$`）——双击编辑时把光标塞进它、
    /// 并在 shape 期 reveal（reveal-on-caret 只对源区间内的共享，放智能回源）。
    pub source: Range<usize>,
    /// 去定界符后的 LaTeX（paint 以斜体排版绘制）。
    pub latex: SharedString,
    /// **排版槽键**（`inline:` + 去定界符 LaTeX）——`sync_math`（可见带懒光栅）按此
    /// claim 占槽/光栅；`latex` 是 Unicode 展示态、不可当键用。
    pub key: SharedString,
    /// 已就绪的排版位图 + 逻辑（typeset em）px 尺寸；`Some` 时 paint 画 `RenderImage`
    /// 覆盖 spacer（参考 zorite `shape_inline_math`），`None` = 排版中/失败 → 画斜体 Unicode。
    /// `w`/`h` 是 22px 排版下的原始尺寸，画图按 `inline_math_fit` 再缩放。
    pub ready: Option<(Arc<RenderImage>, f32, f32)>,
    /// 所在 `row.wrapped` 的 BlockLine 索引（`shape_text_row` 撑高后填，paint 定位用）。
    pub line: usize,
    /// 显示宽（px）= **spacer 实际空格宽**（shape 期算好）：超长公式的自然宽 > 内容盒时
    /// 按 `inline_math_fit` 收进，paint 直接用它画图——measure 与 frame 布局同源**单值**，
    /// 不再「自然宽折行 → 越界」与「钳到内容盒」两帧来回取大小（长公式后输入回弹根因）。
    pub disp_w: f32,
    /// 显示高（px）：撑高逻辑与 paint 用（按 `inline_math_fit` 的 `disp_w/自然宽` 同比，
    /// 保纵横比、不超 `INLINE_MATH_BAND` 行高上限）。
    pub disp_h: f32,
    /// 宽度方向缩放系数（自然宽 → `disp_w`）：Unicode 兜底的 paint 按它缩字号对齐 spacer。
    pub fit: f32,
}

/// 行内 `$…$` 数学：把 display 文本里的公式 splice 成空格 spacer（宽度≈排版后的
/// latex 宽，`splice_inline_math` 把 spacer 映射回公式源位），paint 期再在 spacer 处
/// 画排版位图（已就绪）/ 斜体 latex（排版中或失败）。返回重写后的
/// `(display, gpui runs, byte_map)` + 每处公式位置。
///
/// `caret_disp` = 本行内光标的**渲染列**（`Some` = 光标在该行；`None` = 他行 / 无）。
/// reveal-on-caret：光标落进 `$…$` 的源区间内（含定界符 `$`）→ 该公式不 splice，
/// 显示原始 `$…$` 文本（可编辑）——用户双击公式把光标放进去即可直接改 LaTeX。
#[allow(clippy::too_many_arguments)] // splice 拆分器：输入互为正交（拆分时另行评估上下文分组）
pub fn splice_math_text(
    // host 解耦注入（防 host↔crate 循环）：`line_start` = 本源码行行首字节偏移
    // （host 先算 `editor.line_start(src_line)` 传入）；`slot_ready` = 排版槽就绪查询
    // 闭包（host 的 `editor.math_slots().get(key)` 里 `MathSlot::Ready(img,w,h)`
    // 的提取，Loading/Failed/缺位 → None，与原语义一致）。
    line_start: usize,
    window: &mut Window,
    caret_disp: Option<usize>,
    rtext: &str,
    runs: Vec<TextRun>,
    map: Vec<usize>,
    fs: Pixels,
    lh: Pixels,
    avail_w: f32,
    base_font: &gpui::Font,
    math_font: &gpui::Font,
    math_color: Hsla,
    code_ranges: &[Range<usize>],
    slot_ready: &dyn Fn(&str) -> Option<(Arc<RenderImage>, f32, f32)>,
) -> (String, Vec<TextRun>, Vec<usize>, Vec<InlineMathText>) {
    let spans = inline_style::inline_math_spans(rtext);
    if spans.is_empty() {
        return (rtext.to_string(), runs, map, Vec::new());
    }
    // 跳过完全落在行内代码里的 `$…$`（反引号内是字面量，不是数学）。
    let in_code = |r: &Range<usize>| {
        code_ranges
            .iter()
            .any(|c| c.start < r.end && r.start < c.end)
    };
    let space_w = {
        let run = [TextRun {
            len: 1,
            font: base_font.clone(),
            color: math_color,
            ..Default::default()
        }];
        f32::from(
            window
                .text_system()
                .shape_line(" ".into(), fs, &run, None)
                .width(),
        )
        .max(1.)
    };
    let mut formulas: Vec<(Range<usize>, usize)> = Vec::new();
    let mut maths: Vec<InlineMathText> = Vec::new();
    for span in spans {
        if in_code(&span) {
            continue;
        }
        // reveal-on-caret：光标严格落在 `$…$` 内（不碰定界符不算数，与块公式一致的
        // “单击停在边上、双击进去编辑”语义）→ 不 splice，显示可编辑的原始源码。
        // `caret_disp` 是**源**列、`span` 是**渲染**坐标——恒等映射下二者重合，
        // 前导空白被剥的行/列表/引述/标题的 byte_map 非恒等，须先转同坐标再比较
        //（否则光标明明在公式里却判不到 reveal，P0 同源坐标错配修复）。
        if let Some(c) = caret_disp {
            let c_disp = source_to_display(&map, c);
            if c_disp > span.start && c_disp < span.end {
                continue;
            }
        }
        let latex = inline_style::inline_math_latex(rtext, &span);
        if latex.trim().is_empty() {
            continue;
        }
        // 排版已就绪：spacer 宽 = 位图逻辑宽（按正文行字号缩放；store 按 FONT_SIZE 排）。
        // 排版中/失败：回退 Unicode 排版宽（paint 照旧画斜体 Unicode 文本）。
        // 槽键只算一次：查询与 InlineMathText::key 复用同一个 SharedString（键格式不变）。
        let key = inline_math_key(latex.trim());
        let ready: Option<(Arc<RenderImage>, f32, f32)> = slot_ready(&key);
        let shown = math_to_unicode(latex);
        // 常见公式不含换行：避免无条件 replace 再分配一份字符串。
        let shown = if shown.contains('\n') {
            shown.replace('\n', " ")
        } else {
            shown
        };
        let (n, disp_w, disp_h, fit, paint_ready) = match ready {
            Some((img, w, h)) => {
                // 显示宽/高按统一缩放 `inline_math_fit`（高度优先、宽度钳到内容盒）：
                // 超长公式单值收进；spacer 宽 = 显示宽。paint 同式推导 → 永不越界。
                let fit = inline_math_fit(fs, lh, w, h, avail_w);
                let disp_w = (w * fit).min(avail_w).max(1.);
                let disp_h = (h * fit).max(1.);
                let n = spacer_count(disp_w, space_w, avail_w);
                (n, disp_w, disp_h, fit, Some((img, w, h)))
            }
            None => {
                if shown.is_empty() {
                    continue;
                }
                let run = [TextRun {
                    len: shown.len(),
                    font: math_font.clone(),
                    color: math_color,
                    ..Default::default()
                }];
                let wnat = f32::from(
                    window
                        .text_system()
                        .shape_line(shown.clone().into(), fs, &run, None)
                        .width(),
                );
                // Unicode 兜底：只做宽度钳制（正文字号，不平移高度）。
                let fit = (avail_w / wnat.max(1.)).min(1.0);
                let disp_w = (wnat * fit).min(avail_w).max(1.);
                let disp_h = f32::from(lh);
                let n = spacer_count(disp_w, space_w, avail_w);
                // 不可达守卫（dormancy 休眠保留，K24）：`spacer_count` 内部
                // `clamp(1, ..)` 保证返回值 >=1，此处 `n == 0` 恒不成立（历史防御）。
                if n == 0 {
                    continue;
                }
                (n, disp_w, disp_h, fit, None)
            }
        };
        // 不可达守卫（dormancy 休眠保留，K24）：两个分支的 `spacer_count` 都
        // `clamp(1, ..)` 保证 >=1，故 `n > 0` 恒真、`n.max(1)` 恒为 no-op。
        if n > 0 {
            let n = n.max(1);
            // `splice_inline_math` 的契约：`formulas` 是**源坐标**区间（byte_map 查显示
            // 区间用）。渲染 span 须先经 byte_map 反查源列（左界 span.start、右界
            // span.end-1 的映射 +1）再交 splice——修复前直接传渲染 span，非恒等映射
            // 下显示端点错 off 字节、落进多字节字符中间 → 切片崩（P0）。
            let src_lo_rel = display_to_source(&map, span.start);
            let src_hi_rel =
                display_to_source(&map, span.end.saturating_sub(1).max(span.start)) + 1;
            // 源区间（绝对）：加行首 → InlineMathText 的 `source`。
            let src_lo = line_start + src_lo_rel;
            let src_hi = line_start + src_hi_rel - 1;
            formulas.push((src_lo_rel..src_hi_rel, n));
            maths.push(InlineMathText {
                display_off: 0,
                len: n,
                source: src_lo..src_hi + 1,
                latex: shown.into(),
                key,
                ready: paint_ready,
                line: 0,
                disp_w,
                disp_h,
                fit,
            });
        }
    }
    if formulas.is_empty() {
        return (rtext.to_string(), runs, map, Vec::new());
    }
    let gap = TextRun {
        len: 0,
        font: base_font.clone(),
        color: math_color,
        ..Default::default()
    };
    let (nd, nr, nm, places) =
        inline_style::splice_inline_math(rtext, &runs, &map, &formulas, &gap);
    let maths = places
        .into_iter()
        .zip(maths)
        .map(|(pl, mut m)| {
            m.display_off = pl.display_off;
            m
        })
        .collect();
    (nd, nr, nm, maths)
}

/// 行内公式的显示高（px）：原生按正文行字号缩放（`fs/MATH_FONT_SIZE × 图高`），但 ≤
/// `INLINE_MATH_BAND × 行高`（只压超高算子公式，其余保持字号缩放、不撑行）。shape
/// （spacer/行高）与 paint（画图）都用它——宽/高永远一致。参数单一源
/// = `config::math`。
pub fn inline_math_fit_h(fs: Pixels, lh: Pixels, h: f32) -> f32 {
    let base = f32::from(fs) / config::math::MATH_FONT_SIZE;
    let cap = f32::from(lh) * config::math::INLINE_MATH_BAND;
    (base * h).clamp(1.0, cap)
}

/// 行内公式的**统一缩放系数**：先按高度（`inline_math_fit_h`，字号 + 行高上限），再按
/// 宽度钳到内容盒可用宽（`avail_w`），取两者之小——**measure 与 paint 同源单值**。
/// 超长公式（自然宽 > 内容盒）在此收进：spacer 个数 / 撑高 / paint 的画图宽全按同一
/// `fit` 推导（`disp_w = w·fit`、`disp_h = h·fit`），不再让「自然宽」参与折行把后续
/// 内容顶到 N 行、或换帧来回取大/小宽（回弹根因）。
pub fn inline_math_fit(fs: Pixels, lh: Pixels, w: f32, h: f32, avail_w: f32) -> f32 {
    let hf = if h > 0.0 {
        inline_math_fit_h(fs, lh, h) / h
    } else {
        f32::from(fs) / config::math::MATH_FONT_SIZE
    };
    let wf = (avail_w / w.max(1.)).min(1.0);
    (hf.min(wf)).max(1e-4)
}

/// spacer 空格数：显示宽 `disp_w` → 空格数。钳到内容盒（`avail_w`）内，保证超长公式的
/// spacer 不超一档折行宽（否则被折成整把空格行、后续内容被顶走）。
fn spacer_count(disp_w: f32, space_w: f32, avail_w: f32) -> usize {
    let n = (disp_w / space_w.max(1e-3)).ceil() as usize;
    let n_max = (avail_w / space_w.max(1e-3)).floor() as usize;
    n.clamp(1, n_max.max(1))
}

/// display_off 落在 `wrapped` 里的第几个 BlockLine。文本块一源码行 = 一个
/// BlockLine（行内数学/折行都在其内，spacer 属于首个）→ 恒 0。
pub fn visual_block_line_for_index(wrapped: &[gpui::WrappedLine], _off: usize) -> usize {
    let _ = wrapped;
    0
}

const LATEX_SYMBOLS: &[(&str, char)] = &[
    ("pi", 'π'),
    ("infty", '∞'),
    ("int", '∫'),
    ("iint", '∬'),
    ("oint", '∮'),
    ("sum", '∑'),
    ("prod", '∏'),
    ("cdot", '·'),
    ("times", '×'),
    ("div", '÷'),
    ("pm", '±'),
    ("mp", '∓'),
    ("neq", '≠'),
    ("leq", '≤'),
    ("geq", '≥'),
    ("le", '≤'),
    ("ge", '≥'),
    ("ne", '≠'),
    ("approx", '≈'),
    ("equiv", '≡'),
    ("sim", '∼'),
    ("partial", '∂'),
    ("nabla", '∇'),
    ("alpha", 'α'),
    ("beta", 'β'),
    ("gamma", 'γ'),
    ("delta", 'δ'),
    ("epsilon", 'ε'),
    ("zeta", 'ζ'),
    ("eta", 'η'),
    ("theta", 'θ'),
    ("lambda", 'λ'),
    ("mu", 'μ'),
    ("nu", 'ν'),
    ("xi", 'ξ'),
    ("rho", 'ρ'),
    ("sigma", 'σ'),
    ("tau", 'τ'),
    ("phi", 'φ'),
    ("chi", 'χ'),
    ("psi", 'ψ'),
    ("omega", 'ω'),
    ("Gamma", 'Γ'),
    ("Delta", 'Δ'),
    ("Theta", 'Θ'),
    ("Lambda", 'Λ'),
    ("Sigma", 'Σ'),
    ("Phi", 'Φ'),
    ("Omega", 'Ω'),
    ("rightarrow", '→'),
    ("leftarrow", '←'),
    ("leftrightarrow", '↔'),
    ("to", '→'),
    ("mapsto", '↦'),
    ("Rightarrow", '⇒'),
    ("Leftrightarrow", '⇔'),
    ("ldots", '…'),
    ("cdots", '⋯'),
    ("dots", '…'),
    ("in", '∈'),
    ("notin", '∉'),
    ("subset", '⊂'),
    ("subseteq", '⊆'),
    ("cup", '∪'),
    ("cap", '∩'),
    ("forall", '∀'),
    ("exists", '∃'),
    ("nexists", '∄'),
    ("propto", '∝'),
    ("perp", '⊥'),
    ("parallel", '∥'),
    ("angle", '∠'),
    ("circ", '∘'),
    ("degree", '°'),
    ("deg", '°'),
    ("oplus", '⊕'),
    ("otimes", '⊗'),
    ("emptyset", '∅'),
    ("ell", 'ℓ'),
    ("hbar", 'ℏ'),
    ("bullet", '•'),
    ("uparrow", '↑'),
    ("downarrow", '↓'),
    ("ast", '∗'),
    ("star", '⋆'),
    ("dag", '†'),
    ("ddag", '‡'),
];

/// 常见 LaTeX 词函数（算子名）→ Unicode 文本近似。
/// 保留原源码中的空白（如 `\sin x` → `sin x`），不额外注入间距。
const LATEX_FUNCTIONS: &[(&str, &str)] = &[
    ("sin", "sin"),
    ("cos", "cos"),
    ("tan", "tan"),
    ("cot", "cot"),
    ("sec", "sec"),
    ("csc", "csc"),
    ("arcsin", "arcsin"),
    ("arccos", "arccos"),
    ("arctan", "arctan"),
    ("sinh", "sinh"),
    ("cosh", "cosh"),
    ("tanh", "tanh"),
    ("coth", "coth"),
    ("log", "log"),
    ("ln", "ln"),
    ("lg", "lg"),
    ("exp", "exp"),
    ("lim", "lim"),
    ("limsup", "lim sup"),
    ("liminf", "lim inf"),
    ("max", "max"),
    ("min", "min"),
    ("sup", "sup"),
    ("inf", "inf"),
    ("det", "det"),
    ("dim", "dim"),
    ("ker", "ker"),
    ("hom", "hom"),
    ("arg", "arg"),
    ("gcd", "gcd"),
    ("lcm", "lcm"),
    ("Pr", "Pr"),
    ("mod", "mod"),
    ("bmod", "mod"),
];

/// 把 LaTeX 间距命令（非字母转义形式）映射为 Unicode 空白近似：
/// `\,` 细空格、`\:` 中间距、`\;` 粗空格、`\!` 负细空格（无法负宽，降级为删除）。
fn escaped_spacing(c: char) -> Option<&'static str> {
    Some(match c {
        ',' => "\u{2009}",  // THIN SPACE
        ':' => "\u{205F}", // MEDIUM MATHEMATICAL SPACE
        ';' => "\u{2005}", // FOUR-PER-EM SPACE
        '!' => "",         // 负细空格：Unicode 展平无法表达负宽，直接省略
        ' ' => " ",        // `\ ` 显式控制空格
        _ => return None,
    })
}

/// 把一个字符上标化（Unicode 上标），不可映射返回 `None`。
fn sup_map(c: char) -> Option<char> {
    Some(match c {
        '0'..='9' => ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][c as usize - '0' as usize],
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        _ => return None,
    })
}

/// 把一个字符下标化（Unicode 下标），不可映射返回 `None`。
fn sub_map(c: char) -> Option<char> {
    Some(match c {
        '0'..='9' => ['₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉'][c as usize - '0' as usize],
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        'i' => 'ᵢ',
        'n' => 'ₙ',
        'x' => 'ₓ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'm' => 'ₘ',
        _ => return None,
    })
}

/// 从 `cs[pos..]` 读一个「组」：`{…}`（含嵌套）或单个字符。返回 (内容, 新位置)。
/// 组扫描遇 `\` 连下一字符一起跳过括号计数（`\{`/`\}` 是字面量花括号，不是分组边界）。
fn read_group(cs: &[char], pos: usize) -> (String, usize) {
    if pos < cs.len() && cs[pos] == '{' {
        let mut depth = 0usize;
        let mut s = String::new();
        let mut k = pos;
        while k < cs.len() {
            let c = cs[k];
            if c == '\\' {
                s.push('\\');
                if k + 1 < cs.len() {
                    s.push(cs[k + 1]);
                    k += 2;
                } else {
                    k += 1;
                }
                continue;
            }
            match c {
                '{' => {
                    depth += 1;
                    if depth > 1 {
                        s.push('{');
                    }
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return (s, k + 1);
                    }
                    s.push('}');
                }
                c => s.push(c),
            }
            k += 1;
        }
        return (s, k);
    }
    if pos < cs.len() {
        (cs[pos].to_string(), pos + 1)
    } else {
        (String::new(), pos)
    }
}

/// 读可选 `[...]` 组（如 `\sqrt[3]{x}` 的指数）：只在 `pos` 处为 `[` 时消费到匹配 `]`。
/// 返回新位置（未消费时原样返回 `pos`）；转义字符不参与括号深度计数。
fn read_optional_bracket(cs: &[char], pos: usize) -> (Option<String>, usize) {
    if pos >= cs.len() || cs[pos] != '[' {
        return (None, pos);
    }
    let mut depth = 0usize;
    let mut s = String::new();
    let mut k = pos;
    while k < cs.len() {
        let c = cs[k];
        if c == '\\' {
            s.push('\\');
            if k + 1 < cs.len() {
                s.push(cs[k + 1]);
                k += 2;
            } else {
                k += 1;
            }
            continue;
        }
        match c {
            '[' => {
                depth += 1;
                if depth > 1 {
                    s.push('[');
                }
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return (Some(s), k + 1);
                }
                s.push(']');
            }
            c => s.push(c),
        }
        k += 1;
    }
    (Some(s), k)
}

/// 只在以 `{` 开头时读组；否则 `None`（位置不动）。
fn read_group_opt(cs: &[char], pos: usize) -> (Option<String>, usize) {
    if pos < cs.len() && cs[pos] == '{' {
        let (s, ni) = read_group(cs, pos);
        (Some(s), ni)
    } else {
        (None, pos)
    }
}

/// 通用 TeX 参数消费 helper：按 TeX 规则跳过前导空白后读**一个参数**——
/// `{…}` 组、单个 `\command`（含 `\{` 等单字符转义）或单个字符。
/// 返回 `(Some(参数文本), 新位置)`；到串尾无参数时返回 `(None, 新位置)`。
fn read_tex_arg(cs: &[char], pos: usize) -> (Option<String>, usize) {
    let mut p = pos;
    while p < cs.len() && cs[p].is_whitespace() {
        p += 1;
    }
    if p >= cs.len() {
        return (None, p);
    }
    match cs[p] {
        '{' => {
            let (s, ni) = read_group(cs, p);
            (Some(s), ni)
        }
        '\\' => {
            let mut end = p + 1;
            if end >= cs.len() {
                return (Some(String::from("\\")), end);
            }
            if cs[end].is_ascii_alphabetic() {
                while end < cs.len() && cs[end].is_ascii_alphabetic() {
                    end += 1;
                }
            } else {
                end += 1;
            }
            (Some(cs[p..end].iter().collect()), end)
        }
        c => (Some(c.to_string()), p + 1),
    }
}

/// 读 `^`/`_` 后的脚本参数：`{…}` 组、完整 `\command`（含 `\{` 等单字符转义），或单个字符。
/// 修复 `x^\alpha` 被拆成 `\` + `alpha` 导致命令丢失、后续字母落入正文的问题。
/// 带参数的命令（`\frac`/`\sqrt`/`\text` 及字体/重音类命令）通过 [`read_tex_arg`]
/// 按 TeX 参数规则（`{…}` / 单字符 / 单命令）一并消费，避免
/// `x^\frac{1}{2}`/`x^\frac12` 漏参数、`x^\mathbf{v}` 把 `{v}` 漏进正文、`x^\sqrt{2}` 漏掉根号体。
fn read_script_arg(cs: &[char], pos: usize) -> (String, usize) {
    if pos >= cs.len() {
        return (String::new(), pos);
    }
    match cs[pos] {
        '{' => read_group(cs, pos),
        '\\' => {
            let mut end = pos + 1;
            if end >= cs.len() {
                return (String::from("\\"), end);
            }
            if cs[end].is_ascii_alphabetic() {
                while end < cs.len() && cs[end].is_ascii_alphabetic() {
                    end += 1;
                }
                let name: String = cs[pos + 1..end].iter().collect();
                match name.as_str() {
                    "frac" | "tfrac" | "dfrac" => {
                        for _ in 0..2 {
                            let (arg, ni) = read_tex_arg(cs, end);
                            if arg.is_some() {
                                end = ni;
                            } else {
                                break;
                            }
                        }
                    }
                    "sqrt" => {
                        let (_, ni) = read_optional_bracket(cs, end);
                        end = ni;
                        let (arg, nj) = read_tex_arg(cs, end);
                        if arg.is_some() {
                            end = nj;
                        }
                    }
                    "mathbf" | "mathrm" | "mathit" | "mathbb" | "mathcal" | "mathfrak"
                    | "mathsf" | "mathtt" | "text" | "operatorname" | "mbox"
                    | "bar" | "overline" | "hat" | "widehat" | "tilde" | "vec"
                    | "dot" | "ddot" | "underline" => {
                        let (arg, ni) = read_tex_arg(cs, end);
                        if arg.is_some() {
                            end = ni;
                        }
                    }
                    _ => {}
                }
            } else {
                // 非字母转义（`\,` / `\{` / `\\` 等）整体算一个参数。
                end += 1;
            }
            (cs[pos..end].iter().collect(), end)
        }
        c => (c.to_string(), pos + 1),
    }
}

/// 子/上标在**卡片**里的视觉分档：`Sup` = 上标（小一号 + 上移）、`Sub` = 下标（小一号 + 下移）。
/// 字符串版 `math_to_unicode` 用 Unicode 上/下标码位（`ᵢ₌₁ⁿ` 这类），但 `∞` 等没有码位
/// 只能正文大小平排 → `∫₋∞∞` 的极限看起来不对。卡片改用 `math_to_segments` + 字号/偏移。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MathPos {
    Normal,
    Sub,
    Sup,
}

#[derive(Clone, Debug)]
pub struct MathSeg {
    pub text: String,
    pub pos: MathPos,
}

/// 递归嵌套深度上限：超过该层数的 `^`/`_`/`\frac` 等组内嵌不再向更深展开（超限截断），
/// 防深嵌套输入（如数千个 `^{`）在 shape/字符串展开期递归爆栈或无限膨胀（C12，对齐红测 64）。
const MAX_MATH_NEST: usize = 64;
/// 输入字符数硬上限与光栅排版共用 `crate::MAX_MATH_INPUT_CHARS`（4096）：超限只处理前缀
/// （截断），进一步约束整体展开上界（C12 防御性护栏）。

/// 同 `math_to_unicode` 的扫描，但把顶层 `^{…}`/`_{…}` 拆成独立段（Sup/Sub）。
/// 普通文本兜底进 Normal 段，`\frac/\sqrt/\text` 等命令整体仍按 math_to_unicode 转进
/// Normal 段（组内嵌套的 `^`/`_` 在递归里转成 Unicode 码位即可，不再细分）。
pub fn math_to_segments(src: &str) -> Vec<MathSeg> {
    math_to_segments_at(src, 0)
}

/// 带递归深度/输入长度护栏的实现；`depth` = 已进入的组嵌套层数（C12）。
fn math_to_segments_at(src: &str, depth: usize) -> Vec<MathSeg> {
    // 超深嵌套：不再向内展开（截断），防递归爆栈/无限膨胀。
    if depth >= MAX_MATH_NEST {
        return Vec::new();
    }
    // 超长输入：只展开前缀（截断），约束整体展开上界。
    let cs: Vec<char> = src.chars().take(MAX_MATH_INPUT_CHARS).collect();
    let mut segs: Vec<MathSeg> = Vec::new();
    let mut buf = String::with_capacity(src.len());
    let mut i = 0;
    let flush = |segs: &mut Vec<MathSeg>, buf: &mut String| {
        if !buf.is_empty() {
            segs.push(MathSeg {
                text: std::mem::take(buf),
                pos: MathPos::Normal,
            });
        }
    };
    while i < cs.len() {
        match cs[i] {
            '{' | '}' => i += 1,
            '^' => {
                flush(&mut segs, &mut buf);
                let (g, ni) = read_script_arg(&cs, i + 1);
                let g = math_to_unicode_at(&g, depth + 1);
                let mut t = String::new();
                for c in g.chars() {
                    t.push(sup_map(c).unwrap_or(c));
                }
                segs.push(MathSeg {
                    text: t,
                    pos: MathPos::Sup,
                });
                i = ni;
            }
            '_' => {
                flush(&mut segs, &mut buf);
                let (g, ni) = read_script_arg(&cs, i + 1);
                let g = math_to_unicode_at(&g, depth + 1);
                let mut t = String::new();
                for c in g.chars() {
                    t.push(sub_map(c).unwrap_or(c));
                }
                segs.push(MathSeg {
                    text: t,
                    pos: MathPos::Sub,
                });
                i = ni;
            }
            '\\' => {
                // 末尾孤立反斜杠：安全丢弃，避免越界。
                let Some(&next) = cs.get(i + 1) else {
                    i += 1;
                    continue;
                };
                if next == '\\' {
                    buf.push('\n');
                    i += 2;
                    continue;
                }
                // 非字母转义：间距命令（`\,`/`\;`/`\!`…）与字面量转义（`\{`/`\}`/`\&`…）。
                if !next.is_ascii_alphabetic() {
                    if let Some(sp) = escaped_spacing(next) {
                        buf.push_str(sp);
                    } else {
                        match next {
                            // 显示/行内公式定界符：直接剥掉。
                            '[' | ']' | '(' | ')' => {}
                            // 其余转义标点按字面量输出（不再被外层 `{`/`}` 分组规则吞掉）。
                            c => buf.push(c),
                        }
                    }
                    i += 2;
                    continue;
                }
                let mut j = i + 1;
                while j < cs.len() && cs[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let name: String = cs[i + 1..j].iter().collect();
                match name.as_str() {
                    "begin" | "end" => {
                        if let (Some(_), ni) = read_group_opt(&cs, j) {
                            i = ni;
                        } else {
                            i = j;
                        }
                    }
                    "cr" | "hfill" => {
                        buf.push('\n');
                        i = j;
                    }
                    "quad" => {
                        buf.push('\u{2003}');
                        i = j;
                    }
                    "qquad" => {
                        buf.push_str("\u{2003}\u{2003}");
                        i = j;
                    }
                    "enspace" => {
                        buf.push('\u{2002}');
                        i = j;
                    }
                    "thinspace" => {
                        buf.push('\u{2009}');
                        i = j;
                    }
                    "medspace" => {
                        buf.push('\u{205F}');
                        i = j;
                    }
                    "thickspace" => {
                        buf.push('\u{2005}');
                        i = j;
                    }
                    "negthinspace" | "negmedspace" | "negthickspace" => i = j,
                    "frac" | "tfrac" | "dfrac" => {
                        let (a, ni) = read_tex_arg(&cs, j);
                        let (b, nj) = match &a {
                            Some(_) => read_tex_arg(&cs, ni),
                            None => (None, j),
                        };
                        if let Some(a) = &a {
                            buf.push_str(&math_to_unicode_at(a, depth + 1));
                        }
                        buf.push('/');
                        if let Some(b) = &b {
                            buf.push_str(&math_to_unicode_at(b, depth + 1));
                        }
                        i = nj;
                    }
                    "sqrt" => {
                        buf.push('√');
                        let (g, ni) = read_tex_arg(&cs, j);
                        if let Some(g) = g {
                            if g.chars().count() > 1 {
                                buf.push('(');
                                buf.push_str(&math_to_unicode_at(&g, depth + 1));
                                buf.push(')');
                            } else {
                                buf.push_str(&math_to_unicode_at(&g, depth + 1));
                            }
                        }
                        i = ni;
                    }
                    "mathbf" | "mathrm" | "mathit" | "mathbb" | "mathcal" | "mathfrak"
                    | "mathsf" | "mathtt" | "text" | "operatorname" | "mbox"
                    | "bar" | "overline" | "hat" | "widehat" | "tilde" | "vec"
                    | "dot" | "ddot" | "underline" => {
                        let (g, ni) = read_tex_arg(&cs, j);
                        if let Some(g) = g {
                            buf.push_str(&math_to_unicode_at(&g, depth + 1));
                        }
                        i = ni;
                    }
                    "left" | "right" | "big" | "Big" | "Bigl" | "Bigr" | "bigl" | "bigr"
                    | "small" | "limits" | "nolimits" => i = j,
                    _ => {
                        if let Some((_, out)) =
                            LATEX_FUNCTIONS.iter().find(|(n, _)| *n == name)
                        {
                            buf.push_str(out);
                        } else if let Some(sym) =
                            LATEX_SYMBOLS.iter().find(|(n, _)| *n == name)
                        {
                            buf.push(sym.1);
                        }
                        i = j;
                    }
                }
            }
            c => {
                if c == '&' {
                    buf.push(' ');
                } else {
                    buf.push(c);
                }
                i += 1;
            }
        }
    }
    flush(&mut segs, &mut buf);
    segs
}

/// 裸露 LaTeX → Unicode 排版（无光栅渲染器时的「公式感」显示）。
/// 处理上下标（`^`/`_`，含 `{…}` 组）、`\frac`/`\sqrt`/`\text` 等、希腊字母与常用符号。
/// 行内数学继续用这个扁平字符串版；**卡片**走 `math_to_segments`（细分段、可缩小+偏移）。
pub fn math_to_unicode(src: &str) -> String {
    math_to_unicode_at(src, 0)
}

/// 带递归深度护栏的字符串版（复用 `math_to_segments_at` 的扫描与兜底，C12）。
fn math_to_unicode_at(src: &str, depth: usize) -> String {
    math_to_segments_at(src, depth).into_iter().map(|s| s.text).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_functions_render_without_backslash_leak() {
        for name in [
            "sin", "cos", "tan", "log", "ln", "exp", "max", "min",
        ] {
            let src = format!(r"\{name} x");
            let out = math_to_unicode(&src);
            assert_eq!(out, format!("{name} x"), r"词函数 \{name} 应展开：{out}");
        }
        assert_eq!(math_to_unicode(r"\lim x"), "lim x");
        assert!(!math_to_unicode(r"\sin x").contains('\\'));
    }

    #[test]
    fn script_after_command_is_grouped_as_whole_command() {
        // 演算：`x^\alpha` = `x` + 上标命令 `\alpha` → `x` + Sup(`α`) = `xα`。
        let out = math_to_unicode(r"x^\alpha");
        assert_eq!(out, "xα", "x^ 后完整 \\command 应作上标参数：{out}");
        let segs = math_to_segments(r"x^\alpha");
        assert!(
            segs.iter()
                .any(|s| s.pos == MathPos::Sup && s.text == "α"),
            "\\alpha 应落在 Sup 段：{segs:?}"
        );
        // 下标同样按完整命令分组。
        assert_eq!(math_to_unicode(r"x_\alpha"), "xα");
        let sub_segs = math_to_segments(r"x_\alpha");
        assert!(
            sub_segs
                .iter()
                .any(|s| s.pos == MathPos::Sub && s.text == "α"),
            "\\alpha 应落在 Sub 段：{sub_segs:?}"
        );
    }

    #[test]
    fn spacing_commands_and_escaped_braces_are_preserved() {
        assert_eq!(math_to_unicode(r"a\,b"), "a\u{2009}b");
        assert_eq!(math_to_unicode(r"a\;b"), "a\u{2005}b");
        assert_eq!(math_to_unicode(r"a\:b"), "a\u{205F}b");
        assert_eq!(math_to_unicode(r"a\!b"), "ab");
        assert_eq!(math_to_unicode(r"\{x\}"), "{x}");
        assert_eq!(math_to_unicode(r"\{a+b\}"), "{a+b}");
        // segments 与 unicode 平铺保持一致。
        let segs = math_to_segments(r"a\,b");
        let flat: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(flat, math_to_unicode(r"a\,b"));
    }

    #[test]
    fn escaped_braces_inside_group_do_not_shift_group_boundaries() {
        // 组扫描遇 `\` 应连下一字符跳过括号计数：`\{`/`\}` 不是分组边界。
        // 演算：`\frac{\{}{2}` → 分子 `\{` → `{`，分母 `2` → `{/2`。
        assert_eq!(math_to_unicode(r"\frac{\{}{2}"), "{/2");
        let segs = math_to_segments(r"x^\frac{\{}{2}");
        let pairs: Vec<(MathPos, &str)> =
            segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "{/²")]);
        // `x^{\}}`：上标组内容为 `\}` → `}`，不能被中间 `}` 提前截断。
        let segs = math_to_segments(r"x^{\}}");
        let pairs: Vec<(MathPos, &str)> =
            segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "}")]);
        assert_eq!(math_to_unicode(r"x^{\}}"), "x}");
    }

    #[test]
    fn script_args_consume_command_parameters() {
        // `\frac`/`\tfrac`/`\dfrac` 在脚本位须连带两个参数组一起消费。
        // 演算：`x^\frac{1}{2}` → Sup(`1/2`) → 上标映射 `¹/²`。
        for cmd in ["frac", "tfrac", "dfrac"] {
            let src = format!(r"x^\{cmd}{{1}}{{2}}");
            let segs = math_to_segments(&src);
            let pairs: Vec<(MathPos, &str)> =
                segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
            assert_eq!(
                pairs,
                vec![(MathPos::Normal, "x"), (MathPos::Sup, "¹/²")],
                "{src}"
            );
            assert_eq!(math_to_unicode(&src), "x¹/²", "{src}");
        }
        // 嵌套分式：`x^\frac{\frac{1}{2}}{3}` → `1/2/3` → `¹/²/³`。
        assert_eq!(math_to_unicode(r"x^\frac{\frac{1}{2}}{3}"), "x¹/²/³");
        // `\sqrt{2}`：根号体随命令消费，不泄漏 `{2}` 到正文。
        let segs = math_to_segments(r"x^\sqrt{2}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "√²")]);
        assert_eq!(math_to_unicode(r"x^\sqrt{2}"), "x√²");
        // `\sqrt[3]{2}`：可选 `[...]` 与 `{...}` 均被消费，不把 `[3]{2}` 漏到正文。
        assert_eq!(math_to_unicode(r"x^\sqrt[3]{2}"), "x√[³]²");
        // `\text`/`\mathrm`/`\operatorname`/`\mbox` 消费一个组。
        for cmd in ["text", "mathrm", "operatorname", "mbox"] {
            let src = format!(r"x^\{cmd}{{1}}");
            let segs = math_to_segments(&src);
            let pairs: Vec<(MathPos, &str)> =
                segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
            assert_eq!(
                pairs,
                vec![(MathPos::Normal, "x"), (MathPos::Sup, "¹")],
                "{src}"
            );
            assert_eq!(math_to_unicode(&src), "x¹", "{src}");
        }
        // 下标同样消费带参命令。
        assert_eq!(math_to_unicode(r"x_\frac{1}{2}"), "x₁/₂");
        let segs = math_to_segments(r"x_\sqrt{2}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sub, "√₂")]);
    }

    #[test]
    fn script_args_generic_tex_parameters() {
        // 单参命令通用消费：`\mathbf{v}` 的 `{v}` 必须留在上标段而非漏进正文。
        // 演算：`x^\mathbf{v}` → Normal(`x`) + Sup(`v`)（`v` 无上标码位保留原字符）。
        let segs = math_to_segments(r"x^\mathbf{v}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "v")]);
        assert_eq!(math_to_unicode(r"x^\mathbf{v}"), "xv");

        // 无花括号单 token 参数：`x^\frac12` → Sup(`1/2`) → `¹/²`，`12` 不漏到正文。
        let segs = math_to_segments(r"x^\frac12");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "¹/²")]);
        assert_eq!(math_to_unicode(r"x^\frac12"), "x¹/²");

        // 花括号分式精确输出：`x^\frac{a}{b}` → Sup(`a/b`)。
        let segs = math_to_segments(r"x^\frac{a}{b}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "a/b")]);
        assert_eq!(math_to_unicode(r"x^\frac{a}{b}"), "xa/b");

        // 根号体精确输出：`x^\sqrt{2}` → Sup(`√²`)，与既有断言同口径。
        let segs = math_to_segments(r"x^\sqrt{2}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(pairs, vec![(MathPos::Normal, "x"), (MathPos::Sup, "√²")]);
        assert_eq!(math_to_unicode(r"x^\sqrt{2}"), "x√²");

        // 其余单参命令（字体/重音/修饰）同样消费一个参数，不把参数组漏到正文。
        for cmd in [
            "mathrm", "mathit", "mathbb", "mathcal", "mathfrak", "mathsf", "mathtt",
            "text", "operatorname", "bar", "overline", "hat", "widehat", "tilde",
            "vec", "dot", "ddot", "underline",
        ] {
            let src = format!(r"x^\{cmd}{{v}}");
            let segs = math_to_segments(&src);
            let pairs: Vec<(MathPos, &str)> =
                segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
            assert_eq!(
                pairs,
                vec![(MathPos::Normal, "x"), (MathPos::Sup, "v")],
                "{src}"
            );
        }
    }

    #[test]
    fn lim_scripts_and_to_symbol_render_correctly() {
        // 精确锁定输出：`\lim` → Normal("lim")，下标组 `x\to 0` 展平为 `x→ 0`
        // 再逐字符下标映射 → Sub("ₓ→ ₀")（箭头/空格无下标码位保留原字符）。
        let segs = math_to_segments(r"\lim_{x\to 0}");
        let pairs: Vec<(MathPos, &str)> = segs.iter().map(|s| (s.pos, s.text.as_str())).collect();
        assert_eq!(
            pairs,
            vec![(MathPos::Normal, "lim"), (MathPos::Sub, "ₓ→ ₀")]
        );
        let uni = math_to_unicode(r"\lim_{x\to 0}");
        assert_eq!(uni, "limₓ→ ₀");
        assert!(!uni.contains('\\'), "不得残留反斜杠：{uni}");
    }

    #[test]
    fn input_length_guard_uses_shared_limit_and_truncates() {
        let over = "x".repeat(MAX_MATH_INPUT_CHARS + 100);
        let out = math_to_unicode(&over);
        assert_eq!(
            out.chars().count(),
            MAX_MATH_INPUT_CHARS,
            "超限输入应按共享字符上限截断"
        );
    }
}
