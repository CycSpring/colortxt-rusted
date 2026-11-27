//! Integration tests and 200-chapter benchmark for `colortxt-epub`.

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Write};
use std::time::Instant;

use colortxt_epub::{
    convert_epub_bytes, convert_epub_file_to_markdown, try_convert_zip_as_epub_bytes,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(data).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn sample_png_bytes() -> &'static [u8] {
    // Minimal 1x1 transparent PNG
    &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn sample_jpg_bytes() -> &'static [u8] {
    // Minimal SOI..EOI bytes for image extraction tests
    &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0xFF, 0xD9,
    ]
}

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

/// Collect all `<span id="..."></span>` ids present in the generated Markdown.
fn collect_span_ids(markdown: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut rest = markdown;
    while let Some(pos) = rest.find("<span id=\"") {
        let after = &rest[pos + "<span id=\"".len()..];
        if let Some(end) = after.find('"') {
            ids.insert(after[..end].to_string());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    ids
}

/// Collect all internal `#fragment` targets referenced by `](#fragment...)` in Markdown.
fn collect_internal_link_targets(markdown: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = markdown;
    while let Some(pos) = rest.find("](#") {
        let after = &rest[pos + 3..];
        let end = after
            .find(|c: char| c == ')' || c.is_whitespace())
            .unwrap_or(after.len());
        if end > 0 {
            targets.push(after[..end].to_string());
        }
        rest = &after[end..];
    }
    targets
}

/// Extract ATX headings matching ColorTxt's `markdownChapter.ts` rule `^\s{0,3}(#{1,6})\s+(.+)$`.
fn scan_atx_headings(markdown: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim_start_matches(' ');
        let leading = line.len() - trimmed.len();
        if leading > 3 {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            let after = &trimmed[hashes..];
            if after.starts_with(' ') || after.starts_with('\t') {
                out.push((hashes, after.trim().to_string()));
            }
        }
    }
    out
}

#[test]
fn converts_epub2_chinese_novel_with_ncx_images_and_footnotes() {
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="BookId">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>山海奇谈</dc:title>
    <dc:creator>云中客</dc:creator>
    <dc:language>zh-CN</dc:language>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="cover-img" href="Images/cover.jpg" media-type="image/jpeg"/>
    <item id="fig-img" href="Images/map (1).png" media-type="image/png"/>
    <item id="cover-page" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="cover-page"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;

    let ncx = r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <navMap>
    <navPoint id="np-vol1" playOrder="1">
      <navLabel><text>第一卷 初入山海</text></navLabel>
      <content src="Text/ch1.xhtml"/>
      <navPoint id="np-ch1" playOrder="2">
        <navLabel><text>第一章 荒村夜雨</text></navLabel>
        <content src="Text/ch1.xhtml#c1"/>
      </navPoint>
      <navPoint id="np-ch2" playOrder="3">
        <navLabel><text>第二章 古碑残卷</text></navLabel>
        <content src="Text/ch2.xhtml"/>
      </navPoint>
    </navPoint>
  </navMap>
</ncx>"#;

    let cover_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <div class="cover"><img src="../Images/cover.jpg" alt="封面"/></div>
</body>
</html>"#;

    let ch1_xhtml = r##"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <h1>第一卷 初入山海</h1>
  <h2 id="c1">第一章 荒村夜雨</h2>
  <p>暴雨倾盆，<ruby>鲲鹏<rp>(</rp><rt>kūn péng</rt><rp>)</rp></ruby>振翅<a id="footnote_ref_1" href="#footnote_1">[1]</a>。</p>
  <p>行内换行第一句<br/>行内换行第二句，参考<a href="https://example.com/guide">资料</a>。</p>
  <figure id="fig1">
    <figcaption>荒村古图</figcaption>
    <img src="../Images/map (1).png"/>
  </figure>
  <div id="footnote_1"><p>注1：上古神兽。<a href="#footnote_ref_1">返回</a></p></div>
</body>
</html>"##;

    let ch2_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <h2>第二章 古碑残卷</h2>
  <p>石碑上刻着古老的符文，与<a href="ch1.xhtml#c1">前章</a>呼应。</p>
</body>
</html>"#;

    let epub_bytes = build_zip(&[
        ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/toc.ncx", ncx.as_bytes()),
        ("OEBPS/Images/cover.jpg", sample_jpg_bytes()),
        ("OEBPS/Images/map (1).png", sample_png_bytes()),
        ("OEBPS/Text/cover.xhtml", cover_xhtml.as_bytes()),
        ("OEBPS/Text/ch1.xhtml", ch1_xhtml.as_bytes()),
        ("OEBPS/Text/ch2.xhtml", ch2_xhtml.as_bytes()),
    ]);

    let tmp = tempfile::tempdir().expect("tempdir");
    let epub_path = tmp.path().join("shanhai.epub");
    let out_md_path = tmp.path().join("shanhai.epub.md");
    let assets_dir = tmp.path().join("shanhai.epub.Images");
    fs::write(&epub_path, &epub_bytes).expect("write epub");

    // Pre-seed a stale image to verify stale cleanup in `.Images` dir.
    fs::create_dir_all(&assets_dir).expect("create stale dir");
    fs::write(assets_dir.join("stale.png"), b"old").expect("write stale");

    let res =
        convert_epub_file_to_markdown(&epub_path, &out_md_path, &assets_dir, "shanhai.epub.Images")
            .expect("convert epub2");

    assert_eq!(res.metadata.title.as_deref(), Some("山海奇谈"));
    assert_eq!(res.metadata.author.as_deref(), Some("云中客"));
    assert_eq!(res.metadata.language.as_deref(), Some("zh-CN"));
    assert_eq!(
        res.metadata.cover_image.as_deref(),
        Some("shanhai.epub.Images/cover.jpg")
    );
    assert_eq!(res.spine_count, 3);
    assert_eq!(res.image_count, 2);
    assert_eq!(res.chapter_count, 3);

    assert!(
        !assets_dir.join("stale.png").exists(),
        "stale file should be removed"
    );
    assert_eq!(
        fs::read(assets_dir.join("cover.jpg")).expect("read cover"),
        sample_jpg_bytes()
    );
    assert_eq!(
        fs::read(assets_dir.join("map (1).png")).expect("read map"),
        sample_png_bytes()
    );

    let md = fs::read_to_string(&out_md_path).expect("read md");
    let headings = scan_atx_headings(&md);
    assert_eq!(
        headings,
        vec![
            (1, "第一卷 初入山海".to_string()),
            (2, "第一章 荒村夜雨".to_string()),
            (2, "第二章 古碑残卷".to_string()),
        ]
    );

    // Ruby furigana stripped cleanly
    assert!(md.contains("鲲鹏振翅"));
    assert!(!md.contains("kūn péng"));

    // `<br/>` splits lines
    assert!(md.contains("行内换行第一句\n行内换行第二句"));

    // External link & CommonMark escaped image URL with space
    assert!(md.contains("[资料](https://example.com/guide)"));
    assert!(md.contains("![ ](<shanhai.epub.Images/map (1).png>)"));

    // Every internal link target resolves to a `<span id="..."></span>` anchor
    let span_ids = collect_span_ids(&md);
    let targets = collect_internal_link_targets(&md);
    assert!(!targets.is_empty());
    for target in &targets {
        assert!(
            span_ids.contains(target),
            "internal link target `#{target}` missing matching span anchor in:\n{md}"
        );
    }

    // Footnote compacting: `footnote_1` -> `f_1`, `footnote_ref_1` -> `fr_1`
    assert!(span_ids.contains("f_1"), "expected compacted f_1 span");
    assert!(span_ids.contains("fr_1"), "expected compacted fr_1 span");
    // Ensure `<span id="f_1">` is on the same line as the footnote text
    assert!(
        md.lines()
            .any(|l| l.contains("<span id=\"f_1\"></span>") && l.contains("上古神兽")),
        "footnote anchor should share line with footnote text"
    );
}

#[test]
fn converts_epub3_nav_svg_cover_noteref_icons_and_stem_links() {
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>星辰录</dc:title>
    <dc:creator>青衣</dc:creator>
    <dc:language>zh</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover-img" href="Images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
    <item id="note-icon" href="Images/note.png" media-type="image/png"/>
    <item id="dup-icon" href="Icons/note.png" media-type="image/png"/>
    <item id="cover" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="tocpage" href="Text/tocpage.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="cover"/>
    <itemref idref="tocpage"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;

    let nav_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="toc">
    <ol>
      <li>
        <a href="Text/ch1.xhtml">第一章 星海启航</a>
        <ol>
          <li><a href="Text/ch2.xhtml">第二章 破晓之刃</a></li>
        </ol>
      </li>
    </ol>
  </nav>
</body>
</html>"#;

    let cover_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:xlink="http://www.w3.org/1999/xlink">
<body>
  <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
    <image xlink:href="../Images/cover.jpg"/>
  </svg>
</body>
</html>"#;

    let tocpage_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <p><a href="ch1.xhtml">第一章 星海启航</a></p>
  <p><a href="ch2.xhtml">第二章 破晓之刃</a></p>
</body>
</html>"#;

    let ch1_xhtml = r##"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <h2>第一章 星海启航</h2>
  <p>星舰起飞<a epub:type="noteref" href="#fn1"><img src="../Images/note.png" alt="注"/></a>，又遇流星<a epub:type="noteref" href="#fn2">注</a>。</p>
  <p>附图标：<img src="../Icons/note.png" alt="星标"/></p>
  <aside epub:type="footnote" id="fn1"><p>第一条星海注释。</p></aside>
  <aside epub:type="footnote" id="fn2"><p>第二条流星注释。</p></aside>
</body>
</html>"##;

    let ch2_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <a id="top_anchor"/>
  <h2>第二章 破晓之刃</h2>
  <blockquote>
    <p>引文第一段。</p>
    <p>引文第二段。</p>
  </blockquote>
</body>
</html>"#;

    let epub_bytes = build_zip(&[
        ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/nav.xhtml", nav_xhtml.as_bytes()),
        ("OEBPS/Images/cover.jpg", sample_jpg_bytes()),
        ("OEBPS/Images/note.png", sample_png_bytes()),
        ("OEBPS/Icons/note.png", sample_png_bytes()),
        ("OEBPS/Text/cover.xhtml", cover_xhtml.as_bytes()),
        ("OEBPS/Text/tocpage.xhtml", tocpage_xhtml.as_bytes()),
        ("OEBPS/Text/ch1.xhtml", ch1_xhtml.as_bytes()),
        ("OEBPS/Text/ch2.xhtml", ch2_xhtml.as_bytes()),
    ]);

    let res = convert_epub_bytes(&epub_bytes, "xingchen.epub.Images").expect("convert epub3");
    assert_eq!(res.metadata.title.as_deref(), Some("星辰录"));
    assert_eq!(res.chapter_count, 2);

    // SVG cover + two distinct `note.png` images (collision renamed to `note_1.png`)
    assert_eq!(res.images.len(), 3);
    let rels: Vec<&str> = res
        .images
        .iter()
        .map(|i| i.relative_path.as_str())
        .collect();
    assert!(rels.contains(&"xingchen.epub.Images/cover.jpg"));
    assert!(rels.contains(&"xingchen.epub.Images/note.png"));
    assert!(rels.contains(&"xingchen.epub.Images/note_1.png"));

    // Stem-only links in `tocpage.xhtml` rewritten to concrete `#toc_...` anchors (not `#epub-0003`)
    assert!(!res.markdown.contains("](#epub-0003)"));
    assert!(!res.markdown.contains("](#epub-0004)"));

    // Link icon reuse on second pure-text noteref
    assert!(res
        .markdown
        .contains("[![注](xingchen.epub.Images/note.png)](#fn1"));
    assert!(res
        .markdown
        .contains("[![注](xingchen.epub.Images/note.png)](#fn2"));

    // Self-closing `<a id="top_anchor"/>` preserved without swallowing chapter heading
    assert!(res.markdown.contains("<span id=\"top_anchor\"></span>"));
    assert!(res.markdown.contains("## 第二章 破晓之刃"));
    assert!(res.markdown.contains("引文第一段。"));
    assert!(res.markdown.contains("引文第二段。"));

    // All internal links resolve
    let spans = collect_span_ids(&res.markdown);
    for t in collect_internal_link_targets(&res.markdown) {
        assert!(
            spans.contains(&t),
            "broken internal link `#{t}` in:\n{}",
            res.markdown
        );
    }
}

#[test]
fn handles_gbk_encoding_and_broken_xhtml_with_html_entities() {
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>编码与容错测试</dc:title>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.html" media-type="text/html"/>
    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;

    let ncx = r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <navMap>
    <navPoint id="n1"><navLabel><text>第一章 国标编码</text></navLabel><content src="ch1.html"/></navPoint>
    <navPoint id="n2"><navLabel><text>第二章 破损标签</text></navLabel><content src="ch2.xhtml"/></navPoint>
  </navMap>
</ncx>"#;

    let ch1_utf8 = r#"<html><head><meta charset="gb18030"></head><body><h1>第一章 国标编码</h1><p>大荒之中，山川巍峨。</body></html>"#;
    let (ch1_gbk, _, _) = encoding_rs::GB18030.encode(ch1_utf8);

    // Broken XHTML: `&nbsp;`, `&mdash;`, unescaped `&`, self-closing `<a id="sec2"/>`, unclosed `<p>`, and footnote outside `<body>`.
    let ch2_broken = r##"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <a id="sec2"/>
  <h2>第二章 破损标签</h2>
  <p>测试&nbsp;实体&mdash;&mdash;还有未转义 A & B 符号
  <p>第二段自动闭合。<a href="#footnote_9">注9</a>
</body>
<aside epub:type="footnote" id="footnote_9"><p>体外脚注也应被保留。</p></aside>
</html>"##;

    let epub_bytes = build_zip(&[
        ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/toc.ncx", ncx.as_bytes()),
        ("OEBPS/ch1.html", &ch1_gbk),
        ("OEBPS/ch2.xhtml", ch2_broken.as_bytes()),
    ]);

    let res = convert_epub_bytes(&epub_bytes, "broken.epub.Images").expect("convert broken epub");
    assert!(res.markdown.contains("# 第一章 国标编码"));
    assert!(res.markdown.contains("大荒之中，山川巍峨。"));
    assert!(res.markdown.contains("<span id=\"sec2\"></span>"));
    assert!(res.markdown.contains("# 第二章 破损标签"));
    assert!(res.markdown.contains("测试 实体——还有未转义 A & B 符号"));
    assert!(res.markdown.contains("第二段自动闭合。"));
    assert!(res.markdown.contains("体外脚注也应被保留。"));
    assert!(res.markdown.contains("<span id=\"f_9\"></span>"));
}

#[test]
fn rejects_invalid_and_non_epub_archives_gracefully() {
    assert!(convert_epub_bytes(b"not a zip file", "x.Images").is_err());
    let plain_zip = build_zip(&[("hello.txt", b"world")]);
    assert!(convert_epub_bytes(&plain_zip, "x.Images").is_err());
    assert!(try_convert_zip_as_epub_bytes(&plain_zip, "x.Images").is_none());
}

#[test]
fn benchmark_200_chapter_chinese_epub() {
    const CHAPTER_COUNT: usize = 200;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(CHAPTER_COUNT + 6);
    entries.push((
        "META-INF/container.xml".to_string(),
        CONTAINER_XML.as_bytes().to_vec(),
    ));
    entries.push((
        "OEBPS/Images/banner.png".to_string(),
        sample_png_bytes().to_vec(),
    ));

    let mut manifest = String::from(
        r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="img-banner" href="Images/banner.png" media-type="image/png"/>
"#,
    );
    let mut spine = String::new();
    let mut nav_items = String::new();

    for i in 1..=CHAPTER_COUNT {
        let id = format!("ch{i:03}");
        let href = format!("Text/ch{i:03}.xhtml");
        manifest.push_str(&format!(
            "<item id=\"{id}\" href=\"{href}\" media-type=\"application/xhtml+xml\"/>\n"
        ));
        spine.push_str(&format!("<itemref idref=\"{id}\"/>\n"));
        nav_items.push_str(&format!(
            "<li><a href=\"{href}\">第{i}章 太古风云录</a></li>\n"
        ));

        let mut body = String::with_capacity(6 * 1024);
        body.push_str(
            r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>"#,
        );
        body.push_str(&format!("<h1>第{i}章 太古风云录</h1>"));
        if i % 20 == 1 {
            body.push_str(r#"<figure><img src="../Images/banner.png"/></figure>"#);
        }
        for p in 1..=35 {
            body.push_str(&format!(
                "<p>第{i}章第{p}段：荒原之上风起云涌，群山万壑间雷光隐现，少年立于崖畔凝望苍穹，心中战意如潮水般奔涌不息。</p>"
            ));
        }
        body.push_str(&format!(
            "<p>详见注记<a epub:type=\"noteref\" id=\"footnote_ref_{i}\" href=\"#footnote_{i}\">[{i}]</a>。</p>"
        ));
        body.push_str(&format!(
            "<aside epub:type=\"footnote\" id=\"footnote_{i}\"><p>第{i}章古籍考证说明。<a href=\"#footnote_ref_{i}\">回正文</a></p></aside>"
        ));
        body.push_str("</body></html>");
        entries.push((format!("OEBPS/{href}"), body.into_bytes()));
    }

    let opf = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>太古风云录（200章压测版）</dc:title>
    <dc:creator>压测作者</dc:creator>
    <dc:language>zh-CN</dc:language>
  </metadata>
  <manifest>{manifest}</manifest>
  <spine>{spine}</spine>
</package>"#
    );
    let nav = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body><nav epub:type="toc"><ol>{nav_items}</ol></nav></body>
</html>"#
    );

    entries.push(("OEBPS/content.opf".to_string(), opf.into_bytes()));
    entries.push(("OEBPS/nav.xhtml".to_string(), nav.into_bytes()));

    let entry_refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let epub_bytes = build_zip(&entry_refs);

    let t0 = Instant::now();
    let res = convert_epub_bytes(&epub_bytes, "bench200.epub.Images").expect("convert 200ch");
    let elapsed_ms = t0.elapsed().as_millis();

    assert_eq!(res.spine_count, CHAPTER_COUNT);
    assert_eq!(res.chapter_count, CHAPTER_COUNT);
    assert_eq!(res.toc.len(), CHAPTER_COUNT);
    // Shared image deduplicated to a single extracted file!
    assert_eq!(res.images.len(), 1);
    assert!(res.markdown.len() > 500_000);

    let headings = scan_atx_headings(&res.markdown);
    assert_eq!(headings.len(), CHAPTER_COUNT);
    assert_eq!(headings[0], (1, "第1章 太古风云录".to_string()));
    assert_eq!(
        headings[CHAPTER_COUNT - 1],
        (1, format!("第{CHAPTER_COUNT}章 太古风云录"))
    );

    eprintln!(
        "[colortxt-epub bench] 200-chapter EPUB ({} KB zip -> {} KB md, {} chapters) converted in {} ms",
        epub_bytes.len() / 1024,
        res.markdown.len() / 1024,
        res.chapter_count,
        elapsed_ms
    );
    // Even in debug mode this should complete well under 5 seconds (typically < 150ms).
    assert!(
        elapsed_ms < 5_000,
        "200-chapter EPUB conversion too slow: {elapsed_ms} ms"
    );
}
