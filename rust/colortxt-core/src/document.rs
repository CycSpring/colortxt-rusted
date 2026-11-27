use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use memchr::memchr2;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chapter::{
    apply_lead_indent_full_width, chapter_title_for_display, visible_reader_line_from_physical_raw,
    ChapterItem, ChapterMatcher, ChapterRuleInput,
};
use crate::encoding::{decode_bytes, detect_encoding_from_sample, SAMPLE_BYTES};
use crate::replace::{
    apply_replace_rules_to_display_text, apply_width_conversions, ReplaceRuleInput,
    WidthConvertMode,
};
use crate::utf16::{count_chars_for_line, js_trim, utf16_len};
use crate::{CoreError, CoreResult};

/// Compact UTF-8 byte span `[start, end)` inside a contiguous document buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSpan {
    pub start: usize,
    pub end: usize,
}

/// Exact port of `physicalLineStream.ts`:
/// `\r\n`, standalone `\r`, and standalone `\n` are each a single line break;
/// a trailing line break does not create an extra empty line; empty text produces 0 lines.
pub fn split_physical_lines(text: &str) -> Vec<LineSpan> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    // Estimate ~48 bytes/line to minimize reallocations.
    let mut spans = Vec::with_capacity((bytes.len() / 48).max(16));
    let mut line_start = 0usize;
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(rel) = memchr2(b'\n', b'\r', &bytes[pos..]) else {
            break;
        };
        let idx = pos + rel;
        spans.push(LineSpan {
            start: line_start,
            end: idx,
        });
        if bytes[idx] == b'\r' && idx + 1 < bytes.len() && bytes[idx + 1] == b'\n' {
            pos = idx + 2;
        } else {
            pos = idx + 1;
        }
        line_start = pos;
    }

    if line_start < bytes.len() {
        spans.push(LineSpan {
            start: line_start,
            end: bytes.len(),
        });
    }
    spans
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChapterTitleBlankMode {
    Before1,
    Before1After1,
    #[default]
    Before2After1,
}

impl ChapterTitleBlankMode {
    pub fn parse_str(s: Option<&str>) -> Self {
        match s.map(str::trim) {
            Some("before1") => Self::Before1,
            Some("before1After1") => Self::Before1After1,
            Some("before2After1") => Self::Before2After1,
            _ => Self::Before2After1,
        }
    }

    pub fn counts(self) -> (usize, usize) {
        match self {
            Self::Before1 => (1, 0),
            Self::Before1After1 => (1, 1),
            Self::Before2After1 => (2, 1),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentFormatOptions {
    pub encoding: Option<String>,
    pub locale: Option<String>,
    #[serde(default)]
    pub compress_blank_lines: bool,
    #[serde(default)]
    pub compress_blank_keep_one_blank: bool,
    #[serde(default)]
    pub chapter_title_blank_mode: ChapterTitleBlankMode,
    #[serde(default)]
    pub lead_indent_full_width: bool,
    #[serde(default)]
    pub min_char_count: u32,
    #[serde(default)]
    pub skip_blanks_before_first_chapter_title: bool,
    /// Optional explicit list of enabled regex patterns (aligned with `rustDocIpc.ts`).
    pub chapter_rule_patterns: Option<Vec<String>>,
    /// Optional structured chapter rules (`{ pattern, enabled }`).
    pub chapter_rules: Option<Vec<ChapterRuleInput>>,
    /// Optional replace rules (non-`@js:` rules applied in Rust; `@js:` rules flagged).
    pub replace_rules: Option<Vec<ReplaceRuleInput>>,
    pub replace_rule_book_name: Option<String>,
    pub replace_rule_book_origin: Option<String>,
    #[serde(default)]
    pub letter_convert: WidthConvertMode,
    #[serde(default)]
    pub digit_convert: WidthConvertMode,
}

impl DocumentFormatOptions {
    pub fn compile_chapter_matcher(&self) -> CoreResult<ChapterMatcher> {
        if let Some(patterns) = &self.chapter_rule_patterns {
            if !patterns.is_empty() {
                return ChapterMatcher::from_patterns(patterns);
            }
        }
        if let Some(rules) = &self.chapter_rules {
            if !rules.is_empty() {
                return ChapterMatcher::from_rules(rules);
            }
        }
        ChapterMatcher::builtin_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDocSummary {
    pub doc_id: u64,
    pub encoding: String,
    pub total_bytes: u64,
    pub physical_line_count: u32,
    pub display_line_count: u32,
    /// UTF-16 length of full display text joined by `\n` (matches JS `displayText.length`).
    pub total_char_count: u64,
    pub chapters: Vec<ChapterItem>,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReformatSummary {
    pub doc_id: u64,
    pub physical_line_count: u32,
    pub display_line_count: u32,
    pub total_char_count: u64,
    pub chapters: Vec<ChapterItem>,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplaySliceResult {
    pub start_line: u32,
    pub lines: Vec<String>,
    pub physical_lines: Vec<u32>,
    pub total_display_lines: u32,
    pub total_physical_lines: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhysicalSliceResult {
    pub start_line: u32,
    pub lines: Vec<String>,
    pub total_physical_lines: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineMapResult {
    pub physical_line: u32,
    pub display_line: u32,
    pub first_display_line: u32,
    pub last_display_line: u32,
}

enum DisplayStorage {
    /// Zero-copy fast path: display lines are identical to physical lines.
    SameAsPhysical,
    Owned {
        text: String,
        spans: Vec<LineSpan>,
    },
}

pub struct Document {
    pub encoding: String,
    pub total_bytes: u64,
    pub(crate) physical_text: String,
    pub(crate) physical_spans: Vec<LineSpan>,
    display_storage: DisplayStorage,
    /// 1-based physical line for each display line `i`. Empty means identity (`i + 1`).
    display_to_physical: Vec<u32>,
    chapter_title_display_by_physical: HashMap<u32, u32>,
    pub chapters: Vec<ChapterItem>,
    pub total_char_count: u64,
    pub options: DocumentFormatOptions,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
    pub(crate) chapter_matcher: ChapterMatcher,
}

struct PhysicalLineScan {
    is_blank: bool,
    title: Option<String>,
    char_count: u32,
}

impl Document {
    /// Read file from disk, detect encoding (unless overridden), decode, split, format, and scan chapters.
    pub fn open_file(path: &Path, options: DocumentFormatOptions) -> CoreResult<Self> {
        let raw = fs::read(path)?;
        let total_bytes = raw.len() as u64;
        let encoding = match options
            .encoding
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => crate::encoding::normalize_encoding_name(explicit),
            None => {
                let sample_len = raw.len().min(SAMPLE_BYTES);
                detect_encoding_from_sample(&raw[..sample_len], options.locale.as_deref())
            }
        };
        let physical_text = if encoding == "utf8" && !raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
            match String::from_utf8(raw) {
                Ok(s) => s,
                Err(e) => {
                    let bytes = e.into_bytes();
                    decode_bytes(&bytes, &encoding)
                }
            }
        } else {
            let decoded = decode_bytes(&raw, &encoding);
            drop(raw);
            decoded
        };
        Self::from_decoded_text(physical_text, encoding, total_bytes, options)
    }

    /// Construct an in-memory document directly from decoded text.
    pub fn from_decoded_text(
        physical_text: String,
        encoding: String,
        total_bytes: u64,
        options: DocumentFormatOptions,
    ) -> CoreResult<Self> {
        let physical_spans = split_physical_lines(&physical_text);
        let chapter_matcher = options.compile_chapter_matcher()?;
        let mut doc = Self {
            encoding,
            total_bytes,
            physical_text,
            physical_spans,
            display_storage: DisplayStorage::SameAsPhysical,
            display_to_physical: Vec::new(),
            chapter_title_display_by_physical: HashMap::new(),
            chapters: Vec::new(),
            total_char_count: 0,
            options,
            has_js_replace_rules: false,
            skipped_js_rule_ids: Vec::new(),
            chapter_matcher,
        };
        doc.rebuild_display()?;
        Ok(doc)
    }

    pub fn reformat(&mut self, options: DocumentFormatOptions) -> CoreResult<()> {
        let matcher = options.compile_chapter_matcher()?;
        self.options = options;
        self.chapter_matcher = matcher;
        self.rebuild_display()
    }

    #[inline]
    pub fn physical_line_count(&self) -> u32 {
        self.physical_spans.len() as u32
    }

    #[inline]
    pub fn display_line_count(&self) -> u32 {
        match &self.display_storage {
            DisplayStorage::SameAsPhysical => self.physical_spans.len() as u32,
            DisplayStorage::Owned { spans, .. } => spans.len() as u32,
        }
    }

    #[inline]
    pub fn physical_line(&self, line_1based: u32) -> &str {
        let Some(idx) = line_1based.checked_sub(1) else {
            return "";
        };
        match self.physical_spans.get(idx as usize) {
            Some(sp) => &self.physical_text[sp.start..sp.end],
            None => "",
        }
    }

    #[inline]
    pub fn display_line(&self, line_1based: u32) -> &str {
        let Some(idx) = line_1based.checked_sub(1) else {
            return "";
        };
        match &self.display_storage {
            DisplayStorage::SameAsPhysical => self.physical_line(line_1based),
            DisplayStorage::Owned { text, spans } => match spans.get(idx as usize) {
                Some(sp) => &text[sp.start..sp.end],
                None => "",
            },
        }
    }

    pub(crate) fn display_text_and_spans(&self) -> (&str, &[LineSpan]) {
        match &self.display_storage {
            DisplayStorage::SameAsPhysical => (&self.physical_text, &self.physical_spans),
            DisplayStorage::Owned { text, spans } => (text, spans),
        }
    }

    pub fn get_full_physical_text(&self) -> String {
        if self.physical_spans.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(self.physical_text.len());
        for (i, sp) in self.physical_spans.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&self.physical_text[sp.start..sp.end]);
        }
        out
    }

    pub fn get_full_display_text(&self) -> String {
        let (text, spans) = self.display_text_and_spans();
        if spans.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(text.len());
        for (i, sp) in spans.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&text[sp.start..sp.end]);
        }
        out
    }

    pub fn get_display_slice(&self, start_line_1based: u32, line_count: u32) -> DisplaySliceResult {
        let total_display = self.display_line_count();
        let total_physical = self.physical_line_count();
        if total_display == 0 || line_count == 0 {
            return DisplaySliceResult {
                start_line: 1,
                lines: Vec::new(),
                physical_lines: Vec::new(),
                total_display_lines: total_display,
                total_physical_lines: total_physical,
            };
        }
        let start = start_line_1based.max(1).min(total_display);
        let start_idx = (start - 1) as usize;
        let end_idx = (start_idx.saturating_add(line_count as usize)).min(total_display as usize);
        let (text, spans) = self.display_text_and_spans();
        let cap = end_idx.saturating_sub(start_idx);
        let mut lines = Vec::with_capacity(cap);
        let mut physical_lines = Vec::with_capacity(cap);
        for (offset, sp) in spans[start_idx..end_idx].iter().enumerate() {
            lines.push(text[sp.start..sp.end].to_string());
            let disp_1based = (start_idx + offset + 1) as u32;
            physical_lines.push(self.display_to_physical_line(disp_1based));
        }
        DisplaySliceResult {
            start_line: start,
            lines,
            physical_lines,
            total_display_lines: total_display,
            total_physical_lines: total_physical,
        }
    }

    pub fn get_physical_slice(
        &self,
        start_line_1based: u32,
        line_count: u32,
    ) -> PhysicalSliceResult {
        let total_physical = self.physical_line_count();
        if total_physical == 0 || line_count == 0 {
            return PhysicalSliceResult {
                start_line: 1,
                lines: Vec::new(),
                total_physical_lines: total_physical,
            };
        }
        let start = start_line_1based.max(1).min(total_physical);
        let start_idx = (start - 1) as usize;
        let end_idx = (start_idx.saturating_add(line_count as usize)).min(total_physical as usize);
        let lines = self.physical_spans[start_idx..end_idx]
            .iter()
            .map(|sp| self.physical_text[sp.start..sp.end].to_string())
            .collect();
        PhysicalSliceResult {
            start_line: start,
            lines,
            total_physical_lines: total_physical,
        }
    }

    /// Map 1-based display line to 1-based physical line (clamped like `viewportDisplayLineToPhysicalLine`).
    #[inline]
    pub fn display_to_physical_line(&self, display_line_1based: u32) -> u32 {
        let v = display_line_1based.max(1);
        if self.display_to_physical.is_empty() {
            let max_p = self.physical_line_count().max(1);
            return v.min(max_p);
        }
        let idx = (v - 1) as usize;
        if idx >= self.display_to_physical.len() {
            self.display_to_physical.last().copied().unwrap_or(v)
        } else {
            self.display_to_physical[idx]
        }
    }

    /// O(log N) binary-search mapping from 1-based physical line to display line(s).
    /// Matches `physicalLineToDisplayForReader`, `physicalLineToFilteredDisplayLine`,
    /// and `physicalLineToLastFilteredDisplayLine`.
    pub fn physical_to_display_line(
        &self,
        physical_line_1based: u32,
        want_title: Option<&str>,
    ) -> LineMapResult {
        let total_display = self.display_line_count();
        if total_display == 0 {
            return LineMapResult {
                physical_line: physical_line_1based.max(1),
                display_line: 1,
                first_display_line: 1,
                last_display_line: 1,
            };
        }

        let prefer_title = want_title
            .map(chapter_title_for_display)
            .unwrap_or_default();

        // Resolve blank anchor line forward up to +10 lines when no explicit title is requested.
        let p = if !prefer_title.is_empty() {
            physical_line_1based.max(1)
        } else {
            self.resolve_physical_anchor(physical_line_1based.max(1))
        };

        if self.display_to_physical.is_empty() {
            let clamped = p.min(total_display);
            return LineMapResult {
                physical_line: p,
                display_line: clamped,
                first_display_line: clamped,
                last_display_line: clamped,
            };
        }

        let map = &self.display_to_physical;
        let lo = map.partition_point(|&m| m < p);
        let first_display = if lo < map.len() {
            (lo + 1) as u32
        } else {
            map.len() as u32
        };

        let hi = map.partition_point(|&m| m <= p);
        let last_display = if lo < hi { hi as u32 } else { first_display };

        // Check cached chapter title display line first when compress_blank_lines is active.
        if self.options.compress_blank_lines {
            if let Some(&cached_dl) = self.chapter_title_display_by_physical.get(&p) {
                if cached_dl >= 1
                    && cached_dl <= total_display
                    && (prefer_title.is_empty()
                        || chapter_title_for_display(self.display_line(cached_dl)) == prefer_title)
                {
                    return LineMapResult {
                        physical_line: p,
                        display_line: cached_dl,
                        first_display_line: first_display,
                        last_display_line: last_display,
                    };
                }
            }
        }

        // Scan only the tiny contiguous range [lo..hi) where map[i] == p (typically 1-4 lines).
        let mut first_non_blank = 0u32;
        let mut last_non_blank = 0u32;
        let mut exact_match = 0u32;
        for idx in lo..hi {
            let dl = (idx + 1) as u32;
            let content = self.display_line(dl);
            if !prefer_title.is_empty() && chapter_title_for_display(content) == prefer_title {
                exact_match = dl;
                break;
            }
            if !js_trim(content).is_empty() {
                if first_non_blank == 0 {
                    first_non_blank = dl;
                }
                last_non_blank = dl;
            }
        }

        let preferred = if exact_match > 0 {
            exact_match
        } else if !prefer_title.is_empty() && last_non_blank > 0 {
            last_non_blank
        } else if first_non_blank > 0 {
            first_non_blank
        } else {
            first_display
        };

        LineMapResult {
            physical_line: p,
            display_line: preferred,
            first_display_line: first_display,
            last_display_line: last_display,
        }
    }

    fn resolve_physical_anchor(&self, p0: u32) -> u32 {
        let total = self.physical_line_count();
        if !js_trim(self.physical_line(p0)).is_empty() {
            return p0;
        }
        let max_p = total.min(p0.saturating_add(10));
        for p in (p0 + 1)..=max_p {
            if !js_trim(self.physical_line(p)).is_empty() {
                return p;
            }
        }
        p0
    }

    fn rebuild_display(&mut self) -> CoreResult<()> {
        let phys_text = &self.physical_text;
        let phys_spans = &self.physical_spans;
        let matcher = &self.chapter_matcher;

        let has_replace_rules = self
            .options
            .replace_rules
            .as_ref()
            .is_some_and(|r| !r.is_empty());
        let has_width_convert = self.options.letter_convert != WidthConvertMode::Off
            || self.options.digit_convert != WidthConvertMode::Off;
        let needs_span_strip = phys_text.contains("<span") || phys_text.contains("<SPAN");
        let is_identity_pipeline = !self.options.compress_blank_lines
            && !self.options.lead_indent_full_width
            && !has_replace_rules
            && !has_width_convert
            && !needs_span_strip;

        // Parallel scan across all physical lines for blanks, chapter titles, and non-ws char counts.
        let scans: Vec<PhysicalLineScan> = phys_spans
            .par_iter()
            .map(|sp| {
                let raw = &phys_text[sp.start..sp.end];
                if js_trim(raw).is_empty() {
                    return PhysicalLineScan {
                        is_blank: true,
                        title: None,
                        char_count: 0,
                    };
                }
                let title = matcher.detect_title_from_physical(raw);
                let char_count = if title.is_some() {
                    0
                } else {
                    count_chars_for_line(raw)
                };
                PhysicalLineScan {
                    is_blank: false,
                    title,
                    char_count,
                }
            })
            .collect();

        // Accumulate qualified chapter title physical lines (matching collectQualifiedChapterTitlePhysicalLines).
        let min_chars = self.options.min_char_count;
        let mut raw_sections: Vec<(u32, String, u32)> = Vec::new(); // (phys_line, title, char_count)
        for (idx, scan) in scans.iter().enumerate() {
            if scan.is_blank {
                continue;
            }
            if let Some(title) = &scan.title {
                raw_sections.push(((idx + 1) as u32, title.clone(), 0));
            } else if let Some(last) = raw_sections.last_mut() {
                last.2 = last.2.saturating_add(scan.char_count);
            }
        }

        let mut qualified_set: HashSet<u32> = HashSet::with_capacity(raw_sections.len());
        let mut first_qualified: Option<u32> = None;
        for (phys_line, _, chars) in &raw_sections {
            if min_chars == 0 || *chars >= min_chars {
                qualified_set.insert(*phys_line);
                if first_qualified.is_none() {
                    first_qualified = Some(*phys_line);
                }
            }
        }

        // Fast zero-copy path: display lines == physical lines!
        if is_identity_pipeline {
            self.display_storage = DisplayStorage::SameAsPhysical;
            self.display_to_physical.clear();
            self.chapter_title_display_by_physical.clear();
            self.has_js_replace_rules = false;
            self.skipped_js_rule_ids.clear();

            let mut chapters = Vec::with_capacity(raw_sections.len());
            for (phys_line, title, char_count) in raw_sections {
                if min_chars == 0 || char_count >= min_chars {
                    self.chapter_title_display_by_physical
                        .insert(phys_line, phys_line);
                    chapters.push(ChapterItem {
                        title,
                        line_number: phys_line,
                        physical_line: phys_line,
                        char_count,
                        heading_level: None,
                    });
                }
            }
            self.chapters = chapters;
            self.total_char_count = compute_total_display_utf16_len(phys_text, phys_spans);
            return Ok(());
        }

        // General formatting path: build contiguous display buffer + display_to_physical map.
        let est_cap = phys_text.len() + phys_spans.len().saturating_mul(6);
        let mut out_text = String::with_capacity(est_cap);
        let mut out_spans: Vec<LineSpan> = Vec::with_capacity(phys_spans.len());
        let mut disp_to_phys: Vec<u32> = Vec::with_capacity(phys_spans.len());
        let mut title_disp_by_phys: HashMap<u32, u32> = HashMap::with_capacity(qualified_set.len());

        let push_line = |line: &str,
                         phys_line: u32,
                         out_text: &mut String,
                         out_spans: &mut Vec<LineSpan>,
                         disp_to_phys: &mut Vec<u32>|
         -> u32 {
            if !out_spans.is_empty() {
                out_text.push('\n');
            }
            let start = out_text.len();
            out_text.push_str(line);
            let end = out_text.len();
            out_spans.push(LineSpan { start, end });
            disp_to_phys.push(phys_line);
            out_spans.len() as u32
        };

        let lead_indent = self.options.lead_indent_full_width;
        if !self.options.compress_blank_lines {
            for (idx, sp) in phys_spans.iter().enumerate() {
                let phys_line = (idx + 1) as u32;
                let raw = &phys_text[sp.start..sp.end];
                let visible = visible_reader_line_from_physical_raw(raw);
                let is_title = scans[idx].title.is_some();
                let is_qualified = qualified_set.contains(&phys_line);
                let shown = if lead_indent {
                    apply_lead_indent_full_width(&visible, is_title || is_qualified)
                } else {
                    visible
                };
                let dl = push_line(
                    &shown,
                    phys_line,
                    &mut out_text,
                    &mut out_spans,
                    &mut disp_to_phys,
                );
                if is_qualified && !js_trim(&shown).is_empty() {
                    title_disp_by_phys.insert(phys_line, dl);
                }
            }
        } else {
            let keep_one = self.options.compress_blank_keep_one_blank;
            let (blanks_above, blanks_below) = self.options.chapter_title_blank_mode.counts();
            let skip_first_blanks = self.options.skip_blanks_before_first_chapter_title;

            for (idx, sp) in phys_spans.iter().enumerate() {
                if scans[idx].is_blank {
                    continue;
                }
                let phys_line = (idx + 1) as u32;
                let raw = &phys_text[sp.start..sp.end];
                let visible = visible_reader_line_from_physical_raw(raw);
                let is_title = scans[idx].title.is_some();
                let is_qualified = qualified_set.contains(&phys_line);
                let shown = if lead_indent {
                    apply_lead_indent_full_width(&visible, is_title || is_qualified)
                } else {
                    visible
                };
                if is_qualified && !js_trim(&shown).is_empty() {
                    let insert_above = !skip_first_blanks || first_qualified != Some(phys_line);
                    if insert_above {
                        for _ in 0..blanks_above {
                            push_line(
                                "",
                                phys_line,
                                &mut out_text,
                                &mut out_spans,
                                &mut disp_to_phys,
                            );
                        }
                    }
                    let title_dl = push_line(
                        &shown,
                        phys_line,
                        &mut out_text,
                        &mut out_spans,
                        &mut disp_to_phys,
                    );
                    title_disp_by_phys.insert(phys_line, title_dl);
                    for _ in 0..blanks_below {
                        push_line(
                            "",
                            phys_line,
                            &mut out_text,
                            &mut out_spans,
                            &mut disp_to_phys,
                        );
                    }
                } else {
                    push_line(
                        &shown,
                        phys_line,
                        &mut out_text,
                        &mut out_spans,
                        &mut disp_to_phys,
                    );
                    if keep_one {
                        push_line(
                            "",
                            phys_line,
                            &mut out_text,
                            &mut out_spans,
                            &mut disp_to_phys,
                        );
                    }
                }
            }
        }

        // Apply non-@js: replace rules if configured.
        let mut has_js_replace = false;
        let mut skipped_js_ids = Vec::new();
        let mut text_mutated_after_format = false;

        if let Some(rules) = &self.options.replace_rules {
            if !rules.is_empty() {
                let title_display_set: HashSet<u32> =
                    title_disp_by_phys.values().copied().collect();
                let book_name = self.options.replace_rule_book_name.as_deref().unwrap_or("");
                let book_origin = self
                    .options
                    .replace_rule_book_origin
                    .as_deref()
                    .unwrap_or("");
                let replaced = apply_replace_rules_to_display_text(
                    &out_text,
                    rules,
                    book_name,
                    book_origin,
                    &title_display_set,
                );
                has_js_replace = replaced.has_js_replace_rules;
                skipped_js_ids = replaced.skipped_js_rule_ids;
                if replaced.text != out_text {
                    out_text = replaced.text;
                    text_mutated_after_format = true;
                }
            }
        }

        if has_width_convert {
            out_text = apply_width_conversions(
                &out_text,
                self.options.letter_convert,
                self.options.digit_convert,
            );
            text_mutated_after_format = true;
        }

        if text_mutated_after_format {
            // Re-split lines using exact '\n' delimiter matching JS displayText.split("\n").
            let new_spans = split_exact_lf_lines(&out_text);
            if new_spans.len() != disp_to_phys.len() {
                // Adjust disp_to_phys smoothly if a replace rule added/removed newlines.
                let last_phys = disp_to_phys
                    .last()
                    .copied()
                    .unwrap_or(self.physical_line_count().max(1));
                disp_to_phys.resize(new_spans.len(), last_phys);
            }
            out_spans = new_spans;
        }

        // Extract final chapters from the formatted display lines (parallel, exact parity with buildChaptersFromReaderDisplayLines).
        let final_scans: Vec<(Option<String>, u32)> = out_spans
            .par_iter()
            .map(|sp| {
                let line = &out_text[sp.start..sp.end];
                if line.is_empty() {
                    return (None, 0);
                }
                let title = matcher.detect_title(line);
                let chars = if title.is_some() {
                    0
                } else {
                    count_chars_for_line(line)
                };
                (title, chars)
            })
            .collect();

        let mut chapters: Vec<ChapterItem> = Vec::new();
        for (idx, (title_opt, chars)) in final_scans.into_iter().enumerate() {
            if let Some(title) = title_opt {
                let disp_line = (idx + 1) as u32;
                let phys_line = disp_to_phys
                    .get(idx)
                    .copied()
                    .unwrap_or(disp_line.min(self.physical_line_count().max(1)));
                chapters.push(ChapterItem {
                    title,
                    line_number: disp_line,
                    physical_line: phys_line,
                    char_count: 0,
                    heading_level: None,
                });
            } else if let Some(last) = chapters.last_mut() {
                last.char_count = last.char_count.saturating_add(chars);
            }
        }
        if min_chars > 0 {
            chapters.retain(|ch| ch.char_count >= min_chars);
        }

        let total_char_count = compute_total_display_utf16_len(&out_text, &out_spans);

        self.display_storage = DisplayStorage::Owned {
            text: out_text,
            spans: out_spans,
        };
        self.display_to_physical = disp_to_phys;
        self.chapter_title_display_by_physical = title_disp_by_phys;
        self.chapters = chapters;
        self.total_char_count = total_char_count;
        self.has_js_replace_rules = has_js_replace;
        self.skipped_js_rule_ids = skipped_js_ids;
        Ok(())
    }
}

fn split_exact_lf_lines(text: &str) -> Vec<LineSpan> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut spans = Vec::with_capacity((bytes.len() / 48).max(16));
    let mut start = 0usize;
    for pos in memchr::memchr_iter(b'\n', bytes) {
        spans.push(LineSpan { start, end: pos });
        start = pos + 1;
    }
    spans.push(LineSpan {
        start,
        end: bytes.len(),
    });
    spans
}

fn compute_total_display_utf16_len(text: &str, spans: &[LineSpan]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    let lines_utf16: u64 = spans
        .par_iter()
        .map(|sp| utf16_len(&text[sp.start..sp.end]) as u64)
        .sum();
    lines_utf16 + (spans.len().saturating_sub(1) as u64)
}

/// Thread-safe in-memory store holding opened documents by numeric `doc_id`.
pub struct DocumentStore {
    next_id: AtomicU64,
    docs: RwLock<HashMap<u64, Arc<RwLock<Document>>>>,
}

impl Default for DocumentStore {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentStore {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            docs: RwLock::new(HashMap::new()),
        }
    }

    pub fn open_file(
        &self,
        path: &Path,
        options: DocumentFormatOptions,
    ) -> CoreResult<OpenDocSummary> {
        let doc = Document::open_file(path, options)?;
        self.insert_document(doc)
    }

    pub fn open_text(
        &self,
        text: String,
        options: DocumentFormatOptions,
    ) -> CoreResult<OpenDocSummary> {
        let total_bytes = text.len() as u64;
        let encoding = options
            .encoding
            .clone()
            .unwrap_or_else(|| "utf8".to_string());
        let doc = Document::from_decoded_text(text, encoding, total_bytes, options)?;
        self.insert_document(doc)
    }

    fn insert_document(&self, doc: Document) -> CoreResult<OpenDocSummary> {
        let doc_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let summary = OpenDocSummary {
            doc_id,
            encoding: doc.encoding.clone(),
            total_bytes: doc.total_bytes,
            physical_line_count: doc.physical_line_count(),
            display_line_count: doc.display_line_count(),
            total_char_count: doc.total_char_count,
            chapters: doc.chapters.clone(),
            has_js_replace_rules: doc.has_js_replace_rules,
            skipped_js_rule_ids: doc.skipped_js_rule_ids.clone(),
        };
        let mut guard = self.docs.write().map_err(|_| CoreError::LockPoisoned)?;
        guard.insert(doc_id, Arc::new(RwLock::new(doc)));
        Ok(summary)
    }

    pub fn get_handle(&self, doc_id: u64) -> CoreResult<Arc<RwLock<Document>>> {
        let guard = self.docs.read().map_err(|_| CoreError::LockPoisoned)?;
        guard
            .get(&doc_id)
            .cloned()
            .ok_or(CoreError::InvalidDocumentId(doc_id))
    }

    pub fn reformat_document(
        &self,
        doc_id: u64,
        options: DocumentFormatOptions,
    ) -> CoreResult<ReformatSummary> {
        let handle = self.get_handle(doc_id)?;
        let mut doc = handle.write().map_err(|_| CoreError::LockPoisoned)?;
        doc.reformat(options)?;
        Ok(ReformatSummary {
            doc_id,
            physical_line_count: doc.physical_line_count(),
            display_line_count: doc.display_line_count(),
            total_char_count: doc.total_char_count,
            chapters: doc.chapters.clone(),
            has_js_replace_rules: doc.has_js_replace_rules,
            skipped_js_rule_ids: doc.skipped_js_rule_ids.clone(),
        })
    }

    pub fn get_display_slice(
        &self,
        doc_id: u64,
        start_line_1based: u32,
        line_count: u32,
    ) -> CoreResult<DisplaySliceResult> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.get_display_slice(start_line_1based, line_count))
    }

    pub fn get_physical_slice(
        &self,
        doc_id: u64,
        start_line_1based: u32,
        line_count: u32,
    ) -> CoreResult<PhysicalSliceResult> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.get_physical_slice(start_line_1based, line_count))
    }

    pub fn get_full_display_text(&self, doc_id: u64) -> CoreResult<String> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.get_full_display_text())
    }

    pub fn get_full_physical_text(&self, doc_id: u64) -> CoreResult<String> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.get_full_physical_text())
    }

    pub fn physical_to_display_line(
        &self,
        doc_id: u64,
        physical_line_1based: u32,
        want_title: Option<&str>,
    ) -> CoreResult<LineMapResult> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.physical_to_display_line(physical_line_1based, want_title))
    }

    pub fn display_to_physical_line(
        &self,
        doc_id: u64,
        display_line_1based: u32,
    ) -> CoreResult<u32> {
        let handle = self.get_handle(doc_id)?;
        let doc = handle.read().map_err(|_| CoreError::LockPoisoned)?;
        Ok(doc.display_to_physical_line(display_line_1based))
    }

    pub fn close_document(&self, doc_id: u64) -> CoreResult<bool> {
        let mut guard = self.docs.write().map_err(|_| CoreError::LockPoisoned)?;
        Ok(guard.remove(&doc_id).is_some())
    }

    pub fn open_doc_ids(&self) -> CoreResult<Vec<u64>> {
        let guard = self.docs.read().map_err(|_| CoreError::LockPoisoned)?;
        let mut ids: Vec<u64> = guard.keys().copied().collect();
        ids.sort_unstable();
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_lines_matches_physical_line_stream() {
        fn extract(s: &str) -> Vec<&str> {
            split_physical_lines(s)
                .into_iter()
                .map(|sp| &s[sp.start..sp.end])
                .collect()
        }
        assert_eq!(extract(""), Vec::<&str>::new());
        assert_eq!(extract("\n"), vec![""]);
        assert_eq!(extract("a\r\nb\r\n"), vec!["a", "b"]);
        assert_eq!(extract("a\rb\nc"), vec!["a", "b", "c"]);
        assert_eq!(extract("a\nb\n\n"), vec!["a", "b", ""]);
    }

    #[test]
    fn format_compress_blanks_and_lead_indent_and_line_maps() {
        let sample = "\r\n第一章 起点\r\n\r\n  石昊出生在大荒。\r\n\r\n\r\n第二章 成长\r\n    他喝兽奶。\r\n";
        let store = DocumentStore::new();
        let opts = DocumentFormatOptions {
            compress_blank_lines: true,
            compress_blank_keep_one_blank: true,
            chapter_title_blank_mode: ChapterTitleBlankMode::Before2After1,
            lead_indent_full_width: true,
            ..Default::default()
        };
        let summary = store
            .open_text(sample.to_string(), opts)
            .expect("open_text");
        assert_eq!(summary.physical_line_count, 8);
        assert_eq!(summary.chapters.len(), 2);
        assert_eq!(summary.chapters[0].title, "第一章 起点");
        // 2 blanks above + title at line 3 + 1 blank below
        assert_eq!(summary.chapters[0].line_number, 3);
        assert_eq!(summary.chapters[0].physical_line, 2);
        assert_eq!(summary.chapters[0].char_count, 8); // "石昊出生在大荒。"

        let slice = store
            .get_display_slice(summary.doc_id, 1, 20)
            .expect("slice");
        assert_eq!(slice.lines[0], "");
        assert_eq!(slice.lines[1], "");
        assert_eq!(slice.lines[2], "第一章 起点");
        assert_eq!(slice.lines[3], "");
        assert_eq!(slice.lines[4], "　　石昊出生在大荒。");
        assert_eq!(slice.lines[5], "");
        assert_eq!(slice.lines[6], "");
        assert_eq!(slice.lines[7], "");
        assert_eq!(slice.lines[8], "第二章 成长");

        // Physical line 2 (chapter 1) maps to content display line 3 (not blank line 1!)
        let mapped = store
            .physical_to_display_line(summary.doc_id, 2, None)
            .expect("map");
        assert_eq!(mapped.display_line, 3);
        assert_eq!(mapped.first_display_line, 1);
        assert_eq!(mapped.last_display_line, 4);

        // Reformat to uncompressed in memory
        let re = store
            .reformat_document(summary.doc_id, DocumentFormatOptions::default())
            .expect("reformat");
        assert_eq!(re.display_line_count, 8);
        assert_eq!(re.chapters[0].line_number, 2);
        assert!(store.close_document(summary.doc_id).expect("close"));
    }
}
