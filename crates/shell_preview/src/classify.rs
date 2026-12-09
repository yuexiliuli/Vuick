//! 文件分类（模块级单一真值）。
//! `classify` 把「扩展名 → 类型」与「语言 id / 状态栏 label」三张手写表合为一处；
//! `is_*` 判定与 `language_id` / `language_label` 全部改调它。纯函数，无宿主依赖。

use std::path::Path;

/// 文件类型分类。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathKind {
    Markdown,
    Epub,
    Pdf,
    Image,
    Video,
    /// 代码 / 语言文件（语法高亮 id + 状态栏 label 内联，见 [`PathKind::language_id`]）。
    Code { language_id: &'static str, language_label: &'static str },
    /// 纯文本（`.txt`）。
    Text,
    /// 未知扩展名。
    Other,
}

impl PathKind {
    /// 语法高亮语言 id（未知扩展名回退 "text"）。
    pub fn language_id(self) -> &'static str {
        match self {
            PathKind::Markdown => "markdown",
            PathKind::Code { language_id, .. } => language_id,
            _ => "text",
        }
    }

    /// 状态栏语言标签（未知扩展名回退 "文本"）。
    pub fn language_label(self) -> &'static str {
        match self {
            PathKind::Markdown => "Markdown",
            PathKind::Epub => "EPUB",
            PathKind::Pdf => "PDF",
            PathKind::Image => "图片",
            PathKind::Code { language_label, .. } => language_label,
            PathKind::Text => "纯文本",
            _ => "文本",
        }
    }
}

/// 按扩展名分类文件（大小写不敏感）。图片/视频检测委托各自查看器白名单
/// （`image_viewer::IMAGE_EXTENSIONS` / `video::VIDEO_EXTENSIONS`，那里仍是是否存在
/// 该媒体的唯一来源；本表只依据结果给 [`PathKind`] 与 label）。
///
/// `.ts` 与 `.tsx` 一律归 [`PathKind::Code`]（TypeScript）——扩展名语义「有 TypeScript
/// 源码即代码」；真实 MPEG-TS 视频（`.ts` 重名）由**打开决策层**（`video::is_open_video_path`
/// 内容嗅探，见 [`is_video_path`]）按文件头 override 为视频，本纯函数不做文件 IO。
pub fn classify(p: &Path) -> PathKind {
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => PathKind::Markdown,
        "epub" => PathKind::Epub,
        "pdf" => PathKind::Pdf,
        "txt" => PathKind::Text,
        _ if image_viewer::is_image_extension(p) => PathKind::Image,
        "ts" | "tsx" => PathKind::Code { language_id: "typescript", language_label: "JavaScript" },
        #[cfg(feature = "video")]
        _ if video::is_video_extension(p) => PathKind::Video,
        "rs" => PathKind::Code { language_id: "rust", language_label: "Rust" },
        "toml" => PathKind::Code { language_id: "toml", language_label: "TOML" },
        "json" => PathKind::Code { language_id: "json", language_label: "JSON" },
        "py" => PathKind::Code { language_id: "python", language_label: "Python" },
        "js" | "jsx" => PathKind::Code { language_id: "javascript", language_label: "JavaScript" },
        "html" | "htm" => PathKind::Code { language_id: "html", language_label: "HTML" },
        "css" | "scss" => PathKind::Code { language_id: "css", language_label: "CSS" },
        "c" | "h" => PathKind::Code { language_id: "c", language_label: "C" },
        "cpp" | "cc" | "hpp" => PathKind::Code { language_id: "cpp", language_label: "C++" },
        "go" => PathKind::Code { language_id: "go", language_label: "Go" },
        "java" => PathKind::Code { language_id: "java", language_label: "Java" },
        "sh" | "bash" => PathKind::Code { language_id: "bash", language_label: "Shell" },
        "yaml" | "yml" => PathKind::Code { language_id: "yaml", language_label: "YAML" },
        "xml" => PathKind::Code { language_id: "text", language_label: "XML" },
        "sql" => PathKind::Code { language_id: "sql", language_label: "SQL" },
        _ => PathKind::Other,
    }
}

/// 是否 Markdown 文件（编辑区/预览默认换行的依据）。
pub fn is_markdown_path(p: &Path) -> bool {
    classify(p) == PathKind::Markdown
}

/// 是否 EPUB 文件（按扩展名识别；EPUB 预览走 WyEditor 只读宿主的依据）。
pub fn is_epub_path(p: &Path) -> bool {
    classify(p) == PathKind::Epub
}

/// 是否 PDF 文件（按扩展名识别）。
pub fn is_pdf_path(p: &Path) -> bool {
    classify(p) == PathKind::Pdf
}

/// 是否图片文件（按扩展名识别；清单见 [`image_viewer::IMAGE_EXTENSIONS`]）。
pub fn is_image_path(p: &Path) -> bool {
    classify(p) == PathKind::Image
}

/// 是否视频文件（打开语义，内容感知）：`.ts` 按扩展名归 [`PathKind::Code`]，真实
/// MPEG-TS 视频由 `video::is_open_video_path` 内容嗅探判定（与 `shell_media` 的
/// `is_media_path` 共用同一决策，保证重定向/就地两入口一致）；其余视频扩展名仍按
/// 扩展名白名单判定（清单见 [`video::VIDEO_EXTENSIONS`]）。
#[cfg(feature = "video")]
pub fn is_video_path(p: &Path) -> bool {
    video::is_open_video_path(p)
}

/// 按扩展名推断 gpui-component 语法高亮的语言名（未知扩展名回退 "text"）。
pub fn language_id(p: &Path) -> &'static str {
    classify(p).language_id()
}

/// 选项卡是否 Markdown 文件（编辑区/预览默认换行的依据；读模型路径）。
pub fn is_markdown_tab(m: &shell_core::AppModel, idx: usize) -> bool {
    m.tabs
        .get(idx)
        .and_then(|t| t.payload.file_path.as_ref())
        .map(|p| is_markdown_path(p))
        .unwrap_or(false)
}

/// 选项卡是否 EPUB 文件（按扩展名识别；EPUB 预览走 WyEditor 只读宿主的依据）。
pub fn is_epub_tab(m: &shell_core::AppModel, idx: usize) -> bool {
    m.tabs
        .get(idx)
        .and_then(|t| t.payload.file_path.as_ref())
        .map(|p| is_epub_path(p))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.ts` 归 Code{typescript}（大小写不敏感，含 `.d.ts`；`.tsx` 不变；
    /// 其余视频扩展名仍 Video——`classify` 保持纯扩展名语义）。
    #[test]
    fn classify_ts_is_code_typescript() {
        let ts = PathKind::Code { language_id: "typescript", language_label: "JavaScript" };
        assert_eq!(classify(Path::new("a.ts")), ts);
        assert_eq!(classify(Path::new("a.TS")), ts, "大小写不敏感");
        assert_eq!(classify(Path::new("a.d.ts")), ts, ".d.ts 的 extension() 为 ts");
        assert_eq!(classify(Path::new("a.tsx")), ts, ".tsx 不变");
        #[cfg(feature = "video")]
        assert_eq!(classify(Path::new("a.mp4")), PathKind::Video, "其余视频扩展名仍 Video");
    }

    /// 打开语义的内容感知：TypeScript 源码 `.ts` 非视频；真实 MPEG-TS 是视频。
    #[cfg(feature = "video")]
    #[test]
    fn is_video_path_ts_content_aware() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let code = base.join("ts代码.ts");
        let video = base.join("ts视频.ts");
        if !code.exists() || !video.exists() {
            eprintln!("SKIP: missing target/ts代码.ts / ts视频.ts");
            return;
        }
        assert!(!is_video_path(&code), "TypeScript 源码 .ts 非视频");
        assert!(is_video_path(&video), "真实 MPEG-TS .ts 为视频");
        assert!(is_video_path(Path::new("x.mp4")));
        assert!(!is_video_path(Path::new("x.tsx")), ".tsx 非视频");
    }
}
