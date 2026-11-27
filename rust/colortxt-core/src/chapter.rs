use std::borrow::Cow;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::regex_util::CompiledRegex;
use crate::utf16::{js_trim, utf16_len};
use crate::{CoreError, CoreResult};

pub const CHAPTER_MATCH_NUMERAL_CHAR_CLASS: &str =
    "零一二三四五六七八九十百千万两〇壹贰叁肆伍陆柒捌玖拾廿卅卌佰皕仟萬0-9０-９";

pub const CHAPTER_MATCH_BUILTIN_MAIN_PATTERN: &str = r"^\s*(第[零一二三四五六七八九十百千万两〇壹贰叁肆伍陆柒捌玖拾廿卅卌佰皕仟萬0-9０-９]{1,12}[章回卷节集部篇])\s*(.{0,40})\s*$";

pub const CHAPTER_MATCH_BUILTIN_ALT_PATTERN: &str =
    r"^\s*(目录|序章|楔子|引子|尾声|后记|番外|完结感言)\s*(.{0,40})\s*$";

pub const CHAPTER_MATCH_BUILTIN_NUM_ORDERED_PATTERN: &str = r"^\s*(\d+、)\s*(.{0,40})\s*$";

const FULL_WIDTH_INDENT_TWO: &str = "　　";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterRuleInput {
    pub pattern: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterItem {
    pub title: string_alias::TitleString,
    /// 1-based display line number.
    pub line_number: u32,
    /// 1-based physical line number.
    pub physical_line: u32,
    /// Non-whitespace UTF-16 character count in this chapter.
    pub char_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_level: Option<u32>,
}

mod string_alias {
    pub type TitleString = String;
}

#[derive(Debug, Clone)]
pub struct ChapterMatcher {
    regexes: Vec<CompiledRegex>,
    /// True when compiled exclusively from the built-in default main + alt patterns.
    is_builtin_default: bool,
}

impl ChapterMatcher {
    /// Compile built-in default rules (main + alt enabled).
    pub fn builtin_default() -> CoreResult<Self> {
        let main_re = CompiledRegex::compile(CHAPTER_MATCH_BUILTIN_MAIN_PATTERN, false)
            .map_err(CoreError::InvalidRegex)?;
        let alt_re = CompiledRegex::compile(CHAPTER_MATCH_BUILTIN_ALT_PATTERN, false)
            .map_err(CoreError::InvalidRegex)?;
        Ok(Self {
            regexes: vec![main_re, alt_re],
            is_builtin_default: true,
        })
    }

    /// Compile from custom regex pattern strings. If empty, falls back to `builtin_default()`.
    pub fn from_patterns(patterns: &[String]) -> CoreResult<Self> {
        let mut regexes = Vec::new();
        for raw in patterns {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let compiled =
                CompiledRegex::compile(trimmed, false).map_err(CoreError::InvalidRegex)?;
            regexes.push(compiled);
        }
        if regexes.is_empty() {
            return Self::builtin_default();
        }
        let is_builtin_default = patterns.len() == 2
            && patterns[0].trim() == CHAPTER_MATCH_BUILTIN_MAIN_PATTERN
            && patterns[1].trim() == CHAPTER_MATCH_BUILTIN_ALT_PATTERN;
        Ok(Self {
            regexes,
            is_builtin_default,
        })
    }

    /// Compile from `ChapterRuleInput` list. If empty / none enabled, falls back to `builtin_default()`.
    pub fn from_rules(rules: &[ChapterRuleInput]) -> CoreResult<Self> {
        let enabled_patterns: Vec<String> = rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.pattern.clone())
            .collect();
        Self::from_patterns(&enabled_patterns)
    }

    /// Detect chapter title on a single line (exact parity with `detectChapterTitle` in `chapter.ts`).
    pub fn detect_title(&self, line: &str) -> Option<String> {
        let s = line.strip_suffix('\n').unwrap_or(line);
        let s = s.strip_suffix('\r').unwrap_or(s);
        if self.is_builtin_default {
            // Fast O(1) first-char pre-filter: both built-in patterns require `^\s*` followed
            // by one of these exact 9 characters.
            let first = s.trim_start_matches(char::is_whitespace).chars().next()?;
            match first {
                '第' => {
                    if let Some((m0, g1, g2)) = self.regexes[0].captures_first_two(s) {
                        return match_to_title(m0, g1, g2);
                    }
                    return None;
                }
                '目' | '序' | '楔' | '引' | '尾' | '后' | '番' | '完' => {
                    if let Some((m0, g1, g2)) = self.regexes[1].captures_first_two(s) {
                        return match_to_title(m0, g1, g2);
                    }
                    return None;
                }
                _ => return None,
            }
        }
        for re in &self.regexes {
            if let Some((m0, g1, g2)) = re.captures_first_two(s) {
                return match_to_title(m0, g1, g2);
            }
        }
        None
    }

    /// Detect chapter title from a raw physical line (strips `<span id=...>` & ATX prefix if present).
    pub fn detect_title_from_physical(&self, raw_physical_line: &str) -> Option<String> {
        // Fast path for normal TXT novels (no HTML spans, no markdown heading hashes or links)
        if !raw_physical_line.contains("<span")
            && !raw_physical_line.contains("](")
            && !raw_physical_line.trim_start().starts_with('#')
            && !raw_physical_line.contains('\u{200B}')
            && !raw_physical_line.contains('\u{200C}')
            && !raw_physical_line.contains('\u{200D}')
            && !raw_physical_line.contains('\u{FEFF}')
        {
            return self.detect_title(js_trim(raw_physical_line));
        }
        let plain = plain_text_for_ebook_title_match(raw_physical_line);
        self.detect_title(&plain)
    }
}

/// Exact port of `matchToTitle` in `chapter.ts`.
fn match_to_title(m0: &str, g1: Option<&str>, g2: Option<&str>) -> Option<String> {
    let g1_t = g1.map(js_trim).unwrap_or("");
    let g2_t = g2.map(js_trim).unwrap_or("");
    if !g1_t.is_empty() && !g2_t.is_empty() {
        let combined = format!("{g1_t} {g2_t}");
        return Some(trim_chapter_title(&combined).to_string());
    }
    if !g1_t.is_empty() {
        return Some(trim_chapter_title(g1_t).to_string());
    }
    let fallback = trim_chapter_title(js_trim(m0));
    if fallback.is_empty() {
        None
    } else {
        Some(fallback.to_string())
    }
}

#[inline]
pub fn trim_chapter_title(s: &str) -> &str {
    js_trim(s)
}

/// Exact port of `chapterTitleForDisplay` in `chapter.ts`.
pub fn chapter_title_for_display(s: &str) -> String {
    if !s.contains(['\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}']) {
        return js_trim(s).to_string();
    }
    let cleaned: String = s
        .chars()
        .filter(|&c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}'))
        .collect();
    js_trim(&cleaned).to_string()
}

fn re_span_id() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<span\s+id="[^"]*"\s*></span>"#).ok())
        .as_ref()
}

fn re_atx_prefix() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s{0,3}#{1,6}\s+").ok())
        .as_ref()
}

/// Port of `visibleReaderLineFromPhysicalRaw` in `ebookTitleMatch.ts`.
pub fn visible_reader_line_from_physical_raw(raw_line: &str) -> Cow<'_, str> {
    if !raw_line.contains("<span") && !raw_line.contains("<SPAN") {
        return Cow::Borrowed(raw_line);
    }
    match re_span_id() {
        Some(re) => re.replace_all(raw_line, ""),
        None => Cow::Borrowed(raw_line),
    }
}

/// Port of `plainTextForEbookTitleMatch` in `ebookTitleMatch.ts` (for TXT/plain lines).
pub fn plain_text_for_ebook_title_match(raw_line: &str) -> String {
    let mut s = visible_reader_line_from_physical_raw(raw_line).into_owned();
    if s.trim_start().starts_with('#') {
        if let Some(re) = re_atx_prefix() {
            s = re.replace(&s, "").into_owned();
        }
    }
    chapter_title_for_display(&s)
}

/// Strip leading `\p{White_Space}+` characters from `line`.
#[inline]
pub fn strip_leading_whitespace(line: &str) -> &str {
    line.trim_start_matches(char::is_whitespace)
}

/// Exact port of `applyLeadIndentFullWidth` in `chapter.ts`.
pub fn apply_lead_indent_full_width(line: &str, exempt_chapter_title: bool) -> Cow<'_, str> {
    if js_trim(line).is_empty() || exempt_chapter_title {
        return Cow::Borrowed(line);
    }
    let stripped = strip_leading_whitespace(line);
    if line.starts_with(FULL_WIDTH_INDENT_TWO)
        && line.len() == FULL_WIDTH_INDENT_TWO.len() + stripped.len()
    {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(FULL_WIDTH_INDENT_TWO.len() + stripped.len());
    out.push_str(FULL_WIDTH_INDENT_TWO);
    out.push_str(stripped);
    Cow::Owned(out)
}

/// Exact port of `physicalOffsetToDisplayOffset` in `chapter.ts` (0-based UTF-16 offsets).
pub fn physical_offset_to_display_offset(
    physical_line: &str,
    physical_offset_utf16: u32,
    exempt_chapter_title: bool,
) -> u32 {
    let display_line = apply_lead_indent_full_width(physical_line, exempt_chapter_title);
    if display_line.as_ref() == physical_line {
        return physical_offset_utf16.min(utf16_len(physical_line) as u32);
    }
    let stripped = strip_leading_whitespace(physical_line);
    let phys_len = utf16_len(physical_line) as u32;
    let stripped_len = utf16_len(stripped) as u32;
    let leading_removed = phys_len.saturating_sub(stripped_len);
    let indent_len = 2u32; // "　　".len_utf16() == 2
    if physical_offset_utf16 < leading_removed {
        (physical_offset_utf16 + indent_len).min(indent_len)
    } else {
        indent_len + (physical_offset_utf16 - leading_removed)
    }
}

/// Exact port of `displayOffsetToPhysicalOffset` in `chapter.ts` (0-based UTF-16 offsets).
pub fn display_offset_to_physical_offset(
    physical_line: &str,
    display_offset_utf16: u32,
    exempt_chapter_title: bool,
) -> u32 {
    let display_line = apply_lead_indent_full_width(physical_line, exempt_chapter_title);
    let phys_len = utf16_len(physical_line) as u32;
    if display_line.as_ref() == physical_line {
        return display_offset_utf16.min(phys_len);
    }
    let stripped = strip_leading_whitespace(physical_line);
    let stripped_len = utf16_len(stripped) as u32;
    let leading_removed = phys_len.saturating_sub(stripped_len);
    let indent_len = 2u32;
    if display_offset_utf16 < indent_len {
        let mapped = (display_offset_utf16 as i64) - (indent_len as i64) + (leading_removed as i64);
        mapped.clamp(0, phys_len as i64) as u32
    } else {
        (leading_removed + (display_offset_utf16 - indent_len)).min(phys_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_chapter_matcher_matches_examples() {
        let matcher = ChapterMatcher::builtin_default().expect("builtin matcher");
        assert_eq!(
            matcher.detect_title("  第一章 大荒  ").as_deref(),
            Some("第一章 大荒")
        );
        assert_eq!(
            matcher.detect_title("序章 大荒").as_deref(),
            Some("序章 大荒")
        );
        assert_eq!(
            matcher.detect_title("第1234章 独断万古").as_deref(),
            Some("第1234章 独断万古")
        );
        assert_eq!(matcher.detect_title("第二卷").as_deref(), Some("第二卷"));
        assert_eq!(matcher.detect_title("普通正文行内容。"), None);
    }

    #[test]
    fn lead_indent_and_offset_mapping_match_ts() {
        let line = "    正文内容";
        let disp = apply_lead_indent_full_width(line, false);
        assert_eq!(disp, "　　正文内容");
        // Offset 4 ('正') in physical -> offset 2 ('正') in display
        assert_eq!(physical_offset_to_display_offset(line, 4, false), 2);
        assert_eq!(display_offset_to_physical_offset(line, 2, false), 4);
        // Chapter title exempt
        assert_eq!(
            apply_lead_indent_full_width("  第一章 标题", true),
            "  第一章 标题"
        );
    }
}
