use std::path::Path;
use std::time::Instant;

use colortxt_core::document::{ChapterTitleBlankMode, DocumentFormatOptions, DocumentStore};
use colortxt_core::encoding::detect_file_encoding;
use colortxt_core::highlight::{HighlightMatcher, HighlightTerm};
use colortxt_core::search::{search_document, SearchOptions};

#[test]
fn real_large_novel_equivalence_and_performance() {
    let Ok(book_path) = std::env::var("COLORTXT_BENCH_BOOK") else {
        eprintln!(
            "Skipping real-book test: set COLORTXT_BENCH_BOOK=/path/to/large-novel.txt to run"
        );
        return;
    };
    let path = Path::new(&book_path);
    if !path.exists() {
        eprintln!("Skipping real-book test: {book_path} not found");
        return;
    }

    // 1. Encoding detection
    let t_enc = Instant::now();
    let enc = detect_file_encoding(path, Some("zh-CN")).expect("detect encoding");
    let enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(enc, "utf8");

    // 2. Open default (uncompressed, unindented)
    let store = DocumentStore::new();
    let t_open = Instant::now();
    let summary = store
        .open_file(path, DocumentFormatOptions::default())
        .expect("open_file default");
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(summary.encoding, "utf8");
    assert_eq!(summary.total_bytes, 21_635_254);
    assert_eq!(summary.physical_line_count, 387_621);
    assert_eq!(summary.display_line_count, 387_621);
    assert_eq!(summary.total_char_count, 7_869_404);
    assert_eq!(summary.chapters.len(), 2_101);
    assert_eq!(summary.chapters[0].title, "序章 大荒");
    assert_eq!(summary.chapters[0].line_number, 9);
    assert_eq!(summary.chapters[0].char_count, 920);
    assert_eq!(summary.chapters[1].title, "第一章 朝气蓬勃");
    assert_eq!(summary.chapters[1].line_number, 44);
    assert_eq!(summary.chapters[1].char_count, 2_761);
    let last_ch = summary.chapters.last().expect("last chapter");
    assert_eq!(last_ch.title, "第两千零一十四章 独断万古（大结局）");
    assert_eq!(last_ch.line_number, 387_091);
    assert_eq!(last_ch.char_count, 8_096);

    // 3. Search equivalence
    let handle = store.get_handle(summary.doc_id).expect("handle");
    {
        let doc = handle.read().expect("read lock");

        let t_s1 = Instant::now();
        let r1 = search_document(
            &doc,
            &SearchOptions {
                query: "石昊".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: false,
                edit_mode: false,
                limit: Some(20_000),
            },
        );
        let s1_ms = t_s1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r1.hits.len(), 20_000);
        assert!(r1.truncated);
        assert_eq!(r1.hits[0].display_line, 470);
        assert_eq!(r1.hits[0].start, 41);
        assert_eq!(r1.hits[0].end, 43);

        let t_s2 = Instant::now();
        let r2 = search_document(
            &doc,
            &SearchOptions {
                query: "荒天帝".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: false,
                edit_mode: false,
                limit: Some(20_000),
            },
        );
        let s2_ms = t_s2.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r2.hits.len(), 56);
        assert!(!r2.truncated);
        assert_eq!(r2.hits[0].display_line, 308_653);
        assert_eq!(r2.hits[0].start, 4);
        assert_eq!(r2.hits[0].end, 7);

        let r3 = search_document(
            &doc,
            &SearchOptions {
                query: "不存在的绝世神通XYZ".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: false,
                edit_mode: false,
                limit: Some(20_000),
            },
        );
        assert_eq!(r3.hits.len(), 0);

        let t_r1 = Instant::now();
        let rr1 = search_document(
            &doc,
            &SearchOptions {
                query: "第[一二三四五六七八九十百千0-9]+章".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
                edit_mode: false,
                limit: Some(20_000),
            },
        );
        let rr1_ms = t_r1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rr1.hits.len(), 1_915);
        assert_eq!(rr1.hits[0].display_line, 44);
        assert_eq!(rr1.hits[0].start, 0);
        assert_eq!(rr1.hits[0].end, 3);

        let t_r2 = Instant::now();
        let rr2 = search_document(
            &doc,
            &SearchOptions {
                query: "至尊骨|鲲鹏宝术|雷帝宝术".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
                edit_mode: false,
                limit: Some(20_000),
            },
        );
        let rr2_ms = t_r2.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rr2.hits.len(), 591);
        assert_eq!(rr2.hits[0].display_line, 7_829);
        assert_eq!(rr2.hits[0].start, 113);
        assert_eq!(rr2.hits[0].end, 116);

        // 4. Aho-Corasick highlight on 3k slice
        let terms = vec![
            HighlightTerm {
                phrase: "石村".into(),
                color_index: 0,
            },
            HighlightTerm {
                phrase: "石昊".into(),
                color_index: 0,
            },
            HighlightTerm {
                phrase: "荒天帝".into(),
                color_index: 1,
            },
            HighlightTerm {
                phrase: "柳神".into(),
                color_index: 2,
            },
            HighlightTerm {
                phrase: "至尊骨".into(),
                color_index: 3,
            },
            HighlightTerm {
                phrase: "鲲鹏宝术".into(),
                color_index: 4,
            },
        ];
        let matcher = HighlightMatcher::new(&terms).expect("matcher");
        let t_hl = Instant::now();
        let spans = matcher.highlight_document_slice(&doc, 1, 3_000, false);
        let hl_ms = t_hl.elapsed().as_secs_f64() * 1000.0;
        assert!(!spans.is_empty());

        eprintln!(
            "[wanmei_shijie] enc={enc_ms:.2}ms open={open_ms:.2}ms s_shihao={s1_ms:.2}ms s_hti={s2_ms:.2}ms re_ch={rr1_ms:.2}ms re_alt={rr2_ms:.2}ms hl_3k={hl_ms:.2}ms ({} spans)",
            spans.len()
        );
    }

    // 5. In-memory reformat (compress=true, before2After1, indent=true)
    let t_ref = Instant::now();
    let reformatted = store
        .reformat_document(
            summary.doc_id,
            DocumentFormatOptions {
                compress_blank_lines: true,
                compress_blank_keep_one_blank: false,
                chapter_title_blank_mode: ChapterTitleBlankMode::Before2After1,
                lead_indent_full_width: true,
                min_char_count: 0,
                ..Default::default()
            },
        )
        .expect("reformat");
    let ref_ms = t_ref.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[wanmei_shijie] reformat_compressed_indented={ref_ms:.2}ms");

    assert_eq!(reformatted.display_line_count, 199_223);
    assert_eq!(reformatted.total_char_count, 7_308_499);
    assert_eq!(reformatted.chapters.len(), 2_101);
    assert_eq!(reformatted.chapters[0].title, "序章 大荒");
    assert_eq!(reformatted.chapters[0].line_number, 6);
    assert_eq!(reformatted.chapters[1].title, "第一章 朝气蓬勃");
    assert_eq!(reformatted.chapters[1].line_number, 27);
    assert_eq!(
        reformatted.chapters.last().expect("last").line_number,
        198_957
    );

    assert!(store.close_document(summary.doc_id).expect("close"));
}
