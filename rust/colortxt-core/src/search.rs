use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use memchr::memmem;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chapter::display_offset_to_physical_offset;
use crate::document::{Document, LineSpan};
use crate::regex_util::CompiledRegex;
use crate::utf16::advance_utf16_offset;

pub const DEFAULT_SEARCH_LIMIT: usize = 20_000;
const WAVE_LINES: usize = 8_192;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    pub query: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub use_regex: bool,
    #[serde(default)]
    pub edit_mode: bool,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub physical_line: u32,
    pub display_line: u32,
    pub text: String,
    /// 0-based UTF-16 start offset in `text` (matches JS `string.indexOf`).
    pub start: u32,
    /// 0-based UTF-16 exclusive end offset in `text`.
    pub end: u32,
    /// 1-based UTF-16 start column in the source physical line.
    pub physical_start_column: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub truncated: bool,
    pub invalid_regex: bool,
    pub error_message: Option<String>,
}

#[inline]
fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Exact port of `isWholeWordBoundary` in `useAppSidebarSearch.ts` (`/[0-9A-Za-z_]/`).
#[inline]
fn is_whole_word_boundary_utf8(line: &str, byte_start: usize, byte_end: usize) -> bool {
    let bytes = line.as_bytes();
    let left_ok = byte_start == 0 || !is_ascii_word_byte(bytes[byte_start - 1]);
    let right_ok = byte_end >= bytes.len() || !is_ascii_word_byte(bytes[byte_end]);
    left_ok && right_ok
}

#[inline]
fn is_whole_word_boundary_chars(chars: &[char], char_start: usize, char_end: usize) -> bool {
    let left_ok = char_start == 0 || !is_ascii_word_char(chars[char_start - 1]);
    let right_ok = char_end >= chars.len() || !is_ascii_word_char(chars[char_end]);
    left_ok && right_ok
}

#[inline]
fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

enum SearchEngine {
    /// Exact UTF-8 byte search (used for case-sensitive OR caseless queries like CJK).
    ExactMemmem {
        finder: Box<memmem::Finder<'static>>,
        needle_len: usize,
    },
    /// ASCII case-insensitive search via Aho-Corasick.
    AsciiCaseInsensitive {
        ac: AhoCorasick,
        lower_query: String,
    },
    /// General Unicode case-insensitive search (for non-ASCII cased scripts like Latin-Ext/Cyrillic/Greek).
    UnicodeCaseInsensitive { lower_query: String },
    /// Compiled regular expression (standard `regex` or `fancy-regex`).
    Regex(CompiledRegex),
}

fn has_special_ascii_folding_char(s: &str) -> bool {
    // Characters outside ASCII that fold to ASCII under JS `toLowerCase()`
    s.contains('\u{212A}') || s.contains('\u{0130}')
}

impl SearchEngine {
    fn build(options: &SearchOptions) -> Result<Self, String> {
        if options.use_regex {
            let re = CompiledRegex::compile(&options.query, !options.case_sensitive)?;
            return Ok(Self::Regex(re));
        }

        let has_cased_char = options
            .query
            .chars()
            .any(|c| c.is_uppercase() || c.is_lowercase());
        if options.case_sensitive || !has_cased_char {
            let bytes = options.query.as_bytes();
            return Ok(Self::ExactMemmem {
                finder: Box::new(memmem::Finder::new(bytes).into_owned()),
                needle_len: bytes.len(),
            });
        }

        let lower_query = options.query.to_lowercase();
        if options.query.is_ascii() {
            let ac = AhoCorasickBuilder::new()
                .ascii_case_insensitive(true)
                .match_kind(MatchKind::LeftmostFirst)
                .build([options.query.as_str()])
                .map_err(|e| e.to_string())?;
            return Ok(Self::AsciiCaseInsensitive { ac, lower_query });
        }

        Ok(Self::UnicodeCaseInsensitive { lower_query })
    }

    /// Find all non-overlapping UTF-16 ranges `(start_utf16, end_utf16)` on `line`.
    fn find_utf16_ranges(&self, line: &str, whole_word: bool) -> Vec<(u32, u32)> {
        if line.is_empty() {
            return Vec::new();
        }
        match self {
            Self::ExactMemmem { finder, needle_len } => {
                if *needle_len == 0 || line.len() < *needle_len {
                    return Vec::new();
                }
                let hay = line.as_bytes();
                let mut out = Vec::new();
                let mut from = 0usize;
                let mut prev_byte = 0usize;
                let mut prev_u16 = 0u32;

                while from <= hay.len().saturating_sub(*needle_len) {
                    let Some(rel) = finder.find(&hay[from..]) else {
                        break;
                    };
                    let start_b = from + rel;
                    let end_b = start_b + *needle_len;
                    if !whole_word || is_whole_word_boundary_utf8(line, start_b, end_b) {
                        let start_u16 = advance_utf16_offset(line, prev_byte, prev_u16, start_b);
                        let end_u16 = advance_utf16_offset(line, start_b, start_u16, end_b);
                        prev_byte = end_b;
                        prev_u16 = end_u16;
                        out.push((start_u16, end_u16));
                    }
                    from = end_b;
                }
                out
            }
            Self::AsciiCaseInsensitive { ac, lower_query } => {
                if !line.is_ascii() && has_special_ascii_folding_char(line) {
                    return find_unicode_ci_utf16_ranges(line, lower_query, whole_word);
                }
                let mut out = Vec::new();
                let mut prev_byte = 0usize;
                let mut prev_u16 = 0u32;
                for m in ac.find_iter(line) {
                    let start_b = m.start();
                    let end_b = m.end();
                    if !whole_word || is_whole_word_boundary_utf8(line, start_b, end_b) {
                        let start_u16 = advance_utf16_offset(line, prev_byte, prev_u16, start_b);
                        let end_u16 = advance_utf16_offset(line, start_b, start_u16, end_b);
                        prev_byte = end_b;
                        prev_u16 = end_u16;
                        out.push((start_u16, end_u16));
                    }
                }
                out
            }
            Self::UnicodeCaseInsensitive { lower_query } => {
                find_unicode_ci_utf16_ranges(line, lower_query, whole_word)
            }
            Self::Regex(re) => {
                let byte_ranges = re.find_all_non_empty(line);
                if byte_ranges.is_empty() {
                    return Vec::new();
                }
                let mut out = Vec::with_capacity(byte_ranges.len());
                let mut prev_byte = 0usize;
                let mut prev_u16 = 0u32;
                for (start_b, end_b) in byte_ranges {
                    if !whole_word || is_whole_word_boundary_utf8(line, start_b, end_b) {
                        let start_u16 = advance_utf16_offset(line, prev_byte, prev_u16, start_b);
                        let end_u16 = advance_utf16_offset(line, start_b, start_u16, end_b);
                        prev_byte = end_b;
                        prev_u16 = end_u16;
                        out.push((start_u16, end_u16));
                    }
                }
                out
            }
        }
    }
}

/// Exact Unicode case-insensitive search preserving UTF-16 offsets of the lowercased string
/// (matching JS `text.toLowerCase().indexOf(query.toLowerCase())`).
fn find_unicode_ci_utf16_ranges(
    line: &str,
    lower_query: &str,
    whole_word: bool,
) -> Vec<(u32, u32)> {
    if lower_query.is_empty() {
        return Vec::new();
    }
    let lowered = line.to_lowercase();
    let needle = lower_query.as_bytes();
    let hay = lowered.as_bytes();
    if hay.len() < needle.len() {
        return Vec::new();
    }
    let finder = memmem::Finder::new(needle);
    let orig_chars: Option<Vec<char>> = if whole_word {
        Some(line.chars().collect())
    } else {
        None
    };

    let mut out = Vec::new();
    let mut from = 0usize;
    let mut prev_byte = 0usize;
    let mut prev_u16 = 0u32;

    while from <= hay.len().saturating_sub(needle.len()) {
        let Some(rel) = finder.find(&hay[from..]) else {
            break;
        };
        let start_b = from + rel;
        let end_b = start_b + needle.len();
        let start_u16 = advance_utf16_offset(&lowered, prev_byte, prev_u16, start_b);
        let end_u16 = advance_utf16_offset(&lowered, start_b, start_u16, end_b);
        prev_byte = end_b;
        prev_u16 = end_u16;

        let boundary_ok = if let Some(ref chars) = orig_chars {
            let s_idx = (start_u16 as usize).min(chars.len());
            let e_idx = (end_u16 as usize).min(chars.len());
            is_whole_word_boundary_chars(chars, s_idx, e_idx)
        } else {
            true
        };
        if boundary_ok {
            out.push((start_u16, end_u16));
        }
        from = end_b;
    }
    out
}

/// Parallel wave-based full-text search over an in-memory `Document`.
/// Preserves exact deterministic line & match order and stops early once `limit` is reached.
pub fn search_document(doc: &Document, options: &SearchOptions) -> SearchResult {
    if options.query.is_empty() {
        return SearchResult {
            hits: Vec::new(),
            truncated: false,
            invalid_regex: false,
            error_message: None,
        };
    }

    let engine = match SearchEngine::build(options) {
        Ok(e) => e,
        Err(msg) => {
            return SearchResult {
                hits: Vec::new(),
                truncated: false,
                invalid_regex: options.use_regex,
                error_message: Some(msg),
            };
        }
    };

    let limit = options
        .limit
        .map(|v| v as usize)
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_SEARCH_LIMIT);

    let (text, spans): (&str, &[LineSpan]) = if options.edit_mode {
        (&doc.physical_text, &doc.physical_spans)
    } else {
        doc.display_text_and_spans()
    };

    let total_lines = spans.len();
    let need_col_map = !options.edit_mode && doc.options.lead_indent_full_width;
    let whole_word = options.whole_word;
    let edit_mode = options.edit_mode;

    let mut all_hits: Vec<SearchHit> = Vec::new();
    let mut truncated = false;

    let mut wave_start = 0usize;
    while wave_start < total_lines {
        let wave_end = (wave_start + WAVE_LINES).min(total_lines);
        let wave_spans = &spans[wave_start..wave_end];

        let wave_matches: Vec<(usize, Vec<(u32, u32)>)> = wave_spans
            .par_iter()
            .enumerate()
            .filter_map(|(offset, sp)| {
                let line_str = &text[sp.start..sp.end];
                let ranges = engine.find_utf16_ranges(line_str, whole_word);
                if ranges.is_empty() {
                    None
                } else {
                    Some((wave_start + offset, ranges))
                }
            })
            .collect();

        for (line_idx, ranges) in wave_matches {
            let line_1based = (line_idx + 1) as u32;
            let sp = spans[line_idx];
            let line_text = &text[sp.start..sp.end];
            let display_line = line_1based;
            let physical_line = if edit_mode {
                line_1based
            } else {
                doc.display_to_physical_line(line_1based)
            };

            let (phys_text_opt, exempt_title) = if need_col_map {
                let pt = doc.physical_line(physical_line);
                let exempt = doc.chapter_matcher.detect_title(pt).is_some();
                (Some(pt), exempt)
            } else {
                (None, false)
            };

            for (start_u16, end_u16) in ranges {
                if all_hits.len() >= limit {
                    truncated = true;
                    break;
                }
                let physical_start_column = if let Some(pt) = phys_text_opt {
                    display_offset_to_physical_offset(pt, start_u16, exempt_title) + 1
                } else {
                    start_u16 + 1
                };
                all_hits.push(SearchHit {
                    physical_line,
                    display_line,
                    text: line_text.to_string(),
                    start: start_u16,
                    end: end_u16,
                    physical_start_column,
                });
            }
            if truncated {
                break;
            }
        }

        if truncated {
            break;
        }
        wave_start = wave_end;
    }

    SearchResult {
        hits: all_hits,
        truncated,
        invalid_regex: false,
        error_message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocumentFormatOptions;

    #[test]
    fn plain_regex_whole_word_and_utf16_offsets() {
        let text = "Hello hello world_hello\n  😀石昊与石昊\n第一章 荒天帝";
        let doc = Document::from_decoded_text(
            text.to_string(),
            "utf8".to_string(),
            text.len() as u64,
            DocumentFormatOptions {
                lead_indent_full_width: true,
                ..Default::default()
            },
        )
        .expect("doc");

        // Case-insensitive whole-word search for "hello"
        let res = search_document(
            &doc,
            &SearchOptions {
                query: "hello".into(),
                case_sensitive: false,
                whole_word: true,
                use_regex: false,
                edit_mode: false,
                limit: None,
            },
        );
        assert_eq!(res.hits.len(), 2);
        // Line 1 display text has "　　Hello hello world_hello" (2-unit fullwidth indent)
        assert_eq!(res.hits[0].start, 2);
        assert_eq!(res.hits[0].end, 7);
        assert_eq!(res.hits[0].physical_start_column, 1);

        // Surrogate pair UTF-16 offsets: "　　😀石昊与石昊" -> indent(2) + 😀(2) = 4
        let cjk = search_document(
            &doc,
            &SearchOptions {
                query: "石昊".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: false,
                edit_mode: false,
                limit: None,
            },
        );
        assert_eq!(cjk.hits.len(), 2);
        assert_eq!(cjk.hits[0].start, 4);
        assert_eq!(cjk.hits[0].end, 6);
        assert_eq!(cjk.hits[1].start, 7);
        assert_eq!(cjk.hits[1].end, 9);

        // Regex search
        let re_res = search_document(
            &doc,
            &SearchOptions {
                query: "第.章".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
                edit_mode: false,
                limit: None,
            },
        );
        assert_eq!(re_res.hits.len(), 1);
        assert_eq!(re_res.hits[0].display_line, 3);
        assert_eq!(re_res.hits[0].start, 0);
        assert_eq!(re_res.hits[0].end, 3);

        // Invalid regex handled gracefully
        let bad = search_document(
            &doc,
            &SearchOptions {
                query: "[unclosed".into(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
                edit_mode: false,
                limit: None,
            },
        );
        assert!(bad.invalid_regex);
        assert!(bad.hits.is_empty());
    }
}
