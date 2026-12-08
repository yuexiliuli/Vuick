    use super::*;
    use crate::content::{strip_doctype, xhtml_to_markdown};
    use crate::limits::MAX_TREE_DEPTH;
    use crate::parse::{join_zip_path, parse_epub_reader_limited};
    use crate::xml::max_xml_element_depth;
    use config::markdown::EPUB_IMG_SCHEME;

    fn test_epub_path() -> std::path::PathBuf {
        // P4：本 crate 位于 crates/epub，py 夹具在工作区根 target/测试epub.epub（上溯两级，
        // 不入库、手动装配）。
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/测试epub.epub")
    }

    #[test]
    fn parses_epub_title_and_author() {
        let doc = parse_epub_file(&test_epub_path()).expect("解析 测试epub.epub 应成功");
        assert_eq!(doc.title, "共产党宣言");
        assert!(doc.author.contains("马克思"));
    }

    #[test]
    fn extracts_chapters_in_spine_order() {
        let doc = parse_epub_file(&test_epub_path()).expect("解析 测试epub.epub 应成功");
        assert!(
            doc.chapter_count >= 5,
            "应有多个章节，实际={}",
            doc.chapter_count
        );
        assert!(!doc.markdown.is_empty());
        // 应包含著名开头标题之一（1888年英文版序言 或 第一章 资产者和无产者）
        let any = ["1888年英文版序言", "资产者和无产者"]
            .iter()
            .any(|kw| doc.markdown.contains(kw));
        assert!(any, "正文应包含书名/章标题之一");
    }

    #[test]
    fn extracts_epub_images_to_memory() {
        let doc = parse_epub_file(&test_epub_path()).expect("解析 测试epub.epub 应成功");
        // 测试epub.epub 有 6 张图；正文里以 `![...](epubimg://...)` 虚拟 src 引用
        let img_marks: Vec<&str> = doc
            .markdown
            .lines()
            .filter(|l| l.starts_with("!["))
            .collect();
        assert_eq!(
            img_marks.len(),
            6,
            "应提取 6 张图片（含 SVG 封面），实际段落:\n{}",
            doc.markdown
        );
        let mut found = 0usize;
        for line in &img_marks {
            // 形如 ![alt]( epubimg://... )
            if let (Some(start), Some(end)) = (line.find("]("), line.rfind(')')) {
                let vsrc = &line[start + 2..end];
                assert!(
                    vsrc.starts_with(EPUB_IMG_SCHEME),
                    "图片应为不落盘的内存虚拟 src：{vsrc}"
                );
                // 注册表里有该 src 且带字节
                let img = doc
                    .images
                    .get(vsrc)
                    .unwrap_or_else(|| panic!("内存图片表应含 {vsrc}"));
                assert!(!img.bytes.is_empty(), "内存图片字节不应为空");
                found += 1;
            }
        }
        assert_eq!(found, 6, "应命中 6 张图片，实际={found}");
        // 00001.jpeg 实为 PNG：按真实签名应为 Png，而不是 Jpeg（扩展名误导的脏数据）
        let png_bad_ext = doc
            .images
            .values()
            .filter(|img| img.format == gpui::ImageFormat::Png)
            .count();
        assert!(
            png_bad_ext >= 1,
            "应检出 1 张「扩展名 .jpeg 但实为 PNG」的图片（00001）"
        );
    }

    #[test]
    fn xhtml_to_markdown_preserves_heading_and_paragraph() {
        let html = "<html><body><h1>第一章</h1><p>正文内容。</p><blockquote><p>引述。</p></blockquote></body></html>";
        let no_img: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        let md = xhtml_to_markdown(html, &mut |_s, _a| no_img.clone(), &mut notes);
        assert!(md.contains("# 第一章"));
        assert!(md.contains("正文内容。"));
        assert!(md.contains("> 引述。"));
    }

    #[test]
    fn xhtml_signature_and_float_emit_align_directives() {
        // `p.signature` → 右对齐指令；`div.float-r` 内 p.text → 右对齐；`div.float-l` → 左对齐。
        let html = "<html><body>\
<p class=\"text\">普通正文段。</p>\
<p class=\"signature\">卡尔·马克思<br/>1872年6月24日于伦敦</p>\
<div class=\"float-r\"><p class=\"text\">原文是德文</p></div>\
<div class=\"float-l\"><p class=\"text\">卡·马克思写于1872年</p></div>\
</body></html>";
        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        let md = xhtml_to_markdown(html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(
            md.contains("%%ALIGN:RIGHT%%卡尔·马克思"),
            "签名应带右对齐指令：{md}"
        );
        // `<br>` 应把签名拆成两行，且每行都带右对齐指令（日期单独成行）。
        assert!(
            md.contains("%%ALIGN:RIGHT%%卡尔·马克思\n%%ALIGN:RIGHT%%1872年6月24日于伦敦"),
            "签名 `<br>` 应拆行且两行都右对齐：{md:?}"
        );
        assert!(
            !md.contains("卡尔·马克思1872年6月24日于伦敦"),
            "日期不得与姓名挤在一行: {md:?}"
        );
        assert!(
            md.contains("%%ALIGN:RIGHT%%原文是德文"),
            "float-r 应带右对齐指令：{md}"
        );
        assert!(
            md.contains("%%ALIGN:LEFT%%卡·马克思写于1872年"),
            "float-l 应带左对齐指令：{md}"
        );
        assert!(
            !md.contains("%%ALIGN:%普通正文段"),
            "普通正文不应带对齐指令：{md}"
        );
        assert!(
            md.contains("\u{3000}\u{3000}普通正文段。"),
            "正文（class=text）应首行缩进 2 全角空格：{md:?}"
        );
    }

    #[test]
    fn xhtml_footnote_markers_and_definitions() {
        // 正文标记 `[^1]`；注释章 p.note 定义进 notes 表且正文照常渲染。
        let html = "<html><body>\
<p class=\"text\">共产主义者同盟<a id=\"note2\" href=\"part0018.html#footnote2\" class=\"calibre2\"><sup class=\"suptext1\">[2]</sup></a>成立于1847年。</p>\
<p class=\"note\"><a id=\"footnote2\" href=\"part0002.html#note2\">[2]</a> 共产主义者同盟是历史上第一个无产阶级政党。</p>\
</body></html>";
        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        let md = xhtml_to_markdown(html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(md.contains("[^2]"), "正文脚注应转成 [^2] 标记：{md}");
        assert_eq!(
            notes.get(&2).map(|s| s.as_str()),
            Some("共产主义者同盟是历史上第一个无产阶级政党。"),
            "注释表应有第 2 条：{notes:?}"
        );
        // 注释章定义标记应改写为 `[!2]`（renderer 识别为定义、可逆跳），正文照常渲染。
        assert!(
            md.contains("[!2]") && md.contains("共产主义者同盟是历史上第一个无产阶级政党。"),
            "注释定义标记应为 [!2] 且正文照常渲染：{md}"
        );
    }

    #[test]
    fn xhtml_img_becomes_markdown_image() {
        let html = "<html><body><p>前文</p><img src=\"images/p1.jpeg\" alt=\"插图一\"/><p>后文</p></body></html>";
        let md = {
            let mut on_img = |src: &str, alt: &str| {
                assert_eq!(src, "images/p1.jpeg");
                assert_eq!(alt, "插图一");
                Some("/tmp/x/p1.jpeg".to_string())
            };
            let mut notes = std::collections::BTreeMap::new();
            xhtml_to_markdown(html, &mut on_img, &mut notes)
        };
        assert!(
            md.contains("![插图一](/tmp/x/p1.jpeg)"),
            "图片应转成 markdown 图片，实际={md:?}"
        );
    }

    #[test]
    fn xhtml_img_without_resolver_falls_back() {
        let html = "<html><body><img src=\"x.png\" alt=\"图A\"/></body></html>";
        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        let md = xhtml_to_markdown(html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(
            md.contains("[图片：图A]"),
            "无解析结果应输出占位，实际={md:?}"
        );
    }

    #[test]
    fn svg_image_becomes_markdown_image() {
        // 封面常用 `<svg><image xlink:href=...></svg>` 形式
        let html = "<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"><body><svg><image xlink:href=\"images/cover.jpeg\"/></svg></body></html>";
        let md = {
            let mut on_img = |src: &str, _alt: &str| {
                assert_eq!(src, "images/cover.jpeg");
                Some("epubimg://1.jpeg".to_string())
            };
            let mut notes = std::collections::BTreeMap::new();
            xhtml_to_markdown(html, &mut on_img, &mut notes)
        };
        assert!(
            md.contains("![图片](epubimg://1.jpeg)"),
            "SVG image 应转成 markdown 图片，实际={md:?}"
        );
    }

    #[test]
    fn join_zip_path_resolves_parent() {
        assert_eq!(
            join_zip_path("OEBPS", "text/ch1.xhtml"),
            "OEBPS/text/ch1.xhtml"
        );
        assert_eq!(
            join_zip_path("OEBPS", "../META-INF/container.xml"),
            "META-INF/container.xml"
        );
        assert_eq!(join_zip_path("", "text/ch1.xhtml"), "text/ch1.xhtml");
    }

    #[test]
    fn xhtml_with_doctype_still_extracts_text() {
        // 回归：真实 EPUB 的 XHTML 几乎都带 `<!DOCTYPE …>`（XHTML 1.1 DTD），roxmltree
        // 不支持 DTD 会整章解析失败（"XML with DTD detected"）→ 每章空 → 整书空文档
        // （打开一片黑、看不到文字）。剥离 DOCTYPE 后应照常提取标题/段落。
        let html = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\"\n  \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><h1>第一章</h1><p class=\"text\">正文内容。</p></body></html>";
        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        let md = xhtml_to_markdown(html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(
            md.contains("# 第一章"),
            "带 DOCTYPE 的 XHTML 应提取标题：{md:?}"
        );
        assert!(
            md.contains("正文内容。"),
            "带 DOCTYPE 的 XHTML 应提取段落：{md:?}"
        );
    }

    #[test]
    fn strip_doctype_removes_internal_subset() {
        // DOCTYPE 带内部子集 `[ … ]`（内含 `>`）不应提前截断；声明整体移除、正文保留。
        let html = "<!DOCTYPE html [ <!ENTITY x \"y\"> ]><html><body><p>正文</p></body></html>";
        let s = strip_doctype(html);
        assert!(!s.contains("<!DOCTYPE"), "DOCTYPE 应整体移除：{s:?}");
        assert!(s.starts_with("<html>"), "内部子集后的 <html> 应保留：{s:?}");
        assert!(s.contains("正文"), "声明前后的内容都应保留：{s:?}");
    }

    #[test]
    fn deep_nested_html_does_not_overflow_stack() {
        // 复现 P0：walk_body 递归遍历（lib.rs:423+）无深度上限 → 几万层嵌套 `<div>`
        // 撑爆测试线程栈（栈溢出 → 进程 abort / 0xC00000FD）。章节大小仅 ~6×N 字节，
        // 就在 16MiB 章节上限内，恶意章节可轻松触发。
        //
        // ⚠️ 修复前本测试会让测试二进制**栈溢出 abort**（整进程退出、同文件其它测试
        // 一并中止）——这是修复前真实崩溃的证据，接受；修复后遍历应在有界深度下
        // 优雅截断（不崩、不把深层子树全量展开），本测试恢复为普通 PASS。
        let n = 20000usize;
        let mut html = String::with_capacity(6 * n + 16);
        html.push_str("<html><body>");
        for _ in 0..n {
            html.push_str("<div>");
        }
        html.push('x');
        for _ in 0..n {
            html.push_str("</div>");
        }
        html.push_str("</body></html>");

        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        // 固定入口：章节文本提取（章节 XHTML → Markdown）。
        let md = xhtml_to_markdown(&html, &mut |_s, _a| no.clone(), &mut notes);
        // 断言 1：应能正常返回（栈溢出即 abort，走不到这里——红测证据）。
        // 断言 2：输出有界，不得把深层子树全量展开。
        assert!(
            md.len() < html.len(),
            "深层嵌套输出应有界：md={}B html={}B",
            md.len(),
            html.len()
        );
        assert!(
            md.len() < 1024,
            "深层嵌套正文只含一个字符，输出应远小于 1KiB：{}B",
            md.len()
        );
    }

    #[test]
    fn deep_nested_spans_in_paragraph_does_not_overflow_stack() {
        // 复现 P0 第二条递归面：`<p>` 内的深嵌套 `<span>` → emit_paragraph →
        // node_text_epub（lib.rs:690+）对子元素递归无深度上限，同样把测试线程栈
        // 打爆 → abort（0xC00000FD）。修复前即红；修复后应在有界深度下优雅截断。
        let n = 20000usize;
        let mut html = String::with_capacity(6 * n + 20);
        html.push_str("<html><body><p>");
        for _ in 0..n {
            html.push_str("<span>");
        }
        html.push('x');
        for _ in 0..n {
            html.push_str("</span>");
        }
        html.push_str("</p></body></html>");

        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        // 同上：栈溢出即 abort（红测证据）；能走到这里说明没有炸栈。
        let md = xhtml_to_markdown(&html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(
            md.len() < html.len() && md.len() < 1024,
            "段落深嵌套输出应有界：md={}B html={}B",
            md.len(),
            html.len()
        );
    }

    #[test]
    fn deep_nested_unicode_name_does_not_overflow_stack() {
        // 复现评审 BLOCK（K173）：`max_xml_element_depth` 的名字起始判据
        // `is_xml_name_start` 只认 ASCII 字母/`_`/`:`，而非 ASCII 起始字节
        // （如 `α`=U+03B1 首字节 0xCE）不进谓词 → 落入裸 `<` 分支只跳 1 字节 →
        // 深树**零计数放行** → 绕过深度预扫描后 roxmltree 自身递归解析
        // 300+ 层 Unicode 名嵌套即 0xC00000FD 栈溢出。
        //
        // ⚠️ 修复前本测试会让测试二进制**栈溢出 abort**（整进程退出、同文件
        // 其它测试一并中止）——这是修复前真实崩溃的证据，接受；修复后深度
        // 预扫描在解析前拒掉（bail），走不到 roxmltree，输出为空。
        let n = 2000usize;
        let mut html = String::with_capacity(5 * n + 20);
        html.push_str("<html><body>");
        for _ in 0..n {
            html.push_str("<α>");
        }
        html.push('x');
        for _ in 0..n {
            html.push_str("</α>");
        }
        html.push_str("</body></html>");

        let no: Option<String> = None;
        let mut notes = std::collections::BTreeMap::new();
        // 防御路径必须触发：深度预扫描得看见 Unicode 名嵌套（修复前这里只数到
        // html/body 两层 → 断言失败即红，且不依赖运行环境的线程栈大小）。
        assert!(
            max_xml_element_depth(&html) > MAX_TREE_DEPTH,
            "深度预扫描应识别 Unicode 元素名嵌套：depth={}",
            max_xml_element_depth(&html)
        );
        // 栈溢出即 abort（红测证据）；能走到这里说明 pre-scan 已拒掉了深树。
        let md = xhtml_to_markdown(&html, &mut |_s, _a| no.clone(), &mut notes);
        assert!(
            md.len() < html.len() && md.len() < 1024,
            "Unicode 名深嵌套输出应有界：md={}B html={}B",
            md.len(),
            html.len()
        );
    }

    // ===== 解析安全上限（注入式小值，KB 级内存下验证各 DoS 闸）=====
    mod limits {
        use super::*;
        use std::io::{Seek, Write};
        use zip::write::SimpleFileOptions;

        /// 造一个最小合法 EPUB（container.xml + content.opf + 章节 + 可选图片），
        /// 返回可 Seek 的内存 zip 字节。`chapter` 为章节 XHTML 正文；
        /// `images` 为 `(zip 内路径, 字节)` 列表，正文引用它们（每张 `<img src=...>`）。
        fn make_epub(
            chapter: &str,
            images: &[(&str, &[u8])],
        ) -> std::io::Cursor<Vec<u8>> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                let add = |w: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8]| {
                    w.start_file(name, opts).unwrap();
                    w.write_all(data).unwrap();
                };
                add(
                    &mut w,
                    "META-INF/container.xml",
                    br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
                );
                let mut manifest = String::from(
                    r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">测试书</dc:title></metadata>
  <manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>"#,
                );
                for (i, (img_path, _)) in images.iter().enumerate() {
                    manifest.push_str(&format!(
                        r#"<item id="img{i}" href="{img_path}" media-type="image/png"/>"#
                    ));
                }
                manifest.push_str("</manifest><spine><itemref idref=\"ch1\"/></spine></package>");
                add(&mut w, "OEBPS/content.opf", manifest.as_bytes());
                add(&mut w, "OEBPS/ch1.xhtml", chapter.as_bytes());
                for (img_path, data) in images {
                    add(&mut w, &format!("OEBPS/{img_path}"), data);
                }
                w.finish().unwrap();
            }
            buf.set_position(0);
            buf
        }

        /// 与 [`make_epub`] 同构造、但章节用 **Deflated 压缩**（高重复字节 → 压缩后极小）：
        /// 配合 [`patch_zip_uncompressed_size`] 造「声明小实大」zip bomb 测试夹具。
        fn make_epub_deflated(
            chapter: &str,
            images: &[(&str, &[u8])],
        ) -> std::io::Cursor<Vec<u8>> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts = SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                let add = |w: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8]| {
                    w.start_file(name, opts).unwrap();
                    w.write_all(data).unwrap();
                };
                add(
                    &mut w,
                    "META-INF/container.xml",
                    br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
                );
                let mut manifest = String::from(
                    r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">测试书</dc:title></metadata>
  <manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>"#,
                );
                for (i, (img_path, _)) in images.iter().enumerate() {
                    manifest.push_str(&format!(
                        r#"<item id="img{i}" href="{img_path}" media-type="image/png"/>"#
                    ));
                }
                manifest.push_str("</manifest><spine><itemref idref=\"ch1\"/></spine></package>");
                add(&mut w, "OEBPS/content.opf", manifest.as_bytes());
                add(&mut w, "OEBPS/ch1.xhtml", chapter.as_bytes());
                for (img_path, data) in images {
                    add(&mut w, &format!("OEBPS/{img_path}"), data);
                }
                w.finish().unwrap();
            }
            buf.set_position(0);
            buf
        }

        /// 二进制把 zip 里某条目的 `uncompressed_size`（本地头 + 中央目录两处 4 字节）
        /// 改成 `fake`——制造「声明小、实解压大」的压缩炸弹条目。zip 格式：
        /// - 本地文件头：sig(4)+ver(2)+flag(2)+method(2)+time(2)+date(2)+crc(4)+
        ///   compressed(4)+**uncompressed(4，偏移 18..22)**+name_len(2)+extra_len(2)+name
        /// - 中央目录头：sig(4)+made(2)+ver(2)+flag(2)+method(2)+time(2)+date(2)+crc(4)+
        ///   compressed(4)+**uncompressed(4，偏移 24..28)**+name_len(2)+extra_len(2)+comment_len(2)
        fn patch_zip_uncompressed_size(zip: &mut [u8], name: &str, fake: u32) {
            let fake_le = fake.to_le_bytes();
            // 本地文件头（PK\x03\x04）：uncompressed 在偏移 18。
            let mut i = 0usize;
            while i + 30 <= zip.len() {
                if zip[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
                    let name_len =
                        u16::from_le_bytes([zip[i + 26], zip[i + 27]]) as usize;
                    let extra_len =
                        u16::from_le_bytes([zip[i + 28], zip[i + 29]]) as usize;
                    if i + 30 + name_len <= zip.len()
                        && &zip[i + 30..i + 30 + name_len] == name.as_bytes()
                    {
                        zip[i + 18..i + 22].copy_from_slice(&fake_le);
                    }
                    i += 30 + name_len + extra_len;
                } else {
                    i += 1;
                }
            }
            // 中央目录头（PK\x01\x02）：uncompressed 在偏移 24。
            let mut i = 0usize;
            while i + 46 <= zip.len() {
                if zip[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] {
                    let name_len =
                        u16::from_le_bytes([zip[i + 28], zip[i + 29]]) as usize;
                    let extra_len =
                        u16::from_le_bytes([zip[i + 30], zip[i + 31]]) as usize;
                    let comment_len =
                        u16::from_le_bytes([zip[i + 32], zip[i + 33]]) as usize;
                    if i + 46 + name_len <= zip.len()
                        && &zip[i + 46..i + 46 + name_len] == name.as_bytes()
                    {
                        zip[i + 24..i + 28].copy_from_slice(&fake_le);
                    }
                    i += 46 + name_len + extra_len + comment_len;
                } else {
                    i += 1;
                }
            }
        }

        /// 章节声明大小 5B、实际内容 700B（压缩炸弹特征：声明小实大）。
        /// `read_zip_entry` 的「读中 take 限长」必须把解压峰值钳到 ~max+1 快速 Err，
        /// 而非先物化 700B 再复核（此处 max=20，700B 超 take 哨兵）。
        ///
        /// ⚠️ 真炸弹用 `Deflated` 高压缩比写 700B 高重复字节，再手工把中央目录 +
        /// 本地头的 `uncompressed_size` patch 成 5——这样 `file.size()`（声明）过预检、
        /// 解压实得 700B 才触 take 哨兵。旧实现误用 `Stored`（声明==实际 30B）导致
        /// 只走声明预检、从未命中 take/读后复核路径（K153 假绿，评审 NIT#1）。
        #[test]
        fn entry_declared_small_actual_large_peaks_bounded() {
            // Deflated 压缩大章节（"A"×700 高重复 → 压缩后 ~15B），patch 声明为 5。
            let chapter = "A".repeat(700);
            let mut zip = make_epub_deflated(&chapter, &[]).into_inner();
            // 声明小（5）≠ 实际 700，且小于 max=100。
            patch_zip_uncompressed_size(&mut zip, "OEBPS/ch1.xhtml", 5);
            let mut limits = EpubLimits::default();
            limits.max_entry_bytes = 100; // 声明(5) ≤ 100 过预检；实解压 700 > 100 触发 take
            let res = parse_epub_reader_limited(std::io::Cursor::new(zip.clone()), limits);
            assert!(
                res.is_err(),
                "声明小实大（zip bomb）应被 take 限长/读后复核拒绝"
            );
            // 对照：同一炸弹、上限放宽到 1000（>实解压 700）→ 不再拒绝（证明上面的
            // Err 确因 take/上限触发，而非解析器/CRC 等其它错误——K153 判别力）。
            let mut wide = EpubLimits::default();
            wide.max_entry_bytes = 1000;
            let wide_res = parse_epub_reader_limited(std::io::Cursor::new(zip), wide);
            assert!(
                wide_res.is_ok(),
                "上限放开后同一炸弹应解析成功（空文档），证明拒绝确因 take 限长触发"
            );
        }

        /// 单张图片解压字节上限：恶意大图拒绝，不进入内存。
        #[test]
        fn image_exceeds_single_max_rejected() {
            // 合法 PNG 头 + 大量填充（真实图片内容在此不重要——read 先到 max+1 即哨兵断）。
            let chapter = "<html><body><img src=\"images/big.png\"/></body></html>";
            let png = {
                let mut v = vec![0u8; 300];
                v[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n']);
                v
            };
            let zip = make_epub(chapter, &[("images/big.png", &png)]);
            let mut limits = EpubLimits::default();
            limits.max_image_bytes = 64; // 300B 图 > 64
            let res = parse_epub_reader_limited(zip, limits);
            // 图片超限：on_img 返回 None → 章内有占位而非图片 src；整书仍可解析。
            let doc = res.expect("图片超限应降级（占位）而非整书失败");
            assert!(
                doc.images.is_empty(),
                "超限图片不得进内存图片表"
            );
            assert!(
                doc.markdown.contains("[图片"),
                "超限图片应降级为 alt 占位，实际：{markdown}",
                markdown = doc.markdown
            );
        }

        /// 图片**张数**上限：超过 N 张后后续图片不进内存。
        #[test]
        fn image_count_cap_stops_collecting() {
            let mut chapter = String::from("<html><body>");
            for i in 0..3 {
                chapter.push_str(&format!(r#"<img src="images/p{i}.png"/>"#));
            }
            chapter.push_str("</body></html>");
            let png = [
                0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0, 0, 0, 0,
            ];
            let zip = make_epub(
                &chapter,
                &[
                    ("images/p0.png", &png),
                    ("images/p1.png", &png),
                    ("images/p2.png", &png),
                ],
            );
            let mut limits = EpubLimits::default();
            limits.max_image_count = 2; // 只收前 2 张
            limits.max_image_bytes = 1 << 20;
            let doc = parse_epub_reader_limited(zip, limits).expect("解析应成功");
            assert!(
                doc.images.len() <= 2,
                "图片张数超限后不得再收：{}",
                doc.images.len()
            );
        }

        /// 全图**总字节**上限：累计超限后不再收后续图片。
        #[test]
        fn image_total_bytes_cap_stops_collecting() {
            let mut chapter = String::from("<html><body>");
            for i in 0..3 {
                chapter.push_str(&format!(r#"<img src="images/p{i}.png"/>"#));
            }
            chapter.push_str("</body></html>");
            let png8 = [0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
            // 每张 8B（真实图片数据任意，read 到点位即融）——总量闸只需字节和。
            let zip = make_epub(
                &chapter,
                &[
                    ("images/p0.png", &png8),
                    ("images/p1.png", &png8),
                    ("images/p2.png", &png8),
                ],
            );
            let mut limits = EpubLimits::default();
            limits.max_image_bytes = 1 << 20;
            limits.max_image_total_bytes = 16; // 3×8=24 > 16 → 收 2 张后第 3 张拒
            let doc = parse_epub_reader_limited(zip, limits).expect("解析应成功");
            assert!(
                doc.images.len() <= 2,
                "总量超限后不得再收：{}",
                doc.images.len()
            );
        }

        /// spine **章节数**上限：超过 max 章直接整书 Err。
        #[test]
        fn chapter_count_cap_rejects_huge_spine() {
            // 造 3 章 epub（同一内容多份 manifest/spine 条目）。
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                w.start_file("META-INF/container.xml", opts).unwrap();
                w.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
                let manifest = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">T</dc:title></metadata><manifest><item id="c0" href="c0.xhtml" media-type="application/xhtml+xml"/><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c0"/><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
                w.start_file("OEBPS/content.opf", opts).unwrap();
                w.write_all(manifest.as_bytes()).unwrap();
                for i in 0..3 {
                    w.start_file(&format!("OEBPS/c{i}.xhtml"), opts).unwrap();
                    w.write_all(b"<html><body><p>x</p></body></html>").unwrap();
                }
                w.finish().unwrap();
            }
            buf.set_position(0);
            let mut limits = EpubLimits::default();
            limits.max_chapter_count = 2; // spine 3 章 > 2
            let res = parse_epub_reader_limited(buf, limits);
            assert!(res.is_err(), "章节数超限应整书拒绝");
        }

        /// 整书 Markdown 总量上限：拼接超限 → 显式 Err。
        #[test]
        fn markdown_total_cap_rejects_with_error() {
            let chapter = "<html><body><p>这是正文。</p></body></html>";
            let zip = make_epub(chapter, &[]);
            let mut limits = EpubLimits::default();
            limits.max_markdown_bytes = 2; // 章正文远大于 2B
            let res = parse_epub_reader_limited(zip, limits);
            assert!(
                res.is_err(),
                "整书 markdown 超限应显式 Err"
            );
        }
    }

    // ===== 2026-11-17 复现红测（docs/code-review-2026-11-17/25-epub.md M 级三条）=====
    // 本批只写失败断言、禁改生产码：全部应 RED，待实现流修绿。
    mod regression_2026_11_17 {
        use super::*;
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        /// 造一个两章节各在不同目录、且共用同一 `src="images/p.png"` 但指向 **不同**
        /// zip 内图片路径的最小合法 EPUB：`OEBPS/a/images/p.png` 与 `OEBPS/b/images/p.png`
        /// 字节不同（分别以 0xAA / 0xBB 结尾做标记）。
        ///
        /// 复现缺陷 1（lib.rs img_cache 按原始 src 而非解析后 zip 路径去重）：
        /// 两章 `src` 相同 → 后章被去重到首章条目 → 章节 b 渲染出章节 a 的字节（错图）。
        fn make_epub_same_src_diff_paths(img_a: &[u8], img_b: &[u8]) -> std::io::Cursor<Vec<u8>> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                let add = |w: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8]| {
                    w.start_file(name, opts).unwrap();
                    w.write_all(data).unwrap();
                };
                add(
                    &mut w,
                    "META-INF/container.xml",
                    br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
                );
                let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">测试书</dc:title></metadata>
  <manifest>
    <item id="c1" href="a/ch.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="b/ch.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/><itemref idref="c2"/></spine>
</package>"#;
                add(&mut w, "OEBPS/content.opf", opf.as_bytes());
                add(
                    &mut w,
                    "OEBPS/a/ch.xhtml",
                    "<html><body><p class=\"text\">章节甲</p><img src=\"images/p.png\" alt=\"图甲\"/></body></html>"
                        .as_bytes(),
                );
                add(
                    &mut w,
                    "OEBPS/b/ch.xhtml",
                    "<html><body><p class=\"text\">章节乙</p><img src=\"images/p.png\" alt=\"图乙\"/></body></html>"
                        .as_bytes(),
                );
                add(&mut w, "OEBPS/a/images/p.png", img_a);
                add(&mut w, "OEBPS/b/images/p.png", img_b);
                w.finish().unwrap();
            }
            buf.set_position(0);
            buf
        }

        /// 缺陷 1 红测：`src` 相同但 zip 内完整路径不同 → 必须各自成条目、各回读各自字节。
        #[test]
        fn img_cache_keys_by_zip_path_not_src() {
            // 两张 12B 图：PNG 魔数 + 区分标记（0xAA / 0xBB）。
            let img_a = [
                0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0xAA, 0xAA, 0xAA, 0xAA,
            ];
            let img_b = [
                0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0xBB, 0xBB, 0xBB, 0xBB,
            ];
            let zip = make_epub_same_src_diff_paths(&img_a, &img_b);
            let doc = parse_epub_reader(zip).expect("解析应成功");
            // 断言 1（红）：两个不同 zip 路径的图应分属两个内存条目。
            assert_eq!(
                doc.images.len(),
                2,
                "src 相同但 zip 路径不同的两张图应各自成条目，实际：{}",
                doc.images.len()
            );
            // 断言 2（红）：两章 markdown 应引用两个**不同**的虚拟 src。
            let img_lines: Vec<&str> = doc
                .markdown
                .lines()
                .filter(|l| l.starts_with("!["))
                .collect();
            assert_eq!(
                img_lines.len(),
                2,
                "两章各应有一张图，实际 markdown：{doc:?}"
            );
            let vsrcs: std::collections::HashSet<&str> = img_lines
                .iter()
                .filter_map(|l| {
                    let s = l.find("](")?;
                    let e = l.rfind(')')?;
                    Some(&l[s + 2..e])
                })
                .collect();
            assert_eq!(
                vsrcs.len(),
                2,
                "两章引用的虚拟 src 应不同（按 zip 路径区分），实际：{vsrcs:?}"
            );
            // 断言 3（红）：各虚拟 src 应回读各自 zip 路径的真实字节（去重错图即在此不匹配）。
            let mut markers: Vec<u8> = doc
                .images
                .values()
                .map(|img| img.bytes.last().copied().unwrap())
                .collect();
            markers.sort_unstable();
            assert_eq!(
                markers,
                vec![0xAA, 0xBB],
                "两图字节应分别保留，实际标记：{markers:?}"
            );
        }

        /// 缺陷 2 红测：`&nbsp;`（XML 未预定义**命名**实体）→ roxmltree parse Err →
        /// `xhtml_to_markdown` 的 `Err(_) => return String::new()` → 整章静默丢空。
        /// 期望：实体正常解码为空格、章不空、实体前后文本保留。
        #[test]
        fn chapter_with_nbsp_entity_not_emptied() {
            let html = "<html><body><p class=\"text\">第一句&nbsp;第二句</p></body></html>";
            let no: Option<String> = None;
            let mut notes = std::collections::BTreeMap::new();
            let md = xhtml_to_markdown(html, &mut |_s, _a| no.clone(), &mut notes);
            assert!(
                !md.trim().is_empty(),
                "含命名实体（&nbsp;）的章节不应被整章置空，实际输出：{md:?}"
            );
            assert!(
                md.contains("第一句") && md.contains("第二句"),
                "实体前后的文本都应保留，实际：{md:?}"
            );
            // 对照（判别力，K173）：数字字符引用 `&#160;` 是 XML 预定义 → 本应正常解码。
            // 该断言现为绿，证明「章不空」机制本身可用，红只源于命名实体 `&nbsp;`。
            let md_numeric = xhtml_to_markdown(
                "<html><body><p class=\"text\">第一句&#160;第二句</p></body></html>",
                &mut |_s, _a| no.clone(),
                &mut notes,
            );
            assert!(
                md_numeric.contains("第一句") && md_numeric.contains("第二句"),
                "数字字符引用（&#160;）不应影响章节文本，实际：{md_numeric:?}"
            );
        }

        /// 造一个条目总数远超上限（65536）的最小合法 EPUB：容器三件套 + `junk_count` 条
        /// Stored 空条目（不影响解析路径，仅撑大 zip 中央目录）。zip writer 对 >65535 条目
        /// 自动写 ZIP64 尾记录（zip write.rs:1539），读取端同样支持。
        fn make_epub_many_entries(junk_count: usize) -> std::io::Cursor<Vec<u8>> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                let add = |w: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8]| {
                    w.start_file(name, opts).unwrap();
                    w.write_all(data).unwrap();
                };
                add(
                    &mut w,
                    "META-INF/container.xml",
                    br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
                );
                let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">测试书</dc:title></metadata>
  <manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="ch1"/></spine>
</package>"#;
                add(&mut w, "OEBPS/content.opf", opf.as_bytes());
                add(
                    &mut w,
                    "OEBPS/ch1.xhtml",
                    b"<html><body><p>x</p></body></html>",
                );
                for i in 0..junk_count {
                    add(&mut w, &format!("junk/junk{i:05}.bin"), b"");
                }
                w.finish().unwrap();
            }
            buf.set_position(0);
            buf
        }

        /// 缺陷 3 红测：zip 条目总数无上限（各量独立硬上界唯独漏条目数）→
        /// `ZipArchive::new` 全量物化中央目录 → 恶意海量条目大分配。
        /// 期望语义：条目总数硬上界（如 ≤ 65536，建议常量 `EPUB_MAX_ZIP_ENTRIES`），超限拒绝。
        #[test]
        fn zip_entry_count_cap_rejects_huge_archive() {
            const JUNK: usize = 65_536; // 65536 垃圾 + 3 结构条目 = 65539 > 65536（建议上限）
            let zip = make_epub_many_entries(JUNK);
            let res = parse_epub_reader(zip);
            assert!(
                res.is_err(),
                "条目总数超上限（{} 条 > 65536）应整档拒绝，实际解析通过",
                JUNK + 3
            );
        }
    }

    // ===== 2026-11-24 红测：epub 脚注跨章冲突（每章独立重新编号的书型）=====
    // 多数书每章脚注独立重新编号（两章都含 footnote1/2），正文 `[^1]` 引用本
    // 章 `p.note` 定义。旧实现只建一张全局 notes 表、`or_insert` first-wins →
    // 后章同名定义被丢弃，悬停/渲染显示前章脚注。本测试用内存 zip 造两章
    // 独立编号的脚注书，断言第二章引用解析到第二章自己的定义文本。
    mod footnote_cross_chapter {
        use super::*;
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        /// 造一本两章节、各自独立重新编号脚注的最小合法 EPUB：两章都含
        /// footnote1/2（正文 `[^1][^2]` + 本章 `p.note` 定义），但两章定义文本不同。
        fn make_two_chapter_epub() -> std::io::Cursor<Vec<u8>> {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                let add = |w: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8]| {
                    w.start_file(name, opts).unwrap();
                    w.write_all(data).unwrap();
                };
                add(
                    &mut w,
                    "META-INF/container.xml",
                    br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
                );
                let opf = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">两章书</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
                add(&mut w, "OEBPS/content.opf", opf.as_bytes());
                // 第一章：独立编号 1/2，定义文本「第一章…」
                add(
                    &mut w,
                    "OEBPS/c1.xhtml",
                    r#"<html><body><p class="text">第一章甲<a id="note1" href="c1.xhtml#footnote1"><sup>[1]</sup></a>、乙<a id="note2" href="c1.xhtml#footnote2"><sup>[2]</sup></a>。</p><p class="note"><a id="footnote1" href="c1.xhtml#note1">[1]</a> 第一章的脚注一。</p><p class="note"><a id="footnote2" href="c1.xhtml#note2">[2]</a> 第一章的脚注二。</p></body></html>"#.as_bytes(),
                );
                // 第二章：同样独立编号 1/2，但定义文本不同
                add(
                    &mut w,
                    "OEBPS/c2.xhtml",
                    r#"<html><body><p class="text">第二章甲<a id="note1" href="c2.xhtml#footnote1"><sup>[1]</sup></a>、乙<a id="note2" href="c2.xhtml#footnote2"><sup>[2]</sup></a>。</p><p class="note"><a id="footnote1" href="c2.xhtml#note1">[1]</a> 第二章的脚注一。</p><p class="note"><a id="footnote2" href="c2.xhtml#note2">[2]</a> 第二章的脚注二。</p></body></html>"#.as_bytes(),
                );
                w.finish().unwrap();
            }
            buf.set_position(0);
            buf
        }

        /// 找 `md` 里 `from` 之后第一个 `[^N]` 引用标记的裸号 N。
        fn next_ref(md: &str, from: &str) -> usize {
            let start = md.find(from).expect("应含定位文本");
            let rest = &md[start..];
            let p = rest.find("[^").expect("应含脚注引用 [^N]");
            let digits: String = rest[p + 2..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            assert!(!digits.is_empty(), "引用标记后应有数字：{rest:?}");
            digits.parse().unwrap()
        }

        #[test]
        fn cross_chapter_footnotes_do_not_collide() {
            let doc = parse_epub_reader(make_two_chapter_epub()).expect("两章脚注书解析应成功");
            // 第一章自身脚注：定义与引用应一致（既有行为，回归护栏）。
            let n1 = next_ref(&doc.markdown, "第一章甲");
            assert_eq!(
                doc.notes.get(&n1).map(|s| s.as_str()),
                Some("第一章的脚注一。"),
                "第一章 [^1] 应解析到第一章自己的定义文本"
            );
            // 红：旧实现 second-wins 被 first-wins 丢弃 → 第二章 [^1] 解析到第一章文本。
            let n2 = next_ref(&doc.markdown, "第二章甲");
            assert_eq!(
                doc.notes.get(&n2).map(|s| s.as_str()),
                Some("第二章的脚注一。"),
                "第二章 [^1] 应解析到第二章自己的定义文本"
            );
            // 红：两章各 1/2 号共 4 条定义都应保留（旧实现只有 2 条）。
            assert_eq!(
                doc.notes.len(),
                4,
                "两章各自 1/2 号脚注应互不覆盖：{:?}",
                doc.notes
            );
        }
    }
