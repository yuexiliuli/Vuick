use config::limits::{
    EPUB_MAX_CHAPTER_BYTES, EPUB_MAX_CHAPTER_COUNT, EPUB_MAX_IMAGE_BYTES, EPUB_MAX_IMAGE_COUNT,
    EPUB_MAX_IMAGE_TOTAL_BYTES, EPUB_MAX_MARKDOWN_BYTES,
};

/// XML 解析的节点数硬上界（P0-B2）：roxmltree 默认 u32::MAX，恶意放大 XML
/// 可把 16MiB 章节放大成数百 MiB 节点树；1M 节点对正常 EPUB 章节绰绰有余。
pub(crate) const MAX_XML_NODES: u32 = 1_000_000;

/// zip **条目总数**硬上界（P0 三件套末条）：`ZipArchive::new` 会**全量物化整份
/// 中央目录**，恶意 EPUB 可塞海量条目撑大分配；正常书籍条目数（容器 + OPF +
/// HTML 章节 + 图片 + 杂项）通常数百内，65536 已是经典 zip 工具单档硬上限
/// （ZIP64 之前的 0xFFFF 条目 / 单卷），对齐该经典上限做安全余量。
pub(crate) const EPUB_MAX_ZIP_ENTRIES: usize = 65_536;

/// 递归遍历 XHTML 树的显式深度上限（P0-B2）：正文 `walk_body` 与文本提取
/// `node_text_epub`/`walk_text_lines` 两个遍历族各自独立封顶，防恶意深层嵌套
/// 撑爆调用栈 / 无界展开。正常排版嵌套 <50 层，256 绰绰有余；合法书籍输出
/// 在限内保持逐字节一致（超限子树截断、不产出）。
pub(crate) const MAX_TREE_DEPTH: usize = 256;

/// EPUB 解析的安全硬上限（依赖注入式，可测）：压缩炸弹 / 图片数 / 总量 DoS 护栏。
/// 生产用 [`EpubLimits::default`]（对齐 `config::limits` 常量）；测试注入小值，
/// 用 KB 级内存造微型恶意 epub 验证各闸（K124：构造期内所有分配都有独立硬上界）。
#[derive(Clone, Copy, Debug)]
pub struct EpubLimits {
    /// 单 zip 条目解压输出上限（容器/OPF/章节/图片共用）。
    pub max_entry_bytes: usize,
    /// 单张图片解压字节上限。
    pub max_image_bytes: usize,
    /// 全书记住的最大图片张数。
    pub max_image_count: usize,
    /// 全部图片常驻内存总字节上限。
    pub max_image_total_bytes: usize,
    /// 整书拼接 Markdown 总字节上限。
    pub max_markdown_bytes: usize,
    /// spine 章节数上限。
    pub max_chapter_count: usize,
}

impl Default for EpubLimits {
    fn default() -> Self {
        Self {
            max_entry_bytes: EPUB_MAX_CHAPTER_BYTES,
            max_image_bytes: EPUB_MAX_IMAGE_BYTES,
            max_image_count: EPUB_MAX_IMAGE_COUNT,
            max_image_total_bytes: EPUB_MAX_IMAGE_TOTAL_BYTES,
            max_markdown_bytes: EPUB_MAX_MARKDOWN_BYTES,
            max_chapter_count: EPUB_MAX_CHAPTER_COUNT,
        }
    }
}

