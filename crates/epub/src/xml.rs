use anyhow::bail;

use crate::limits::{MAX_TREE_DEPTH, MAX_XML_NODES};

/// 带安全上限解析 XML（节点数硬上界 + 禁 DTD + 元素深度预扫描）：
/// 三处 `Document::parse` 统一入口。
///
/// P0-B2：`roxmltree::Document::parse` 对深层嵌套元素会**递归**（2 万层即栈溢出
/// abort），`nodes_limit` 只限**节点数**、不限**深度**——所以解析前先做一次
/// **元素嵌套深度预扫描**，超 [`MAX_TREE_DEPTH`] 即视为不可信深层结构直接拒绝，
/// 不让 roxmltree 解析（否则 16MiB 恶意章节可先炸掉调用栈）。
pub(crate) fn parse_xml(text: &str) -> anyhow::Result<roxmltree::Document<'_>> {
    if max_xml_element_depth(text) > MAX_TREE_DEPTH {
        bail!("XML 元素嵌套深度超上限（>{MAX_TREE_DEPTH} 层），拒绝解析");
    }
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: MAX_XML_NODES,
            allow_dtd: false,
            ..roxmltree::ParsingOptions::default()
        },
    )
    .map_err(Into::into)
}

/// 预扫描 XML 的**元素嵌套最大深度**（迭代、O(n)、不建树）。
///
/// 只统计真实元素开/闭标签，其余一律跳过（这些结构内部可能含会误导计数的
/// `<`/`>`）：注释 `<!--…-->`、`<![CDATA[…]]>`、`<?…?>`、`<!…>` 声明（含
/// DOCTYPE 内部子集）整体跳过；元素标签内部按引号跳过属性值。
///
/// 安全前提：对 **well-formed XML** 计深精确（开 `+1`/闭 `-1`/自闭合 `/>` 不变）；
/// 名字起始判定必须含非 ASCII 首字节（XML 1.0 `NameStartChar` 允许 Unicode 字母，
/// 见 [`is_xml_name_start`]）——只认 ASCII 会让 `<α>`（U+03B1 首字节 0xCE）这类
/// **合法名**落入裸 `<` 分支，深 Unicode 名树零计数放行、绕过预扫描直入 roxmltree
/// 递归（300+ 层即 0xC00000FD 栈溢出）。
/// 对非法裸 `<`（ASCII 非名起始）只多跳一个字节——这类输入 roxmltree 本就拒绝
/// （不会走到深树），故不存在「漏判后真去解析深树」的路径。
pub(crate) fn max_xml_element_depth(xml: &str) -> usize {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        match *bytes.get(i + 1).unwrap_or(&0) {
            // `<!`：注释 / CDATA / DOCTYPE 等声明，整体跳过
            b'!' => {
                if bytes.get(i + 2) == Some(&b'-') && bytes.get(i + 3) == Some(&b'-') {
                    match find_bytes(bytes, i + 4, b"-->") {
                        Some(end) => i = end + 3,
                        None => return max_depth,
                    }
                } else if bytes.get(i + 2) == Some(&b'[') {
                    match find_bytes(bytes, i + 9, b"]]>") {
                        Some(end) => i = end + 3,
                        None => return max_depth,
                    }
                } else {
                    i = skip_declaration(bytes, i);
                }
            }
            // `<?`：处理指令
            b'?' => match find_bytes(bytes, i + 2, b"?>") {
                Some(end) => i = end + 2,
                None => return max_depth,
            },
            // `</`：结束标签
            b'/' => {
                depth = depth.saturating_sub(1);
                i = skip_to_tag_end(bytes, i).saturating_add(1);
            }
            c if is_xml_name_start(c) => {
                // 开始标签：判断是否自闭合（`/>`）再计深
                let end = skip_to_tag_end(bytes, i);
                let self_closing = end > i && bytes[end.saturating_sub(1)] == b'/';
                if !self_closing {
                    depth += 1;
                    max_depth = max_depth.max(depth);
                }
                i = end.saturating_add(1);
            }
            // 裸 `<`（非法 XML，roxmltree 会拒绝）：跳过
            _ => i += 1,
        }
    }
    max_depth
}

/// 在 `bytes[start..]` 里找第一个子串 `pat`，返回其起始索引（找不到返回 `None`）。
fn find_bytes(bytes: &[u8], start: usize, pat: &[u8]) -> Option<usize> {
    if start >= bytes.len() || pat.is_empty() {
        return None;
    }
    let mut i = start;
    while i + pat.len() <= bytes.len() {
        if &bytes[i..i + pat.len()] == pat {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 跳过 `<!…>` 声明（DOCTYPE/ENTITY 等）：尊重引号与内部子集 `[…]`，
/// 返回收尾 `>` 之后的下标（找不到则返回 `bytes.len()`）。
fn skip_declaration(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut bracket = 0i32;
    let mut quote = 0u8;
    while i < bytes.len() {
        let c = bytes[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'[' {
            bracket += 1;
        } else if c == b']' {
            bracket -= 1;
        } else if c == b'>' && bracket <= 0 {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// 跳过标签体的收尾 `>`（元素开始/结束标签共用），尊重引号；返回 `>` 下标。
fn skip_to_tag_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut quote = 0u8;
    while i < bytes.len() {
        let c = bytes[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'>' {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

/// XML 名字起始字符（宽松判据）。well-formed 名字必以字母/`_`/`:` 开头；
/// 且 XML 1.0 `NameStartChar` 允许**非 ASCII** 起始（Unicode 字母如 `α`=U+03B1，
/// UTF-8 首字节 ≥ 0x80）——非 ASCII 首字节一律视为名字起始即可：多算只朝更安全偏
/// （把非名起始当成名字开标签计深只会多计、不会漏计；真正非法名 roxmltree 本会
/// 拒绝，不会走到深树）。
fn is_xml_name_start(c: u8) -> bool {
    c >= 0x80 || c.is_ascii_alphabetic() || c == b'_' || c == b':'
}

