use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use colortxt_core::chapter::{ChapterItem, ChapterRuleInput};
use colortxt_core::document::{ChapterTitleBlankMode, DocumentFormatOptions, DocumentStore};
use colortxt_core::highlight::{get_or_build_matcher, HighlightSpan, HighlightTerm};
use colortxt_core::replace::{ReplaceRuleInput, WidthConvertMode};
use colortxt_core::search::{search_document, SearchHit, SearchOptions};
use colortxt_core::CORE_VERSION;
use colortxt_epub::convert_epub_file_to_markdown;
use serde::{Deserialize, Serialize};
use tauri::{State, Window};

use crate::state::AppState;

// ---------- Request DTOs (1:1 with `src/shared/rustDocIpc.ts`) ----------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocChapterRuleDto {
    pub pattern: String,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocReplaceRuleDto {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub pattern: String,
    pub replacement: Option<String>,
    pub is_regex: Option<bool>,
    pub is_enabled: Option<bool>,
    pub scope: Option<String>,
    pub exclude_scope: Option<String>,
    pub scope_title: Option<bool>,
    pub scope_content: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocFormatOptionsDto {
    pub encoding: Option<String>,
    pub locale: Option<String>,
    pub compress_blank_lines: Option<bool>,
    pub compress_blank_keep_one_blank: Option<bool>,
    pub chapter_title_blank_mode: Option<String>,
    pub lead_indent_full_width: Option<bool>,
    pub min_char_count: Option<u32>,
    pub skip_blanks_before_first_chapter_title: Option<bool>,
    pub chapter_rule_patterns: Option<Vec<String>>,
    pub chapter_rules: Option<Vec<DocChapterRuleDto>>,
    pub replace_rules: Option<Vec<DocReplaceRuleDto>>,
    pub replace_rule_book_name: Option<String>,
    pub replace_rule_book_origin: Option<String>,
    pub letter_convert: Option<String>,
    pub digit_convert: Option<String>,
}

impl DocFormatOptionsDto {
    pub fn into_core(self) -> DocumentFormatOptions {
        let encoding = self
            .encoding
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let locale = self
            .locale
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| Some("zh-CN".to_string()));
        DocumentFormatOptions {
            encoding,
            locale,
            compress_blank_lines: self.compress_blank_lines.unwrap_or(false),
            compress_blank_keep_one_blank: self.compress_blank_keep_one_blank.unwrap_or(false),
            chapter_title_blank_mode: ChapterTitleBlankMode::parse_str(
                self.chapter_title_blank_mode.as_deref(),
            ),
            lead_indent_full_width: self.lead_indent_full_width.unwrap_or(false),
            min_char_count: self.min_char_count.unwrap_or(0),
            skip_blanks_before_first_chapter_title: self
                .skip_blanks_before_first_chapter_title
                .unwrap_or(false),
            chapter_rule_patterns: self.chapter_rule_patterns,
            chapter_rules: self.chapter_rules.map(|list| {
                list.into_iter()
                    .map(|r| ChapterRuleInput {
                        pattern: r.pattern,
                        enabled: r.enabled.unwrap_or(true),
                    })
                    .collect()
            }),
            replace_rules: self.replace_rules.map(|list| {
                list.into_iter()
                    .map(|r| ReplaceRuleInput {
                        id: r.id.unwrap_or(0),
                        name: r.name.unwrap_or_default(),
                        pattern: r.pattern,
                        replacement: r.replacement.unwrap_or_default(),
                        scope: r.scope.filter(|s| !s.trim().is_empty()),
                        scope_title: r.scope_title.unwrap_or(false),
                        scope_content: r.scope_content.unwrap_or(true),
                        exclude_scope: r.exclude_scope.filter(|s| !s.trim().is_empty()),
                        is_enabled: r.is_enabled.unwrap_or(true),
                        is_regex: r.is_regex.unwrap_or(true),
                    })
                    .collect()
            }),
            replace_rule_book_name: self.replace_rule_book_name,
            replace_rule_book_origin: self.replace_rule_book_origin,
            letter_convert: WidthConvertMode::parse_str(self.letter_convert.as_deref()),
            digit_convert: WidthConvertMode::parse_str(self.digit_convert.as_deref()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocOpenReq {
    pub file_path: Option<String>,
    pub source_text: Option<String>,
    pub options: Option<DocFormatOptionsDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocSliceReq {
    pub doc_id: u64,
    pub start_line: u32,
    pub line_count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocFullTextReq {
    pub doc_id: u64,
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocReformatReq {
    pub doc_id: u64,
    pub options: Option<DocFormatOptionsDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocSearchReq {
    pub doc_id: u64,
    pub query: String,
    pub case_sensitive: Option<bool>,
    pub whole_word: Option<bool>,
    pub use_regex: Option<bool>,
    pub edit_mode: Option<bool>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocHighlightTermDto {
    pub phrase: String,
    pub color_index: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocHighlightSliceReq {
    pub doc_id: Option<u64>,
    pub lines: Option<Vec<String>>,
    pub start_line: Option<u32>,
    pub start_line_number: Option<u32>,
    pub line_count: Option<u32>,
    pub terms: Vec<DocHighlightTermDto>,
    pub edit_mode: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocHighlightLinesReq {
    pub lines: Vec<String>,
    pub start_line_number: u32,
    pub terms: Vec<DocHighlightTermDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocMapLineReq {
    pub doc_id: u64,
    pub direction: String,
    pub line: u32,
    pub want_title: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEpubConvertReq {
    pub epub_path: String,
    pub output_md_path: String,
    pub assets_dir: String,
    pub assets_rel_prefix: String,
}

// ---------- Response DTOs (1:1 with `src/shared/rustDocIpc.ts`) ----------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocStatusResp {
    pub available: bool,
    pub epub_available: bool,
    pub active_docs: usize,
    pub version: String,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocOpenResp {
    Ok {
        ok: bool,
        #[serde(rename = "docId")]
        doc_id: u64,
        encoding: String,
        #[serde(rename = "totalBytes")]
        total_bytes: u64,
        #[serde(rename = "physicalLineCount")]
        physical_line_count: u32,
        #[serde(rename = "displayLineCount")]
        display_line_count: u32,
        #[serde(rename = "totalCharCount")]
        total_char_count: u64,
        chapters: Vec<ChapterItem>,
        #[serde(rename = "hasJsReplaceRules")]
        has_js_replace_rules: bool,
        #[serde(rename = "skippedJsRuleIds")]
        skipped_js_rule_ids: Vec<i64>,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocSliceResp {
    Ok {
        ok: bool,
        #[serde(rename = "startLine")]
        start_line: u32,
        lines: Vec<String>,
        #[serde(rename = "physicalLines")]
        physical_lines: Vec<u32>,
        #[serde(rename = "totalDisplayLines")]
        total_display_lines: u32,
        #[serde(rename = "totalPhysicalLines")]
        total_physical_lines: u32,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocPhysicalSliceResp {
    Ok {
        ok: bool,
        #[serde(rename = "startLine")]
        start_line: u32,
        lines: Vec<String>,
        #[serde(rename = "totalPhysicalLines")]
        total_physical_lines: u32,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocFullTextResp {
    Ok {
        ok: bool,
        text: String,
        #[serde(rename = "lineCount")]
        line_count: u32,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocReformatResp {
    Ok {
        ok: bool,
        #[serde(rename = "displayLineCount")]
        display_line_count: u32,
        #[serde(rename = "physicalLineCount")]
        physical_line_count: u32,
        #[serde(rename = "totalCharCount")]
        total_char_count: u64,
        chapters: Vec<ChapterItem>,
        #[serde(rename = "hasJsReplaceRules")]
        has_js_replace_rules: bool,
        #[serde(rename = "skippedJsRuleIds")]
        skipped_js_rule_ids: Vec<i64>,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocSearchResp {
    Ok {
        ok: bool,
        hits: Vec<SearchHit>,
        truncated: bool,
    },
    Err {
        ok: bool,
        error: String,
        #[serde(rename = "invalidRegex", skip_serializing_if = "Option::is_none")]
        invalid_regex: Option<bool>,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocHighlightResp {
    Ok { ok: bool, spans: Vec<HighlightSpan> },
    Err { ok: bool, error: String },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocMapLineResp {
    Ok {
        ok: bool,
        line: u32,
        #[serde(rename = "firstDisplayLine", skip_serializing_if = "Option::is_none")]
        first_display_line: Option<u32>,
        #[serde(rename = "lastDisplayLine", skip_serializing_if = "Option::is_none")]
        last_display_line: Option<u32>,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DocCloseResp {
    Ok { ok: bool, closed: bool },
    Err { ok: bool, error: String },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum NativeEpubConvertResp {
    Ok {
        ok: bool,
        #[serde(rename = "outputMdPath")]
        output_md_path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(rename = "imageCount")]
        image_count: usize,
        #[serde(rename = "chapterCount")]
        chapter_count: usize,
        #[serde(rename = "elapsedMs")]
        elapsed_ms: u64,
    },
    Err {
        ok: bool,
        error: String,
        #[serde(rename = "fallbackRecommended")]
        fallback_recommended: bool,
    },
}

// ---------- Pure testable execution helpers ----------

fn count_lf_lines(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    (text.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1) as u32
}

pub fn execute_doc_open(store: &DocumentStore, req: DocOpenReq) -> DocOpenResp {
    let options = req.options.unwrap_or_default().into_core();
    let res = if let Some(source_text) = req.source_text {
        store.open_text(source_text, options)
    } else if let Some(raw_path) = req.file_path {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return DocOpenResp::Err {
                ok: false,
                error: "filePath is empty".to_string(),
            };
        }
        store.open_file(&PathBuf::from(trimmed), options)
    } else {
        return DocOpenResp::Err {
            ok: false,
            error: "either filePath or sourceText is required".to_string(),
        };
    };

    match res {
        Ok(s) => DocOpenResp::Ok {
            ok: true,
            doc_id: s.doc_id,
            encoding: s.encoding,
            total_bytes: s.total_bytes,
            physical_line_count: s.physical_line_count,
            display_line_count: s.display_line_count,
            total_char_count: s.total_char_count,
            chapters: s.chapters,
            has_js_replace_rules: s.has_js_replace_rules,
            skipped_js_rule_ids: s.skipped_js_rule_ids,
        },
        Err(e) => DocOpenResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_get_slice(store: &DocumentStore, req: DocSliceReq) -> DocSliceResp {
    match store.get_display_slice(req.doc_id, req.start_line.max(1), req.line_count) {
        Ok(s) => DocSliceResp::Ok {
            ok: true,
            start_line: s.start_line,
            lines: s.lines,
            physical_lines: s.physical_lines,
            total_display_lines: s.total_display_lines,
            total_physical_lines: s.total_physical_lines,
        },
        Err(e) => DocSliceResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_get_physical_slice(
    store: &DocumentStore,
    req: DocSliceReq,
) -> DocPhysicalSliceResp {
    match store.get_physical_slice(req.doc_id, req.start_line.max(1), req.line_count) {
        Ok(s) => DocPhysicalSliceResp::Ok {
            ok: true,
            start_line: s.start_line,
            lines: s.lines,
            total_physical_lines: s.total_physical_lines,
        },
        Err(e) => DocPhysicalSliceResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_get_full_text(store: &DocumentStore, req: DocFullTextReq) -> DocFullTextResp {
    let is_display = req.mode.as_deref() == Some("display");
    let res = if is_display {
        store.get_full_display_text(req.doc_id)
    } else {
        store.get_full_physical_text(req.doc_id)
    };
    match res {
        Ok(text) => {
            let line_count = count_lf_lines(&text);
            DocFullTextResp::Ok {
                ok: true,
                text,
                line_count,
            }
        }
        Err(e) => DocFullTextResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_reformat(store: &DocumentStore, req: DocReformatReq) -> DocReformatResp {
    let options = req.options.unwrap_or_default().into_core();
    match store.reformat_document(req.doc_id, options) {
        Ok(s) => DocReformatResp::Ok {
            ok: true,
            display_line_count: s.display_line_count,
            physical_line_count: s.physical_line_count,
            total_char_count: s.total_char_count,
            chapters: s.chapters,
            has_js_replace_rules: s.has_js_replace_rules,
            skipped_js_rule_ids: s.skipped_js_rule_ids,
        },
        Err(e) => DocReformatResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_search(store: &DocumentStore, req: DocSearchReq) -> DocSearchResp {
    if req.query.is_empty() {
        return DocSearchResp::Ok {
            ok: true,
            hits: Vec::new(),
            truncated: false,
        };
    }
    let handle = match store.get_handle(req.doc_id) {
        Ok(h) => h,
        Err(e) => {
            return DocSearchResp::Err {
                ok: false,
                error: e.to_string(),
                invalid_regex: None,
            }
        }
    };
    let doc = match handle.read() {
        Ok(d) => d,
        Err(_) => {
            return DocSearchResp::Err {
                ok: false,
                error: "document lock poisoned".to_string(),
                invalid_regex: None,
            }
        }
    };
    let res = search_document(
        &doc,
        &SearchOptions {
            query: req.query,
            case_sensitive: req.case_sensitive.unwrap_or(false),
            whole_word: req.whole_word.unwrap_or(false),
            use_regex: req.use_regex.unwrap_or(false),
            edit_mode: req.edit_mode.unwrap_or(false),
            limit: req.limit,
        },
    );
    if res.invalid_regex {
        return DocSearchResp::Err {
            ok: false,
            error: res
                .error_message
                .unwrap_or_else(|| "invalid regular expression".to_string()),
            invalid_regex: Some(true),
        };
    }
    DocSearchResp::Ok {
        ok: true,
        hits: res.hits,
        truncated: res.truncated,
    }
}

fn to_highlight_terms(raw: Vec<DocHighlightTermDto>) -> Vec<HighlightTerm> {
    raw.into_iter()
        .filter(|t| !t.phrase.is_empty())
        .map(|t| HighlightTerm {
            phrase: t.phrase,
            color_index: t.color_index,
        })
        .collect()
}

pub fn execute_doc_highlight_slice(
    store: &DocumentStore,
    req: DocHighlightSliceReq,
) -> DocHighlightResp {
    let terms = to_highlight_terms(req.terms);
    if terms.is_empty() {
        return DocHighlightResp::Ok {
            ok: true,
            spans: Vec::new(),
        };
    }
    let start_line = req.start_line.or(req.start_line_number).unwrap_or(1).max(1);
    let matcher = match get_or_build_matcher(&terms) {
        Ok(m) => m,
        Err(e) => {
            return DocHighlightResp::Err {
                ok: false,
                error: e.to_string(),
            }
        }
    };

    if let Some(lines) = req.lines {
        let spans = matcher.highlight_lines(&lines, start_line);
        return DocHighlightResp::Ok { ok: true, spans };
    }

    let Some(doc_id) = req.doc_id else {
        return DocHighlightResp::Err {
            ok: false,
            error: "either docId or lines is required".to_string(),
        };
    };
    let line_count = req.line_count.unwrap_or(0);
    if line_count == 0 {
        return DocHighlightResp::Ok {
            ok: true,
            spans: Vec::new(),
        };
    }
    let handle = match store.get_handle(doc_id) {
        Ok(h) => h,
        Err(e) => {
            return DocHighlightResp::Err {
                ok: false,
                error: e.to_string(),
            }
        }
    };
    let doc = match handle.read() {
        Ok(d) => d,
        Err(_) => {
            return DocHighlightResp::Err {
                ok: false,
                error: "document lock poisoned".to_string(),
            }
        }
    };
    let spans = matcher.highlight_document_slice(
        &doc,
        start_line,
        line_count,
        req.edit_mode.unwrap_or(false),
    );
    DocHighlightResp::Ok { ok: true, spans }
}

pub fn execute_doc_highlight_lines(req: DocHighlightLinesReq) -> DocHighlightResp {
    let terms = to_highlight_terms(req.terms);
    if terms.is_empty() || req.lines.is_empty() {
        return DocHighlightResp::Ok {
            ok: true,
            spans: Vec::new(),
        };
    }
    match get_or_build_matcher(&terms) {
        Ok(matcher) => {
            let spans = matcher.highlight_lines(&req.lines, req.start_line_number.max(1));
            DocHighlightResp::Ok { ok: true, spans }
        }
        Err(e) => DocHighlightResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

pub fn execute_doc_map_line(store: &DocumentStore, req: DocMapLineReq) -> DocMapLineResp {
    let line = req.line.max(1);
    match req.direction.as_str() {
        "physicalToDisplay" => {
            match store.physical_to_display_line(req.doc_id, line, req.want_title.as_deref()) {
                Ok(m) => DocMapLineResp::Ok {
                    ok: true,
                    line: m.display_line,
                    first_display_line: Some(m.first_display_line),
                    last_display_line: Some(m.last_display_line),
                },
                Err(e) => DocMapLineResp::Err {
                    ok: false,
                    error: e.to_string(),
                },
            }
        }
        "displayToPhysical" => match store.display_to_physical_line(req.doc_id, line) {
            Ok(phys) => DocMapLineResp::Ok {
                ok: true,
                line: phys,
                first_display_line: None,
                last_display_line: None,
            },
            Err(e) => DocMapLineResp::Err {
                ok: false,
                error: e.to_string(),
            },
        },
        other => DocMapLineResp::Err {
            ok: false,
            error: format!("invalid mapLine direction: {other}"),
        },
    }
}

pub fn execute_epub_convert_native(req: NativeEpubConvertReq) -> NativeEpubConvertResp {
    let epub_path = req.epub_path.trim();
    let output_md_path = req.output_md_path.trim();
    let assets_dir = req.assets_dir.trim();
    if epub_path.is_empty() || output_md_path.is_empty() || assets_dir.is_empty() {
        return NativeEpubConvertResp::Err {
            ok: false,
            error: "epubPath, outputMdPath, and assetsDir are required".to_string(),
            fallback_recommended: true,
        };
    }
    let out_path = PathBuf::from(output_md_path);
    if let Some(parent) = out_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return NativeEpubConvertResp::Err {
                ok: false,
                error: e.to_string(),
                fallback_recommended: true,
            };
        }
    }
    let started = Instant::now();
    match convert_epub_file_to_markdown(
        &PathBuf::from(epub_path),
        &out_path,
        &PathBuf::from(assets_dir),
        &req.assets_rel_prefix,
    ) {
        Ok(res) => NativeEpubConvertResp::Ok {
            ok: true,
            output_md_path: res.output_md_path,
            title: res.metadata.title,
            author: res.metadata.author,
            image_count: res.image_count,
            chapter_count: res.chapter_count,
            elapsed_ms: res.elapsed_ms.max(started.elapsed().as_millis() as u64),
        },
        Err(error) => NativeEpubConvertResp::Err {
            ok: false,
            error,
            fallback_recommended: true,
        },
    }
}

// ---------- Tauri Commands ----------

#[tauri::command]
pub fn doc_status(state: State<'_, AppState>) -> DocStatusResp {
    let active_docs = state.doc_store.open_doc_ids().map(|v| v.len()).unwrap_or(0);
    DocStatusResp {
        available: true,
        epub_available: true,
        active_docs,
        version: CORE_VERSION.to_string(),
    }
}

#[tauri::command]
pub async fn doc_open(
    window: Window,
    state: State<'_, AppState>,
    req: DocOpenReq,
) -> Result<DocOpenResp, String> {
    let store = Arc::clone(&state.doc_store);
    let resp = tokio::task::spawn_blocking(move || execute_doc_open(&store, req))
        .await
        .map_err(|e| e.to_string())?;
    if let DocOpenResp::Ok { doc_id, .. } = &resp {
        state.track_doc(window.label(), *doc_id);
    }
    Ok(resp)
}

#[tauri::command]
pub fn doc_get_slice(state: State<'_, AppState>, req: DocSliceReq) -> DocSliceResp {
    execute_doc_get_slice(&state.doc_store, req)
}

#[tauri::command]
pub fn doc_get_physical_slice(
    state: State<'_, AppState>,
    req: DocSliceReq,
) -> DocPhysicalSliceResp {
    execute_doc_get_physical_slice(&state.doc_store, req)
}

#[tauri::command]
pub async fn doc_get_full_text(
    state: State<'_, AppState>,
    req: DocFullTextReq,
) -> Result<DocFullTextResp, String> {
    let store = Arc::clone(&state.doc_store);
    tokio::task::spawn_blocking(move || execute_doc_get_full_text(&store, req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn doc_reformat(
    state: State<'_, AppState>,
    req: DocReformatReq,
) -> Result<DocReformatResp, String> {
    let store = Arc::clone(&state.doc_store);
    tokio::task::spawn_blocking(move || execute_doc_reformat(&store, req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn doc_search(
    state: State<'_, AppState>,
    req: DocSearchReq,
) -> Result<DocSearchResp, String> {
    let store = Arc::clone(&state.doc_store);
    tokio::task::spawn_blocking(move || execute_doc_search(&store, req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn doc_highlight_slice(
    state: State<'_, AppState>,
    req: DocHighlightSliceReq,
) -> Result<DocHighlightResp, String> {
    let store = Arc::clone(&state.doc_store);
    tokio::task::spawn_blocking(move || execute_doc_highlight_slice(&store, req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn doc_highlight_lines(req: DocHighlightLinesReq) -> Result<DocHighlightResp, String> {
    tokio::task::spawn_blocking(move || execute_doc_highlight_lines(req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn doc_map_line(state: State<'_, AppState>, req: DocMapLineReq) -> DocMapLineResp {
    execute_doc_map_line(&state.doc_store, req)
}

#[tauri::command]
pub fn doc_close(state: State<'_, AppState>, doc_id: u64) -> DocCloseResp {
    state.untrack_doc(doc_id);
    match state.doc_store.close_document(doc_id) {
        Ok(closed) => DocCloseResp::Ok { ok: true, closed },
        Err(e) => DocCloseResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

#[tauri::command]
pub async fn epub_convert_native(
    req: NativeEpubConvertReq,
) -> Result<NativeEpubConvertResp, String> {
    tokio::task::spawn_blocking(move || execute_epub_convert_native(req))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn tauri_doc_commands_on_real_large_book() {
        let Ok(book_path) = std::env::var("COLORTXT_BENCH_BOOK") else {
            return;
        };
        if !Path::new(&book_path).exists() {
            return;
        }
        let store = DocumentStore::new();
        let opened = execute_doc_open(
            &store,
            DocOpenReq {
                file_path: Some(book_path),
                source_text: None,
                options: Some(DocFormatOptionsDto::default()),
            },
        );
        let doc_id = match opened {
            DocOpenResp::Ok {
                ok,
                doc_id,
                encoding,
                physical_line_count,
                display_line_count,
                total_char_count,
                chapters,
                ..
            } => {
                assert!(ok);
                assert_eq!(encoding, "utf8");
                assert_eq!(physical_line_count, 387_621);
                assert_eq!(display_line_count, 387_621);
                assert_eq!(total_char_count, 7_869_404);
                assert_eq!(chapters.len(), 2_101);
                doc_id
            }
            DocOpenResp::Err { error, .. } => panic!("open failed: {error}"),
        };

        // Slice 800 lines
        match execute_doc_get_slice(
            &store,
            DocSliceReq {
                doc_id,
                start_line: 1,
                line_count: 800,
            },
        ) {
            DocSliceResp::Ok { ok, lines, .. } => {
                assert!(ok);
                assert_eq!(lines.len(), 800);
                assert_eq!(lines[8], "序章 大荒");
            }
            DocSliceResp::Err { error, .. } => panic!("slice failed: {error}"),
        }

        // Search
        match execute_doc_search(
            &store,
            DocSearchReq {
                doc_id,
                query: "荒天帝".to_string(),
                case_sensitive: Some(false),
                whole_word: Some(false),
                use_regex: Some(false),
                edit_mode: Some(false),
                limit: Some(20_000),
            },
        ) {
            DocSearchResp::Ok { ok, hits, .. } => {
                assert!(ok);
                assert_eq!(hits.len(), 56);
                assert_eq!(hits[0].display_line, 308_653);
            }
            DocSearchResp::Err { error, .. } => panic!("search failed: {error}"),
        }

        // Highlight
        match execute_doc_highlight_slice(
            &store,
            DocHighlightSliceReq {
                doc_id: Some(doc_id),
                lines: None,
                start_line: Some(1),
                start_line_number: None,
                line_count: Some(800),
                terms: vec![DocHighlightTermDto {
                    phrase: "石村".to_string(),
                    color_index: 0,
                }],
                edit_mode: Some(false),
            },
        ) {
            DocHighlightResp::Ok { ok, spans } => {
                assert!(ok);
                assert!(!spans.is_empty());
            }
            DocHighlightResp::Err { error, .. } => panic!("highlight failed: {error}"),
        }

        // Reformat + mapLine
        match execute_doc_reformat(
            &store,
            DocReformatReq {
                doc_id,
                options: Some(DocFormatOptionsDto {
                    compress_blank_lines: Some(true),
                    chapter_title_blank_mode: Some("before2After1".to_string()),
                    lead_indent_full_width: Some(true),
                    ..Default::default()
                }),
            },
        ) {
            DocReformatResp::Ok {
                ok,
                display_line_count,
                chapters,
                ..
            } => {
                assert!(ok);
                assert_eq!(display_line_count, 199_223);
                assert_eq!(chapters.len(), 2_101);
            }
            DocReformatResp::Err { error, .. } => panic!("reformat failed: {error}"),
        }

        match execute_doc_map_line(
            &store,
            DocMapLineReq {
                doc_id,
                direction: "physicalToDisplay".to_string(),
                line: 9,
                want_title: None,
            },
        ) {
            DocMapLineResp::Ok { ok, line, .. } => {
                assert!(ok);
                assert_eq!(line, 6);
            }
            DocMapLineResp::Err { error, .. } => panic!("mapLine failed: {error}"),
        }

        assert!(store.close_document(doc_id).expect("close"));
    }

    #[test]
    fn tauri_epub_convert_native_command_on_synthetic_epub() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let epub_path = dir.path().join("sample.epub");
        let md_path = dir.path().join("out").join("sample.md");
        let assets_dir = dir.path().join("out").join("sample.Images");

        {
            let file = std::fs::File::create(&epub_path).expect("create epub");
            let mut zw = zip::ZipWriter::new(file);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            let deflated = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);

            zw.start_file("mimetype", stored).expect("mimetype");
            zw.write_all(b"application/epub+zip").expect("write mime");

            zw.start_file("META-INF/container.xml", deflated)
                .expect("container");
            zw.write_all(
                br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            )
            .expect("write container");

            zw.start_file("OEBPS/content.opf", deflated).expect("opf");
            zw.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>完美测试</dc:title><dc:creator>辰东</dc:creator><dc:language>zh-CN</dc:language></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#.as_bytes(),
            )
            .expect("write opf");

            zw.start_file("OEBPS/nav.xhtml", deflated).expect("nav");
            zw.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="ch1.xhtml">第一章 大荒</a></li></ol></nav></body></html>"#.as_bytes(),
            )
            .expect("write nav");

            zw.start_file("OEBPS/ch1.xhtml", deflated).expect("ch1");
            zw.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><body><h1>第一章 大荒</h1><p>石昊走出石村。</p></body></html>"#.as_bytes(),
            )
            .expect("write ch1");

            zw.finish().expect("finish zip");
        }

        match execute_epub_convert_native(NativeEpubConvertReq {
            epub_path: epub_path.to_string_lossy().into_owned(),
            output_md_path: md_path.to_string_lossy().into_owned(),
            assets_dir: assets_dir.to_string_lossy().into_owned(),
            assets_rel_prefix: "sample.Images".to_string(),
        }) {
            NativeEpubConvertResp::Ok {
                ok,
                title,
                author,
                chapter_count,
                ..
            } => {
                assert!(ok);
                assert_eq!(title.as_deref(), Some("完美测试"));
                assert_eq!(author.as_deref(), Some("辰东"));
                assert_eq!(chapter_count, 1);
                let md = std::fs::read_to_string(&md_path).expect("read md");
                assert!(md.contains("第一章 大荒"));
                assert!(md.contains("石昊走出石村"));
            }
            NativeEpubConvertResp::Err { error, .. } => panic!("epub convert failed: {error}"),
        }
    }
}
