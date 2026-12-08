use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use gpui::{Image, ImageFormat};

use config::markdown::EPUB_IMG_SCHEME;

use crate::content::{node_text, renumber_note_markers, xhtml_to_markdown};
use crate::limits::{EpubLimits, EPUB_MAX_ZIP_ENTRIES};
use crate::xml::parse_xml;

/// 解析后的 EPUB 文档：元数据 + 按 spine 顺序的章节 Markdown 文本 + 内存图片。
#[derive(Debug, Clone, Default)]
pub struct EpubDocument {
    /// 书名（dc:title）
    pub title: String,
    /// 作者（dc:creator）
    pub author: String,
    /// 按阅读顺序拼接的整书 Markdown 文本（每章以章标题开始）
    pub markdown: String,
    /// 章节数
    pub chapter_count: usize,
    /// 内存图片表：markdown 里的虚拟 src（`epubimg://xxx`）→ 图片字节。
    /// 渲染时由预览查表直接解码，不落盘。
    pub images: HashMap<String, Arc<Image>>,
    /// 脚注表：注记号 → 注释正文（正文里 `[^n]` 悬浮卡片的数据源）。
    pub notes: std::collections::BTreeMap<usize, String>,
}

/// 从 `.epub` 文件路径解析文档（用 [`EpubLimits::default`] 安全上限）。
pub fn parse_epub_file(path: &Path) -> Result<EpubDocument> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("无法打开 EPUB 文件：{}", path.display()))?;
    parse_epub_reader(file)
}

/// 从任意 `Read + Seek` 读取器解析 EPUB（zip 需要 seek），用默认安全上限。
pub fn parse_epub_reader<R: Read + std::io::Seek>(reader: R) -> Result<EpubDocument> {
    parse_epub_reader_limited(reader, EpubLimits::default())
}

/// 带注入上限地解析（生产默认 [`EpubLimits::default`]；测试注入小值验证各闸）。
/// 全部 DoS 面在此收敛：单条目 take 限长、图片数、图片总量、整书 markdown、章节数。
pub(crate) fn parse_epub_reader_limited<R: Read + std::io::Seek>(
    reader: R,
    limits: EpubLimits,
) -> Result<EpubDocument> {
    let mut archive = zip::ZipArchive::new(reader).context("无效的 EPUB（zip 容器读取失败）")?;

    // zip 条目总数硬上界：`ZipArchive::new` 已全量物化中央目录，超限即整档拒绝
    // （结构条目三件套 + 海量垃圾条目都在 `len()` 内，一并计入）。
    if archive.len() > EPUB_MAX_ZIP_ENTRIES {
        bail!(
            "zip 条目总数超上限（{} > {EPUB_MAX_ZIP_ENTRIES}），拒绝解析",
            archive.len()
        );
    }

    // 1) 定位 OPF：读 META-INF/container.xml
    let container_xml = read_zip_entry(
        &mut archive,
        "META-INF/container.xml",
        limits.max_entry_bytes,
    )
    .context("EPUB 缺少 META-INF/container.xml")?;
    let opf_path = find_opf_path(&container_xml)?;

    // 2) 读取 OPF：解析 metadata + manifest + spine
    let opf_xml = read_zip_entry(&mut archive, &opf_path, limits.max_entry_bytes)
        .with_context(|| format!("读取 OPF 失败：{opf_path}"))?;
    let (title, author, spine_hrefs) = parse_opf(&opf_xml, &opf_path)?;
    if spine_hrefs.len() > limits.max_chapter_count {
        bail!(
            "EPUB 章节数超上限（{} > {}），拒绝解析",
            spine_hrefs.len(),
            limits.max_chapter_count
        );
    }

    // 3) 按 spine 顺序逐章读取 XHTML → 转 Markdown；图片保留在内存（不落盘）
    let mut markdown = String::new();
    let mut images: HashMap<String, Arc<Image>> = HashMap::new();
    // 全局脚注表（键经「跨章冲突重编号」后整书唯一）
    let mut notes: std::collections::BTreeMap<usize, String> = std::collections::BTreeMap::new();
    // 跨章冲突时顺延分配的「下一个空闲全局脚注号」（随原号保留的号自动越过）
    let mut note_next_free: usize = 1usize;
    let base_dir = parent_zip_dir(&opf_path);
    // 虚拟 src → 字段/条目的去重（同一 zip 内路径只解码一次进内存）
    let mut img_cache: HashMap<String, String> = HashMap::new();
    let mut img_counter = 0usize;
    let mut img_total_bytes = 0usize;
    for href in &spine_hrefs {
        let entry_path = join_zip_path(&base_dir, href);
        let chapter_html = read_zip_entry(&mut archive, &entry_path, limits.max_entry_bytes)
            .with_context(|| format!("读取章节失败：{entry_path}"))?;
        let chapter_dir = {
            let s = href.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string();
            if s.is_empty() {
                base_dir.clone()
            } else {
                join_zip_path(&base_dir, &s)
            }
        };
        let mut on_img = |src: &str, _alt: &str| -> Option<String> {
            if src.is_empty() {
                return None;
            }
            // 去重键 = 解析后的 zip **完整路径**，而非原始 src：不同目录章节共用同名
            // `src`（如 `images/p.png`）会指向 zip 内**不同**文件，按 src 去重会让
            // 后章命中首章条目 → 渲染出首章字节（错图）。
            let full = join_zip_path(&chapter_dir, src);
            if let Some(vsrc) = img_cache.get(&full) {
                return Some(vsrc.clone());
            }
            if img_counter >= limits.max_image_count {
                return None; // 图片数超限：不再收进内存（渲染以 alt 占位兜底）
            }
            let file = archive.by_name(&full).ok()?;
            let mut bytes = Vec::new();
            // 单张图片解压限长（take 钳峰值，防压缩炸弹把单张解到几百 MiB 先分配）。
            file.take(limits.max_image_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.is_empty() {
                return None;
            }
            if bytes.len() > limits.max_image_bytes {
                return None; // 声明小实大（超 take 哨兵）：拒绝
            }
            if img_total_bytes.saturating_add(bytes.len()) > limits.max_image_total_bytes {
                return None; // 图片总字节超限：拒绝后续图片（已有图片保留，渲染部分可见）
            }
            img_counter += 1;
            img_total_bytes += bytes.len();
            // 以文件真实签名推断格式（扩展名可能误导：如 00001.jpeg 实为 PNG）
            let format = image_format_for_bytes(&bytes)?;
            let ext = format_ext(format);
            let vsrc = format!("{EPUB_IMG_SCHEME}{img_counter}.{ext}");
            // 内存持有字节：Image::from_bytes(format, bytes)
            images.insert(vsrc.clone(), Arc::new(Image::from_bytes(format, bytes)));
            img_cache.insert(full, vsrc.clone());
            Some(vsrc)
        };
        // 本章独立脚注表（裸号 → 文本）：`xhtml_to_markdown` 按本章原始裸号登记；
        // 跨章冲突重编号 + 并入全局表在下一步统一处理（不再 first-wins 丢后章定义）。
        let mut chapter_notes: std::collections::BTreeMap<usize, String> =
            std::collections::BTreeMap::new();
        let chapter_md = xhtml_to_markdown(&chapter_html, &mut on_img, &mut chapter_notes);
        // 跨章冲突重编号：只对「本章定义了脚注」的裸号做换算——
        // 与先前章节登记号无冲突的原样保留（全书连续编号的书型行为不变）；
        // 冲突的（每章独立重新编号的书型）顺延取全局空闲号。纯引用号（其定义在
        // 其它章节，如全局编号书型正文章引用末尾注释章）保持原号，跨章引用不受影响。
        // 本章定义与正文引用共用同一张映射，保证 `[^N]`/`[!N]` 与 notes 键一致。
        let chapter_md = {
            let mut map: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
            for &local in chapter_notes.keys() {
                let g = if !notes.contains_key(&local) {
                    local
                } else {
                    while notes.contains_key(&note_next_free) {
                        note_next_free += 1;
                    }
                    let g = note_next_free;
                    note_next_free += 1;
                    g
                };
                if note_next_free <= g {
                    note_next_free = g + 1;
                }
                map.insert(local, g);
            }
            for (local, text) in chapter_notes {
                let g = *map.get(&local).unwrap_or(&local);
                notes.entry(g).or_insert(text);
            }
            renumber_note_markers(&chapter_md, &|n| *map.get(&n).unwrap_or(&n))
        };
        if chapter_md.trim().is_empty() {
            continue;
        }
        if markdown.len().saturating_add(chapter_md.len()) > limits.max_markdown_bytes {
            bail!(
                "EPUB 整书 Markdown 超上限（>{max} 字节），拒绝继续拼接",
                max = limits.max_markdown_bytes
            );
        }
        markdown.push_str(&chapter_md);
        markdown.push('\n');
    }

    Ok(EpubDocument {
        title,
        author,
        markdown,
        chapter_count: spine_hrefs.len(),
        images,
        notes,
    })
}

/// 由图片字节的魔数（签名）推断 gpui 图片格式，不信任扩展名。
/// 常见 EPUB 会出现「扩展名 .jpeg 但实为 PNG」的脏数据。
fn image_format_for_bytes(data: &[u8]) -> Option<ImageFormat> {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(ImageFormat::Png)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if data.starts_with(b"GIF8") {
        Some(ImageFormat::Gif)
    } else if data.starts_with(b"RIFF")
        && data.get(8..12) == Some(b"WEBP")
    {
        Some(ImageFormat::Webp)
    } else if data.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else if data.starts_with(b"<svg")
        || data.starts_with(b"<?xml")
        || data
            .get(..128)
            .is_some_and(|s| String::from_utf8_lossy(s).contains("<svg"))
    {
        Some(ImageFormat::Svg)
    } else if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        Some(ImageFormat::Tiff)
    } else if data.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        Some(ImageFormat::Ico)
    } else {
        None
    }
}

/// ImageFormat → 小写扩展名（用于虚拟 src 命名）。
fn format_ext(f: ImageFormat) -> String {
    match f {
        ImageFormat::Png => "png".into(),
        ImageFormat::Jpeg => "jpeg".into(),
        ImageFormat::Webp => "webp".into(),
        ImageFormat::Gif => "gif".into(),
        ImageFormat::Svg => "svg".into(),
        ImageFormat::Bmp => "bmp".into(),
        ImageFormat::Tiff => "tiff".into(),
        ImageFormat::Ico => "ico".into(),
        ImageFormat::Pnm => "pnm".into(),
    }
}

/// 从 zip 读取单个条目为 UTF-8 字符串（带解压上限，防 zip 炸弹）。
///
/// 三防（K124：构造期内分配必须与文件界有独立硬上界）：
/// 1. **读前声明预检**：`ZipFile::size()`（未压缩大小）超限 → 零分配快速 Err；
/// 2. **读中 `take(max+1)` 限长**：把解压峰值钳到 ~max+1，即使声明小实大（压缩炸弹）
///    也最多物化 max+1 字节即被打断——只读后复核会先全量物化几百 MiB 才 Err；
/// 3. **读后实际长度复核**：超过 max 即 Err（超 take 哨兵说明声明与实解压不符）。
fn read_zip_entry<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
    max_bytes: usize,
) -> Result<String> {
    let file = archive
        .by_name(name)
        .with_context(|| format!("zip 中不存在 {name}"))?;
    if file.size() > max_bytes as u64 {
        bail!(
            "zip 条目 {name} 声明大小 {declared} 超上限 {max}",
            declared = file.size(),
            max = max_bytes
        );
    }
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        bail!(
            "zip 条目 {name} 解压后大小 {actual} 超上限 {max}",
            actual = buf.len(),
            max = max_bytes
        );
    }
    // 去除 UTF-8 BOM
    let bytes = buf.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&buf);
    let text = String::from_utf8_lossy(bytes);
    Ok(text.into_owned())
}

/// 从 container.xml 里解析 OPF 路径（rootfile full-path 属性）。
fn find_opf_path(container_xml: &str) -> Result<String> {
    let doc = parse_xml(container_xml).context("解析 container.xml 失败")?;
    for node in doc.descendants() {
        if node.has_tag_name("rootfile")
            && let Some(full) = node.attribute("full-path")
            && !full.trim().is_empty()
        {
            return Ok(full.trim().to_string());
        }
    }
    bail!("container.xml 里找不到 rootfile/full-path")
}

/// 解析 OPF：返回（标题, 作者, spine 章节 href 列表）。
///
/// spine 里每个 itemref 的 idref 指向 manifest 的 id；通过 manifest 映射到 href。
/// OPF 英寸 XML 命名空间无关紧要，按 tag 名（local name）匹配即可。
fn parse_opf(opf_xml: &str, opf_path: &str) -> Result<(String, String, Vec<String>)> {
    let doc = parse_xml(opf_xml).context("解析 OPF 失败")?;

    // 元数据
    let mut title = String::new();
    let mut author = String::new();
    for node in doc.descendants() {
        match node.tag_name().name() {
            "title" if title.is_empty() => {
                title = node_text(&node);
            }
            "creator" if author.is_empty() => {
                author = node_text(&node);
            }
            _ => {}
        }
    }

    // manifest：id → href
    let mut manifest: std::collections::HashMap<String, String> = Default::default();
    for node in doc.descendants() {
        if node.has_tag_name("item")
            && let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href"))
        {
            manifest.insert(id.to_string(), href.to_string());
        }
    }

    // spine：itemref idref 顺序 = 阅读顺序
    let mut spine_hrefs: Vec<String> = Vec::new();
    for node in doc.descendants() {
        if node.has_tag_name("itemref")
            && let Some(idref) = node.attribute("idref")
            && let Some(href) = manifest.get(idref)
        {
            // 过滤掉 ncx/封面等非 xhtml 项，只保留章节
            if href.ends_with(".html") || href.ends_with(".xhtml") || href.ends_with(".htm") {
                spine_hrefs.push(href.clone());
            }
        }
    }

    if spine_hrefs.is_empty() {
        bail!("OPF spine 不含任何章节：{opf_path}");
    }

    Ok((title, author, spine_hrefs))
}

/// OPF 所在目录（zip 内路径，用于拼接章节相对路径）。
fn parent_zip_dir(opf_path: &str) -> String {
    match opf_path.rfind('/') {
        Some(i) => opf_path[..i].to_string(),
        None => String::new(),
    }
}

/// 把 zip 内相对路径拼到 OPF 目录下（处理 `../`）。
pub(crate) fn join_zip_path(base_dir: &str, href: &str) -> String {
    if base_dir.is_empty() {
        return href.to_string();
    }
    // 简单合并，处理 ../
    let mut parts: Vec<&str> = base_dir.split('/').collect();
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

