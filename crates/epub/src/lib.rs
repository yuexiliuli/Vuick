//! EPUB 读取模块。
//!
//! 一个 EPUB 是 OCF 容器（zip）：
//! - `mimetype`：固定首文件，`application/epub+zip`
//! - `META-INF/container.xml`：指出 OPF 路径
//! - `content.opf`：书籍元数据 + 清单(manifest) + 阅读顺序(spine)
//! - 每个章节是一个 XHTML 文件（spine 决定阅读顺序）
//!
//! 本模块把 EPUB 解析成**平铺的 XHTML 文本流**后转成 Markdown，交给
//! 统一 WyEditor 只读宿主渲染（`markdown::wysiwyg::WyEditor`，M5-B5 P4-2
//! 终态；`MarkdownPreview` 预览引擎已删）。
//! 图片以**内存字节**形式保存在 [`EpubDocument::images`]（虚拟 src → 字节），
//! 渲染时交给预览直接从内存解码显示，全程不写硬盘。

mod content;
mod limits;
mod parse;
mod xml;

#[cfg(test)]
mod tests;

pub use limits::EpubLimits;
pub use parse::{EpubDocument, parse_epub_file, parse_epub_reader};
