use markdown::RowAlign;

use crate::limits::MAX_TREE_DEPTH;
use crate::xml::parse_xml;

/// 常见 HTML 命名实体 → Unicode 字面字符（供章节 XHTML 解析前预解码）。
///
/// roxmltree 只认 XML 预定义实体（`amp`/`lt`/`gt`/`quot`/`apos`）与数字字符引用
/// （`&#NNN;`/`&#xHH;`），真实 EPUB 正文常用 `&nbsp;`/`&mdash;`/`&ldquo;` 等 HTML
/// 命名实体，直接解析会整章 `Err` → 内容静默丢空。
///
/// 表**刻意不含**五个 XML 预定义实体与数字引用：它们交给 roxmltree 原地处理——
/// `&amp;nbsp;` 的 `&amp;` 保持原样 → roxmltree 解码为字面 `&nbsp;`，不会在预解码
/// 阶段被二次展开，杜绝「先解 `&amp;`→`&`、再把 `nbsp;` 当实体重解」的双重解码。
fn html_entity_value(name: &str) -> Option<&'static str> {
    Some(match name {
        "nbsp" => "\u{00A0}",   // 不换行空格
        "ensp" => "\u{2002}",   // 半角空格
        "emsp" => "\u{2003}",   // 全角空格
        "thinsp" => "\u{2009}", // 窄空格
        "mdash" => "\u{2014}",  // 破折号
        "ndash" => "\u{2013}",  // 短破折号
        "hellip" => "\u{2026}", // 省略号
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "bull" => "\u{2022}",
        "middot" => "\u{00B7}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "sect" => "\u{00A7}",
        "para" => "\u{00B6}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "plusmn" => "\u{00B1}",
        "micro" => "\u{00B5}",
        "deg" => "\u{00B0}",
        "ne" => "\u{2260}",
        "le" => "\u{2264}",
        "ge" => "\u{2265}",
        "frac12" => "\u{00BD}",
        "frac14" => "\u{00BC}",
        "frac34" => "\u{00BE}",
        "eacute" => "\u{00E9}",
        "egrave" => "\u{00E8}",
        "euml" => "\u{00EB}",
        "ocirc" => "\u{00F4}",
        "uuml" => "\u{00FC}",
        "aacute" => "\u{00E1}",
        "agrave" => "\u{00E0}",
        "ccedil" => "\u{00E7}",
        _ => return None,
    })
}

/// 一次性从左到右扫描，把章节 XHTML 里表中命中的 `&name;` 预解码为字面字符。
///
/// - 命中（表内，如 `&nbsp;`）→ 替换为对应字符，扫描从 `;` 之后继续；
/// - 未命中（`&amp;`/`&lt;`/`&gt;`/`&quot;`/`&apos;`、数字字符引用、未知实体）→
///   `&` 原样保留、只推进 1 字节，其后的字面字符不再当实体序列处理。
///
/// 因替换只发生在「完整 `&name;`」，且未命中时按单字符推进，`&amp;nbsp;` 的
/// `&amp;` 不会先变 `&` 再触发二次替换（`&amp;` 原样保留，`nbsp;` 只是后继字面）；
/// 输出中不会**新引入** `&`/`<`/`>`/`"`/`'`，不会破坏 XML 良构。
fn decode_html_named_entities(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // 找下一个 `&`：其前逐段原样拷贝；没有则剩余全部原样拷出。
        let amp = bytes[i..].iter().position(|&b| b == b'&').map(|p| i + p);
        let Some(a) = amp else {
            out.push_str(&text[i..]);
            break;
        };
        out.push_str(&text[i..a]);
        // 尝试匹配 `&name;`：名字为 ASCII 字母数字；数字引用（`&#…`）不匹配 → 保留。
        let mut name_end = a + 1;
        while name_end < bytes.len() && bytes[name_end].is_ascii_alphanumeric() {
            name_end += 1;
        }
        if name_end > a + 1
            && name_end < bytes.len()
            && bytes[name_end] == b';'
            && let Some(repl) = html_entity_value(&text[a + 1..name_end])
        {
            out.push_str(repl);
            i = name_end + 1; // 跳过 `;`，后继内容从字面继续
        } else {
            // 未命中：`&` 原样保留，推进 1 字节（防漏字符）
            out.push('&');
            i = a + 1;
        }
    }
    out
}

/// 把一棵 XHTML 章节转成 Markdown。
///
/// 支持：标题(h1..h6)、段落(p)、引述(blockquote)、列表(ul/ol/li)、
/// 换行(br)、图片(img)、忽略 head/style/script。EPUB 排版增强：
/// - `p.signature` / `div.float-r` / `div.float-l` → 行首加 `%%ALIGN:(RIGHT|LEFT)%%`
///   指令（渲染器据此右/左对齐，右对齐/浮段不做正文首行缩进）；
/// - 正文的 `<a id="noteN"><sup>[N]</sup></a>` 脚注标记 → `[^N]`（渲染器做悬浮卡片）；
/// - 「注释」章的 `p.note` 段落 → 抽出 (注记号 → 注释正文) 进 `notes`（正文仍照常渲染）。
///
/// `on_img`：`(src, alt) -> Option<绝对路径>`（把 zip 内图片落盘后返回路径，
/// 用于生成 `![alt](path)`；返回 None 时输出文本占位）。
pub(crate) fn xhtml_to_markdown(
    html: &str,
    on_img: &mut dyn FnMut(&str, &str) -> Option<String>,
    notes: &mut std::collections::BTreeMap<usize, String>,
) -> String {
    // roxmltree 不支持 DTD：真实 EPUB 的 XHTML 章节几乎都带 `<!DOCTYPE html
    // PUBLIC "…//DTD XHTML…dtd">`，直接解析会整章失败（"XML with DTD detected"）
    // → 每章输出空 → 整书空文档（打开黑屏无字）。解析前先剥离 DOCTYPE。
    let html = strip_doctype(html);
    // roxmltree 只认 5 个 XML 预定义实体 + 数字字符引用；正文的 HTML 命名实体
    // （`&nbsp;`/`&mdash;`/`&ldquo;` 等）预解码为字面字符，防整章解析 Err 静默丢空。
    let html = decode_html_named_entities(&html);
    let doc = match parse_xml(&html) {
        Ok(d) => d,
        Err(_) => return String::new(),
    };
    let mut out = String::new();
    walk_body(&doc.root_element(), &mut out, 0, 0, None, notes, on_img);
    // 修整：多个空行合并、去掉行尾空格
    let mut result = String::with_capacity(out.len());
    let mut blank = 0usize;
    for line in out.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        result.push_str(line);
        result.push('\n');
    }
    result
}

/// 剥离 `<!DOCTYPE …>` 声明（可跨行、可含内部子集 `[ … ]`；正文不需要 DTD）。
///
/// 返回新串：`<!DOCTYPE` 起始处（按字节，ASCII 大小写不敏感）被整体移除，
/// 声明之前（如 `<?xml …?>` 前导，roxmltree 可正常处理）与声明之后的内容保留。
pub(crate) fn strip_doctype(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let Some(start) = lower.find("<!doctype") else {
        return html.to_string();
    };
    let bytes = html.as_bytes();
    let mut i = start + "<!doctype".len();
    let mut bracket_depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => bracket_depth += 1,
            b']' => bracket_depth -= 1,
            b'>' if bracket_depth <= 0 => break,
            _ => {}
        }
        i += 1;
    }
    let rest = (i + 1).min(bytes.len());
    let mut out = String::with_capacity(html.len());
    out.push_str(&html[..start]);
    out.push_str(&html[rest..]);
    out
}

/// 递归遍历正文元素。
///
/// - `quoted`：当前引述嵌套深度；
/// - `align`：从祖先 `float-r`/`float-l` 继承的对齐（`p.signature` 会就地覆写为右）；
/// - `notes`：脚注表（「注释」章的 `p.note` 段落在此登记）。
fn walk_body(
    node: &roxmltree::Node,
    out: &mut String,
    depth: usize,
    quoted: usize,
    align: Option<RowAlign>,
    notes: &mut std::collections::BTreeMap<usize, String>,
    on_img: &mut dyn FnMut(&str, &str) -> Option<String>,
) {
    // P0-B2：递归深度硬上限——超限即截断（该子树不再下行），不 panic/不 abort/不无限递归。
    if depth > MAX_TREE_DEPTH {
        return;
    }
    match node.tag_name().name() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => return emit_heading(node, out),
        "p" => return emit_paragraph(node, out, quoted, align, notes),
        "blockquote" => {
            out.push('\n');
        }
        "ul" | "ol" => {}
        "li" => return emit_list_item(node, out, quoted, align),
        "a" => {
            if emit_link_note(node, out) {
                return;
            }
        }
        "img" | "image" => return emit_image(node, out, on_img),
        "br" => {
            out.push('\n');
            return;
        }
        "sup" => return emit_sup(node, out),
        "title" | "style" | "script" | "head" | "meta" | "link" | "#comment" => return,
        _ => {}
    }

    let child_quoted = quoted + usize::from(node.has_tag_name("blockquote"));
    // `float-r` / `float-l` 容器内的段落下移该对齐（也用于取消正文首行缩进）。
    let child_align = if node.has_tag_name("div") {
        match node
            .attribute("class")
            .unwrap_or("")
            .split_whitespace()
            .find(|c| {
                *c == "float-r" || *c == "float-l" || *c == "float-right" || *c == "float-left"
            }) {
            Some("float-r") | Some("float-right") => Some(RowAlign::Right),
            Some("float-l") | Some("float-left") => Some(RowAlign::Left),
            _ => align,
        }
    } else {
        align
    };
    for child in node.children() {
        if child.is_element() || child.is_text() {
            walk_body(
                &child,
                out,
                depth + 1,
                child_quoted,
                child_align,
                notes,
                on_img,
            );
        }
    }
}

/// `h1..h6` → markdown 标题行。
fn emit_heading(node: &roxmltree::Node, out: &mut String) {
    let level = node.tag_name().name()[1..].parse::<u8>().unwrap_or(1);
    let text = node_text_epub(node, 0);
    out.push('\n');
    out.push_str(&"#".repeat(level as usize));
    out.push(' ');
    out.push_str(text.trim());
    out.push_str("\n\n");
}

/// `p` → 段落：落款右对齐/`<br>` 分行/「注释定义」改写 `[N]`→`[!N]` 并登记 `notes`/
/// 正文首行缩进 2 全角空格（引述/对齐行不缩进）。
fn emit_paragraph(
    node: &roxmltree::Node,
    out: &mut String,
    quoted: usize,
    align: Option<RowAlign>,
    notes: &mut std::collections::BTreeMap<usize, String>,
) {
    let cls = node.attribute("class").unwrap_or("");
    // 落款（签名）段落右对齐；其余沿用祖先对齐（float-r→右 / float-l→左）。
    let p_align = if cls.split_whitespace().any(|c| c == "signature") {
        Some(RowAlign::Right)
    } else {
        align
    };
    // 按 `<br>` 切开成多行（落款“…恩格斯<br/>1882年1月21日于伦敦”分行显示）。
    let mut segs = node_text_epub_lines(node);
    // 「注释」章：`p.note` 段落的 leading `<a id="footnoteN">[N]</a>` 是「注释定义」标记
    // → 改写成 `[!N]`（渲染层识别为定义标记，可逆跳到文内对应位置）；
    // 同时抽出 (注记号 → 注释正文) 进 `notes`（悬浮卡片数据源）。
    let note_def = leading_footnote_id(node).is_some();
    if note_def
        && let Some(first) = segs.iter_mut().find(|s| !s.trim().is_empty())
        && let Some(rel) = first.find('[')
    {
        let after = &first[rel + 1..];
        let d = after.chars().take_while(|c| c.is_ascii_digit()).count();
        if d > 0 && after[d..].starts_with(']') {
            first.insert(rel + 1, '!');
        }
    }
    let joined = segs.join("\n");
    let t = joined.trim().to_string();
    if note_def && let Some(n) = leading_footnote_id(node) {
        // 定义标记已被改写为 `[!N]`（上一段插入 `!`），正文提取要兼容
        // 改写后的前缀（先 `[!N]`、再回落裸 `[N]`），否则注释表永远为空。
        let def = format!("[!{n}]");
        let plain = format!("[{n}]");
        let rest = t
            .strip_prefix(def.as_str())
            .or_else(|| t.strip_prefix(plain.as_str()));
        if let Some(rest) = rest {
            notes
                .entry(n)
                .or_insert_with(|| rest.trim_start_matches('\u{3000}').trim().to_string());
        }
    }
    // 正文（`class="text"` 或空 class、且不在引述块内）首行缩进 2 字符：
    // 行首前置两个全角空格，渲染时折行后天然「首行缩进、次行顶格」；
    // 对齐行（落款/浮段）与引述/注释等段落不缩进。
    let is_body_text =
        quoted == 0 && (cls.split_whitespace().any(|c| c == "text") || cls.trim().is_empty());
    for seg in segs.into_iter().map(|s| s.trim().to_string()) {
        if seg.is_empty() {
            continue;
        }
        // 对齐段落每一 `br` 行都带对齐指令（多行落款整块靠右）。
        let line = match (p_align, is_body_text) {
            (Some(a), _) => {
                let mut s = String::with_capacity(seg.len() + 16);
                s.push_str(align_directive(a));
                s.push_str(&seg);
                s
            }
            (None, true) => format!("\u{3000}\u{3000}{seg}"),
            _ => seg,
        };
        if !line.trim().is_empty() {
            out.push_str(&quote_prefix(&line, quoted));
            out.push('\n');
        }
    }
}

/// `li` → 列表项（有序 `- ` / 无序 `• `，可带祖先对齐）。
fn emit_list_item(
    node: &roxmltree::Node,
    out: &mut String,
    quoted: usize,
    align: Option<RowAlign>,
) {
    let t = node_text_epub(node, 0);
    let t = t.trim().to_string();
    if !t.is_empty() {
        let line = match align {
            Some(a) => {
                let mut s = String::with_capacity(t.len() + 16);
                s.push_str(align_directive(a));
                s.push_str(&t);
                s
            }
            None => t,
        };
        let marker = if parent_is_ordered(node) {
            "- "
        } else {
            "• "
        };
        out.push_str(marker);
        out.push_str(&quote_prefix(&line, quoted));
        out.push('\n');
    }
}

/// `a` → 返回 true 表示它是正文脚注锚（已输出 `[^N]`，调用方不再下钻）；
/// false 表示普通链接，交给子节点递归。
fn emit_link_note(node: &roxmltree::Node, out: &mut String) -> bool {
    // 正文脚注标记：`<a id="noteN" href="...#footnoteN"><sup>[N]</sup></a>`
    // → `[^N]`（渲染层做悬浮卡片；通常已在 p/标题内被 [`node_text_epub`]
    // 处理，此处兜底裸露在 div/块外的锚）；普通链接原样走子节点文本。
    if let Some(n) = note_ref_at(node) {
        out.push_str(&format!(" [^{n}] "));
        return true;
    }
    false
}

/// `img` / SVG `image` → 内/外取址解析后交给 `on_img` 落 markdown 图片（失败退化为引用块）。
fn emit_image(
    node: &roxmltree::Node,
    out: &mut String,
    on_img: &mut dyn FnMut(&str, &str) -> Option<String>,
) {
    let alt = node.attribute("alt").unwrap_or("").to_string();
    // `<img src>` 与 SVG `<image xlink:href>` 两种取址方式。
    // 命名空间属性（href/xlink:href）逐个扫描，避免依赖限定名解析。
    let mut src = node.attribute("src").unwrap_or("").to_string();
    if src.is_empty() {
        for a in node.attributes() {
            let name = a.name();
            if name == "href" || name.ends_with(":href") || name == "xlink:href" {
                src = a.value().to_string();
                break;
            }
        }
    }
    match on_img(&src, &alt) {
        Some(path) => {
            let alt_esc = if alt.is_empty() {
                "图片".to_string()
            } else {
                alt.clone()
            };
            out.push_str(&format!("\n\n![{alt_esc}]({path})\n\n"));
        }
        None => {
            let label = if alt.is_empty() {
                "图片".to_string()
            } else {
                alt.clone()
            };
            out.push_str(&format!("\n\n> [图片：{label}]\n\n"));
        }
    }
}

/// `sup` → 可读文本（如 `[N]` 上标，转换为 ` [N] `）。
fn emit_sup(node: &roxmltree::Node, out: &mut String) {
    let t = node_text(node);
    let t = t.trim().to_string();
    if !t.is_empty() {
        out.push_str(&format!(" [{t}] "));
    }
}

/// `%%ALIGN:X%%` 指令串（渲染层据此对齐该行）。
fn align_directive(a: RowAlign) -> &'static str {
    match a {
        RowAlign::Left => "%%ALIGN:LEFT%%",
        RowAlign::Center => "%%ALIGN:CENTER%%",
        RowAlign::Right => "%%ALIGN:RIGHT%%",
    }
}

/// 「注释」段落的 leading 脚注锚 id：`footnoteN` → `N`（无则 `None`）。
fn leading_footnote_id(node: &roxmltree::Node) -> Option<usize> {
    let a = node
        .children()
        .find(|c| c.is_element() && c.has_tag_name("a"))?;
    let id = a.attribute("id")?;
    id.strip_prefix("footnote")?.parse().ok()
}

/// 从正文脚注锚的 href（如 `part0018.html#footnote1`）里取注记号。
fn note_ref_number(href: &str) -> Option<usize> {
    let after = href.split("#footnote").nth(1)?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// 找出 `s` 里全部脚注标记（正文引用 `[^N]` / 注释定义 `[!N]`）的字节区间与裸号。
/// 返回 `(起始字节, 结束字节(不含,含 `]`), 裸号)`；`s[start..end]` 即整个标记。
/// 非脚注方括号 / 多字节字符按字符边界跳过（防切在多字节 UTF-8 中间）。
fn note_marker_ranges(s: &str) -> Vec<(usize, usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < b.len() {
        if b[i] == b'[' && (b[i + 1] == b'^' || b[i + 1] == b'!') {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2 && j < b.len() && b[j] == b']' {
                let local: usize = s[i + 2..j].parse().unwrap_or(0);
                out.push((i, j + 1, local));
                i = j + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    out
}

/// 把 `s` 里全部脚注标记的裸号按 `renumber` 换算后改写（只换数字，标记形态
/// `[^N]`/`[!N]` 保持不变）。映射表没覆盖的号原样保留；无标记时直接返回原串。
pub(crate) fn renumber_note_markers(s: &str, renumber: &dyn Fn(usize) -> usize) -> String {
    let marks = note_marker_ranges(s);
    if marks.is_empty() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut prev = 0usize;
    for (start, end, local) in marks {
        out.push_str(&s[prev..start]);
        out.push_str(&s[start..start + 2]); // `[^` 或 `[!`
        out.push_str(&renumber(local).to_string());
        out.push(']');
        prev = end;
    }
    out.push_str(&s[prev..]);
    out
}

/// 给引述层级加 `>` 前缀的辅助：每行前加对应数量 `> `。
fn quote_prefix(text: &str, quoted: usize) -> String {
    if quoted == 0 {
        return text.to_string();
    }
    let prefix = "> ".repeat(quoted);
    format!("{prefix}{text}")
}

/// 取节点及其后代的全部文本（含嵌套元素文本，忽略注释）。
pub(crate) fn node_text(node: &roxmltree::Node) -> String {
    let mut s = String::new();
    for n in node.descendants() {
        if n.is_text()
            && let Some(t) = n.text()
        {
            s.push_str(t);
        }
    }
    s
}

/// 取段落等**正文容器**的文本，但把正文脚注锚
/// （`<a id="noteN" href="...#footnoteN"><sup>[N]</sup></a>`）替换成 `[^N]` 标记
/// （渲染层据此做悬浮注释卡片）。普通链接/注释章锚（`id="footnoteN"`）按文本走。
fn node_text_epub(node: &roxmltree::Node, depth: usize) -> String {
    // P0-B2：文本递归同走深度上限，超限截断（不再下钻），防恶意 `<p>` 内深嵌套撑栈。
    if depth > MAX_TREE_DEPTH {
        return String::new();
    }
    let mut s = String::new();
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                s.push_str(t);
            }
        } else if child.is_element() {
            if child.has_tag_name("a")
                && let Some(n) = note_ref_at(&child)
            {
                s.push_str(&format!(" [^{n}] "));
                continue; // 跳过其 `<sup>[N]</sup>` 子节点
            }
            s.push_str(&node_text_epub(&child, depth + 1));
        }
    }
    s
}

/// 同 [`node_text_epub`]，但把段落里的 `<br>` 当成**换行**：返回按 `<br>` 切开的
/// 多段文本（EPUB 落款如“卡尔·马克思 弗里德里希·恩格斯<br/>1882年1月21日于伦敦”
/// 应分别成行，而不是挤在同一行）。
fn node_text_epub_lines(node: &roxmltree::Node) -> Vec<String> {
    let mut segs = vec![String::new()];
    walk_text_lines(node, 0, &mut segs);
    segs
}

fn walk_text_lines(node: &roxmltree::Node, depth: usize, segs: &mut Vec<String>) {
    // P0-B2：文本递归同走深度上限，超限截断（不再下钻）。
    if depth > MAX_TREE_DEPTH {
        return;
    }
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                segs.last_mut().unwrap().push_str(t);
            }
        } else if child.is_element() {
            if child.has_tag_name("br") {
                // 换行：收束当前段，新起一段。
                if !segs.last().unwrap().is_empty() {
                    segs.push(String::new());
                }
                continue;
            }
            if child.has_tag_name("a")
                && let Some(n) = note_ref_at(&child)
            {
                segs.last_mut().unwrap().push_str(&format!(" [^{n}] "));
                continue;
            }
            walk_text_lines(&child, depth + 1, segs);
        }
    }
}

/// `a` 是否正文脚注锚（`id^=note` + `href` 含 `#footnote`）；返回注记号。
fn note_ref_at(node: &roxmltree::Node) -> Option<usize> {
    if !node.has_tag_name("a") {
        return None;
    }
    let id = node.attribute("id").unwrap_or("");
    if !id.starts_with("note") {
        return None;
    }
    note_ref_number(node.attribute("href").unwrap_or(""))
}

/// 判断列表项是否有序（父级 `<ol>`）。
fn parent_is_ordered(node: &roxmltree::Node) -> bool {
    node.parent()
        .map(|p| p.has_tag_name("ol"))
        .unwrap_or(false)
}

