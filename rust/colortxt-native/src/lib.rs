#![deny(clippy::all)]

use std::path::PathBuf;
use std::sync::OnceLock;

use colortxt_core::chapter::{ChapterItem, ChapterRuleInput};
use colortxt_core::document::{
    ChapterTitleBlankMode, DocumentFormatOptions, DocumentStore, OpenDocSummary, ReformatSummary,
};
use colortxt_core::encoding::{
    decode_bytes as core_decode_bytes, decode_http_body as core_decode_http_body,
    detect_encoding_from_sample as core_detect_sample, detect_file_encoding as core_detect_file,
};
use colortxt_core::highlight::{get_or_build_matcher, HighlightSpan, HighlightTerm};
use colortxt_core::replace::{apply_replace_rules_standalone, ReplaceRuleInput, WidthConvertMode};
use colortxt_core::search::{search_document as core_search_document, SearchOptions, SearchResult};
use colortxt_core::{CoreError, CORE_VERSION};
use colortxt_epub::{convert_epub_file_to_markdown, EpubConvertResult};
use napi::bindgen_prelude::{AsyncTask, Buffer};
use napi::{Env, Error, Result, Status, Task};
use napi_derive::napi;

fn global_store() -> &'static DocumentStore {
    static STORE: OnceLock<DocumentStore> = OnceLock::new();
    STORE.get_or_init(DocumentStore::new)
}

fn map_core_err(err: CoreError) -> Error {
    Error::new(Status::GenericFailure, err.to_string())
}

// ---------- JS <-> Rust DTOs ----------

#[napi(object)]
pub struct JsDecodeHttpOptions {
    pub charset: Option<String>,
    pub content_type: Option<String>,
    pub locale: Option<String>,
}

#[napi(object)]
pub struct JsChapterRuleInput {
    pub pattern: String,
    pub enabled: Option<bool>,
}

#[napi(object)]
pub struct JsReplaceRuleInput {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub pattern: String,
    pub replacement: Option<String>,
    pub scope: Option<String>,
    pub scope_title: Option<bool>,
    pub scope_content: Option<bool>,
    pub exclude_scope: Option<String>,
    pub is_enabled: Option<bool>,
    pub is_regex: Option<bool>,
    pub timeout_millisecond: Option<i64>,
    pub order: Option<i64>,
}

impl From<JsReplaceRuleInput> for ReplaceRuleInput {
    fn from(r: JsReplaceRuleInput) -> Self {
        Self {
            id: r.id.unwrap_or(0),
            name: r.name.unwrap_or_default(),
            pattern: r.pattern,
            replacement: r.replacement.unwrap_or_default(),
            scope: r.scope,
            scope_title: r.scope_title.unwrap_or(false),
            scope_content: r.scope_content.unwrap_or(true),
            exclude_scope: r.exclude_scope,
            is_enabled: r.is_enabled.unwrap_or(true),
            is_regex: r.is_regex.unwrap_or(true),
        }
    }
}

#[napi(object)]
pub struct JsDocumentFormatOptions {
    pub encoding: Option<String>,
    pub locale: Option<String>,
    pub compress_blank_lines: Option<bool>,
    pub compress_blank_keep_one_blank: Option<bool>,
    pub chapter_title_blank_mode: Option<String>,
    pub lead_indent_full_width: Option<bool>,
    pub min_char_count: Option<u32>,
    pub skip_blanks_before_first_chapter_title: Option<bool>,
    pub chapter_rule_patterns: Option<Vec<String>>,
    pub chapter_rules: Option<Vec<JsChapterRuleInput>>,
    pub replace_rules: Option<Vec<JsReplaceRuleInput>>,
    pub replace_rule_book_name: Option<String>,
    pub replace_rule_book_origin: Option<String>,
    pub letter_convert: Option<String>,
    pub digit_convert: Option<String>,
}

fn into_core_format_options(opts: Option<JsDocumentFormatOptions>) -> DocumentFormatOptions {
    let Some(o) = opts else {
        return DocumentFormatOptions::default();
    };
    DocumentFormatOptions {
        encoding: o.encoding,
        locale: o.locale,
        compress_blank_lines: o.compress_blank_lines.unwrap_or(false),
        compress_blank_keep_one_blank: o.compress_blank_keep_one_blank.unwrap_or(false),
        chapter_title_blank_mode: ChapterTitleBlankMode::parse_str(
            o.chapter_title_blank_mode.as_deref(),
        ),
        lead_indent_full_width: o.lead_indent_full_width.unwrap_or(false),
        min_char_count: o.min_char_count.unwrap_or(0),
        skip_blanks_before_first_chapter_title: o
            .skip_blanks_before_first_chapter_title
            .unwrap_or(false),
        chapter_rule_patterns: o.chapter_rule_patterns,
        chapter_rules: o.chapter_rules.map(|list| {
            list.into_iter()
                .map(|r| ChapterRuleInput {
                    pattern: r.pattern,
                    enabled: r.enabled.unwrap_or(true),
                })
                .collect()
        }),
        replace_rules: o
            .replace_rules
            .map(|list| list.into_iter().map(ReplaceRuleInput::from).collect()),
        replace_rule_book_name: o.replace_rule_book_name,
        replace_rule_book_origin: o.replace_rule_book_origin,
        letter_convert: WidthConvertMode::parse_str(o.letter_convert.as_deref()),
        digit_convert: WidthConvertMode::parse_str(o.digit_convert.as_deref()),
    }
}

#[napi(object)]
pub struct JsChapterInfo {
    pub title: String,
    pub line_number: u32,
    pub physical_line: u32,
    pub char_count: u32,
    pub heading_level: Option<u32>,
}

impl From<ChapterItem> for JsChapterInfo {
    fn from(c: ChapterItem) -> Self {
        Self {
            title: c.title,
            line_number: c.line_number,
            physical_line: c.physical_line,
            char_count: c.char_count,
            heading_level: c.heading_level,
        }
    }
}

#[napi(object)]
pub struct JsOpenDocumentResult {
    pub doc_id: u32,
    pub encoding: String,
    pub total_bytes: i64,
    pub physical_line_count: u32,
    pub display_line_count: u32,
    pub total_char_count: i64,
    pub chapters: Vec<JsChapterInfo>,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

impl From<OpenDocSummary> for JsOpenDocumentResult {
    fn from(s: OpenDocSummary) -> Self {
        Self {
            doc_id: s.doc_id as u32,
            encoding: s.encoding,
            total_bytes: s.total_bytes as i64,
            physical_line_count: s.physical_line_count,
            display_line_count: s.display_line_count,
            total_char_count: s.total_char_count as i64,
            chapters: s.chapters.into_iter().map(JsChapterInfo::from).collect(),
            has_js_replace_rules: s.has_js_replace_rules,
            skipped_js_rule_ids: s.skipped_js_rule_ids,
        }
    }
}

#[napi(object)]
pub struct JsReformatDocumentResult {
    pub doc_id: u32,
    pub physical_line_count: u32,
    pub display_line_count: u32,
    pub total_char_count: i64,
    pub chapters: Vec<JsChapterInfo>,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

impl From<ReformatSummary> for JsReformatDocumentResult {
    fn from(s: ReformatSummary) -> Self {
        Self {
            doc_id: s.doc_id as u32,
            physical_line_count: s.physical_line_count,
            display_line_count: s.display_line_count,
            total_char_count: s.total_char_count as i64,
            chapters: s.chapters.into_iter().map(JsChapterInfo::from).collect(),
            has_js_replace_rules: s.has_js_replace_rules,
            skipped_js_rule_ids: s.skipped_js_rule_ids,
        }
    }
}

#[napi(object)]
pub struct JsDocumentSliceResult {
    pub start_line: u32,
    pub lines: Vec<String>,
    pub physical_lines: Vec<u32>,
    pub total_lines: u32,
    pub total_physical_lines: u32,
}

#[napi(object)]
pub struct JsPhysicalSliceResult {
    pub start_line: u32,
    pub lines: Vec<String>,
    pub total_physical_lines: u32,
}

#[napi(object)]
pub struct JsLineMapResult {
    pub physical_line: u32,
    pub display_line: u32,
    pub first_display_line: u32,
    pub last_display_line: u32,
}

#[napi(object)]
pub struct JsDocStoreStatus {
    pub open_doc_count: u32,
    pub open_doc_ids: Vec<u32>,
    pub native_version: String,
    pub epub_supported: bool,
}

#[napi(object)]
pub struct JsSearchOptions {
    pub query: String,
    pub case_sensitive: Option<bool>,
    pub whole_word: Option<bool>,
    pub use_regex: Option<bool>,
    pub edit_mode: Option<bool>,
    pub limit: Option<u32>,
}

#[napi(object)]
pub struct JsSearchHit {
    pub physical_line: u32,
    pub display_line: u32,
    pub text: String,
    pub start: u32,
    pub end: u32,
    pub physical_start_column: u32,
}

#[napi(object)]
pub struct JsSearchResult {
    pub hits: Vec<JsSearchHit>,
    pub truncated: bool,
    pub invalid_regex: bool,
    pub error_message: Option<String>,
}

impl From<SearchResult> for JsSearchResult {
    fn from(r: SearchResult) -> Self {
        Self {
            hits: r
                .hits
                .into_iter()
                .map(|h| JsSearchHit {
                    physical_line: h.physical_line,
                    display_line: h.display_line,
                    text: h.text,
                    start: h.start,
                    end: h.end,
                    physical_start_column: h.physical_start_column,
                })
                .collect(),
            truncated: r.truncated,
            invalid_regex: r.invalid_regex,
            error_message: r.error_message,
        }
    }
}

#[napi(object)]
pub struct JsHighlightTerm {
    pub phrase: String,
    pub color_index: u32,
}

#[napi(object)]
pub struct JsHighlightSpan {
    pub start_column: u32,
    pub end_column: u32,
    pub color_index: u32,
}

#[napi(object)]
pub struct JsHighlightLineSpans {
    pub line_number: u32,
    pub spans: Vec<JsHighlightSpan>,
}

#[napi(object)]
pub struct JsApplyReplaceRulesResult {
    pub text: String,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

fn group_highlight_spans(spans: Vec<HighlightSpan>) -> Vec<JsHighlightLineSpans> {
    let mut grouped: Vec<JsHighlightLineSpans> = Vec::new();
    for s in spans {
        let item = JsHighlightSpan {
            start_column: s.start_column,
            end_column: s.end_column,
            color_index: s.color_index,
        };
        if let Some(last) = grouped.last_mut() {
            if last.line_number == s.line_number {
                last.spans.push(item);
                continue;
            }
        }
        grouped.push(JsHighlightLineSpans {
            line_number: s.line_number,
            spans: vec![item],
        });
    }
    grouped
}

// ---------- 1. Encoding APIs ----------

#[napi]
pub fn detect_encoding_from_sample(sample: Buffer, locale: Option<String>) -> String {
    core_detect_sample(sample.as_ref(), locale.as_deref())
}

pub struct DetectFileEncodingTask {
    file_path: PathBuf,
    locale: Option<String>,
}

impl Task for DetectFileEncodingTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        core_detect_file(&self.file_path, self.locale.as_deref()).map_err(map_core_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub fn detect_text_file_encoding(
    file_path: String,
    locale: Option<String>,
) -> AsyncTask<DetectFileEncodingTask> {
    AsyncTask::new(DetectFileEncodingTask {
        file_path: PathBuf::from(file_path),
        locale,
    })
}

#[napi]
pub fn decode_bytes(raw: Buffer, encoding: String) -> String {
    core_decode_bytes(raw.as_ref(), &encoding)
}

#[napi]
pub fn decode_http_response_body(raw: Buffer, opts: Option<JsDecodeHttpOptions>) -> String {
    let (charset, content_type, locale) = match opts {
        Some(o) => (o.charset, o.content_type, o.locale),
        None => (None, None, None),
    };
    core_decode_http_body(
        raw.as_ref(),
        charset.as_deref(),
        content_type.as_deref(),
        locale.as_deref(),
    )
}

// ---------- 2. Document Store APIs ----------

pub struct OpenDocumentTask {
    file_path: PathBuf,
    options: DocumentFormatOptions,
}

impl Task for OpenDocumentTask {
    type Output = OpenDocSummary;
    type JsValue = JsOpenDocumentResult;

    fn compute(&mut self) -> Result<Self::Output> {
        global_store()
            .open_file(&self.file_path, self.options.clone())
            .map_err(map_core_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(JsOpenDocumentResult::from(output))
    }
}

#[napi]
pub fn open_document(
    file_path: String,
    options: Option<JsDocumentFormatOptions>,
) -> AsyncTask<OpenDocumentTask> {
    AsyncTask::new(OpenDocumentTask {
        file_path: PathBuf::from(file_path),
        options: into_core_format_options(options),
    })
}

pub struct OpenDocumentFromTextTask {
    text: String,
    options: DocumentFormatOptions,
}

impl Task for OpenDocumentFromTextTask {
    type Output = OpenDocSummary;
    type JsValue = JsOpenDocumentResult;

    fn compute(&mut self) -> Result<Self::Output> {
        let text = std::mem::take(&mut self.text);
        global_store()
            .open_text(text, self.options.clone())
            .map_err(map_core_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(JsOpenDocumentResult::from(output))
    }
}

#[napi]
pub fn open_document_from_text(
    text: String,
    options: Option<JsDocumentFormatOptions>,
) -> AsyncTask<OpenDocumentFromTextTask> {
    AsyncTask::new(OpenDocumentFromTextTask {
        text,
        options: into_core_format_options(options),
    })
}

pub struct ReformatDocumentTask {
    doc_id: u64,
    options: DocumentFormatOptions,
}

impl Task for ReformatDocumentTask {
    type Output = ReformatSummary;
    type JsValue = JsReformatDocumentResult;

    fn compute(&mut self) -> Result<Self::Output> {
        global_store()
            .reformat_document(self.doc_id, self.options.clone())
            .map_err(map_core_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(JsReformatDocumentResult::from(output))
    }
}

#[napi]
pub fn reformat_document(
    doc_id: u32,
    options: Option<JsDocumentFormatOptions>,
) -> AsyncTask<ReformatDocumentTask> {
    AsyncTask::new(ReformatDocumentTask {
        doc_id: u64::from(doc_id),
        options: into_core_format_options(options),
    })
}

#[napi]
pub fn get_display_slice(
    doc_id: u32,
    start_line: u32,
    line_count: u32,
) -> Result<JsDocumentSliceResult> {
    let res = global_store()
        .get_display_slice(u64::from(doc_id), start_line, line_count)
        .map_err(map_core_err)?;
    Ok(JsDocumentSliceResult {
        start_line: res.start_line,
        lines: res.lines,
        physical_lines: res.physical_lines,
        total_lines: res.total_display_lines,
        total_physical_lines: res.total_physical_lines,
    })
}

#[napi]
pub fn get_physical_slice(
    doc_id: u32,
    start_line: u32,
    line_count: u32,
) -> Result<JsPhysicalSliceResult> {
    let res = global_store()
        .get_physical_slice(u64::from(doc_id), start_line, line_count)
        .map_err(map_core_err)?;
    Ok(JsPhysicalSliceResult {
        start_line: res.start_line,
        lines: res.lines,
        total_physical_lines: res.total_physical_lines,
    })
}

pub struct GetFullTextTask {
    doc_id: u64,
    physical: bool,
}

impl Task for GetFullTextTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        if self.physical {
            global_store()
                .get_full_physical_text(self.doc_id)
                .map_err(map_core_err)
        } else {
            global_store()
                .get_full_display_text(self.doc_id)
                .map_err(map_core_err)
        }
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub fn get_full_display_text(doc_id: u32) -> AsyncTask<GetFullTextTask> {
    AsyncTask::new(GetFullTextTask {
        doc_id: u64::from(doc_id),
        physical: false,
    })
}

#[napi]
pub fn get_full_physical_text(doc_id: u32) -> AsyncTask<GetFullTextTask> {
    AsyncTask::new(GetFullTextTask {
        doc_id: u64::from(doc_id),
        physical: true,
    })
}

#[napi]
pub fn map_physical_to_display(
    doc_id: u32,
    physical_line: u32,
    want_title: Option<String>,
) -> Result<JsLineMapResult> {
    let res = global_store()
        .physical_to_display_line(u64::from(doc_id), physical_line, want_title.as_deref())
        .map_err(map_core_err)?;
    Ok(JsLineMapResult {
        physical_line: res.physical_line,
        display_line: res.display_line,
        first_display_line: res.first_display_line,
        last_display_line: res.last_display_line,
    })
}

#[napi]
pub fn map_display_to_physical(doc_id: u32, display_line: u32) -> Result<u32> {
    global_store()
        .display_to_physical_line(u64::from(doc_id), display_line)
        .map_err(map_core_err)
}

#[napi]
pub fn close_document(doc_id: u32) -> Result<bool> {
    global_store()
        .close_document(u64::from(doc_id))
        .map_err(map_core_err)
}

#[napi]
pub fn get_doc_store_status() -> Result<JsDocStoreStatus> {
    let ids = global_store().open_doc_ids().map_err(map_core_err)?;
    Ok(JsDocStoreStatus {
        open_doc_count: ids.len() as u32,
        open_doc_ids: ids.into_iter().map(|id| id as u32).collect(),
        native_version: CORE_VERSION.to_string(),
        epub_supported: true,
    })
}

// ---------- 3. Parallel Search API ----------

pub struct SearchDocumentTask {
    doc_id: u64,
    options: SearchOptions,
}

impl Task for SearchDocumentTask {
    type Output = SearchResult;
    type JsValue = JsSearchResult;

    fn compute(&mut self) -> Result<Self::Output> {
        let handle = global_store()
            .get_handle(self.doc_id)
            .map_err(map_core_err)?;
        let doc = handle
            .read()
            .map_err(|_| map_core_err(CoreError::LockPoisoned))?;
        Ok(core_search_document(&doc, &self.options))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(JsSearchResult::from(output))
    }
}

#[napi]
pub fn search_document(doc_id: u32, options: JsSearchOptions) -> AsyncTask<SearchDocumentTask> {
    AsyncTask::new(SearchDocumentTask {
        doc_id: u64::from(doc_id),
        options: SearchOptions {
            query: options.query,
            case_sensitive: options.case_sensitive.unwrap_or(false),
            whole_word: options.whole_word.unwrap_or(false),
            use_regex: options.use_regex.unwrap_or(false),
            edit_mode: options.edit_mode.unwrap_or(false),
            limit: options.limit,
        },
    })
}

// ---------- 4. Aho-Corasick Highlight APIs ----------

pub struct HighlightSliceTask {
    doc_id: u64,
    start_line: u32,
    line_count: u32,
    terms: Vec<HighlightTerm>,
    edit_mode: bool,
}

impl Task for HighlightSliceTask {
    type Output = Vec<HighlightSpan>;
    type JsValue = Vec<JsHighlightLineSpans>;

    fn compute(&mut self) -> Result<Self::Output> {
        if self.terms.is_empty() || self.line_count == 0 {
            return Ok(Vec::new());
        }
        let matcher = get_or_build_matcher(&self.terms).map_err(map_core_err)?;
        let handle = global_store()
            .get_handle(self.doc_id)
            .map_err(map_core_err)?;
        let doc = handle
            .read()
            .map_err(|_| map_core_err(CoreError::LockPoisoned))?;
        Ok(
            matcher.highlight_document_slice(
                &doc,
                self.start_line,
                self.line_count,
                self.edit_mode,
            ),
        )
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(group_highlight_spans(output))
    }
}

#[napi]
pub fn highlight_document_slice(
    doc_id: u32,
    start_line: u32,
    line_count: u32,
    terms: Vec<JsHighlightTerm>,
    edit_mode: Option<bool>,
) -> AsyncTask<HighlightSliceTask> {
    let core_terms = terms
        .into_iter()
        .map(|t| HighlightTerm {
            phrase: t.phrase,
            color_index: t.color_index,
        })
        .collect();
    AsyncTask::new(HighlightSliceTask {
        doc_id: u64::from(doc_id),
        start_line,
        line_count,
        terms: core_terms,
        edit_mode: edit_mode.unwrap_or(false),
    })
}

#[napi]
pub fn highlight_lines(
    lines: Vec<String>,
    start_line_number: u32,
    terms: Vec<JsHighlightTerm>,
) -> Result<Vec<JsHighlightLineSpans>> {
    if terms.is_empty() || lines.is_empty() {
        return Ok(Vec::new());
    }
    let core_terms: Vec<HighlightTerm> = terms
        .into_iter()
        .map(|t| HighlightTerm {
            phrase: t.phrase,
            color_index: t.color_index,
        })
        .collect();
    let matcher = get_or_build_matcher(&core_terms).map_err(map_core_err)?;
    let spans = matcher.highlight_lines(&lines, start_line_number);
    Ok(group_highlight_spans(spans))
}

// ---------- 5. Standalone Replace Rules API ----------

#[napi]
pub fn apply_replace_rules(
    text: String,
    rules: Vec<JsReplaceRuleInput>,
    book_name: Option<String>,
    book_origin: Option<String>,
) -> JsApplyReplaceRulesResult {
    let core_rules: Vec<ReplaceRuleInput> = rules.into_iter().map(ReplaceRuleInput::from).collect();
    let res = apply_replace_rules_standalone(
        &text,
        &core_rules,
        book_name.as_deref().unwrap_or(""),
        book_origin.as_deref().unwrap_or(""),
    );
    JsApplyReplaceRulesResult {
        text: res.text,
        has_js_replace_rules: res.has_js_replace_rules,
        skipped_js_rule_ids: res.skipped_js_rule_ids,
    }
}

// ---------- 6. Native EPUB-to-Markdown Conversion API ----------

#[napi(object)]
pub struct JsEpubConvertResult {
    pub output_md_path: String,
    pub assets_dir: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub language: Option<String>,
    pub cover_image: Option<String>,
    pub markdown_bytes: i64,
    pub line_count: u32,
    pub spine_count: u32,
    pub chapter_count: u32,
    pub image_count: u32,
    pub extracted_images: Vec<String>,
    pub elapsed_ms: f64,
}

impl From<EpubConvertResult> for JsEpubConvertResult {
    fn from(r: EpubConvertResult) -> Self {
        Self {
            output_md_path: r.output_md_path,
            assets_dir: r.assets_dir,
            title: r.metadata.title,
            author: r.metadata.author,
            language: r.metadata.language,
            cover_image: r.metadata.cover_image,
            markdown_bytes: r.markdown_bytes as i64,
            line_count: r.line_count as u32,
            spine_count: r.spine_count as u32,
            chapter_count: r.chapter_count as u32,
            image_count: r.image_count as u32,
            extracted_images: r.extracted_images,
            elapsed_ms: r.elapsed_ms as f64,
        }
    }
}

pub struct ConvertEpubTask {
    epub_path: PathBuf,
    output_md_path: PathBuf,
    assets_dir: PathBuf,
    assets_rel_prefix: String,
}

impl Task for ConvertEpubTask {
    type Output = EpubConvertResult;
    type JsValue = JsEpubConvertResult;

    fn compute(&mut self) -> Result<Self::Output> {
        convert_epub_file_to_markdown(
            &self.epub_path,
            &self.output_md_path,
            &self.assets_dir,
            &self.assets_rel_prefix,
        )
        .map_err(|msg| Error::new(Status::GenericFailure, msg))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(JsEpubConvertResult::from(output))
    }
}

#[napi]
pub fn convert_epub_to_markdown_native(
    epub_path: String,
    output_md_path: String,
    assets_dir: String,
    assets_rel_prefix: String,
) -> AsyncTask<ConvertEpubTask> {
    AsyncTask::new(ConvertEpubTask {
        epub_path: PathBuf::from(epub_path),
        output_md_path: PathBuf::from(output_md_path),
        assets_dir: PathBuf::from(assets_dir),
        assets_rel_prefix,
    })
}
