use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::document::{Document, LineSpan};
use crate::utf16::{advance_utf16_offset, utf16_len};
use crate::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighlightTerm {
    pub phrase: String,
    pub color_index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighlightSpan {
    /// 1-based line number.
    pub line_number: u32,
    /// 1-based UTF-16 inclusive start column (Monaco `IRange.startColumn`).
    pub start_column: u32,
    /// 1-based UTF-16 exclusive end column (Monaco `IRange.endColumn`).
    pub end_column: u32,
    pub color_index: u32,
}

/// Multi-pattern custom highlighter built on `aho-corasick` (`MatchKind::LeftmostLongest`).
/// Matches `txtrHighlightMonarch.ts` priority:
/// - case-insensitive
/// - longer phrase (by UTF-16 length) wins
/// - tie broken by smaller `color_index`
pub struct HighlightMatcher {
    ac: Option<AhoCorasick>,
    pattern_colors: Vec<u32>,
    needs_unicode_folding: bool,
}

impl HighlightMatcher {
    pub fn new(terms: &[HighlightTerm]) -> CoreResult<Self> {
        let mut entries: Vec<(String, u32, usize)> = terms
            .iter()
            .filter(|t| !t.phrase.is_empty())
            .map(|t| (t.phrase.clone(), t.color_index, utf16_len(&t.phrase)))
            .collect();

        if entries.is_empty() {
            return Ok(Self {
                ac: None,
                pattern_colors: Vec::new(),
                needs_unicode_folding: false,
            });
        }

        // Exact priority order from `txtrHighlightMonarch.ts`:
        // 1. longer UTF-16 length first
        // 2. smaller color_index first
        entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));

        let mut seen_folded: HashSet<String> = HashSet::with_capacity(entries.len());
        let mut patterns: Vec<String> = Vec::with_capacity(entries.len());
        let mut pattern_colors: Vec<u32> = Vec::with_capacity(entries.len());
        let mut needs_unicode_folding = false;

        for (phrase, color_index, _) in entries {
            let folded = phrase.to_lowercase();
            if !seen_folded.insert(folded.clone()) {
                continue;
            }
            if phrase
                .chars()
                .any(|c| !c.is_ascii() && (c.is_uppercase() || c.is_lowercase()))
            {
                needs_unicode_folding = true;
            }
            patterns.push(if needs_unicode_folding {
                folded
            } else {
                phrase
            });
            pattern_colors.push(color_index);
        }

        if needs_unicode_folding {
            // Re-fold all patterns uniformly if any pattern needed full Unicode folding.
            for p in &mut patterns {
                *p = p.to_lowercase();
            }
        }

        let mut builder = AhoCorasickBuilder::new();
        builder.match_kind(MatchKind::LeftmostLongest);
        if !needs_unicode_folding {
            builder.ascii_case_insensitive(true);
        }

        let ac = builder
            .build(&patterns)
            .map_err(|e| CoreError::InvalidArgument(format!("highlight automaton error: {e}")))?;

        Ok(Self {
            ac: Some(ac),
            pattern_colors,
            needs_unicode_folding,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.ac.is_none()
    }

    /// Scan a single line and append 1-based UTF-16 `HighlightSpan`s to `out`.
    pub fn highlight_line_into(&self, line: &str, line_number: u32, out: &mut Vec<HighlightSpan>) {
        let Some(ac) = &self.ac else {
            return;
        };
        if line.is_empty() {
            return;
        }
        if !self.needs_unicode_folding {
            let mut prev_byte = 0usize;
            let mut prev_u16 = 0u32;
            for m in ac.find_iter(line) {
                let start_b = m.start();
                let end_b = m.end();
                let start_u16 = advance_utf16_offset(line, prev_byte, prev_u16, start_b);
                let end_u16 = advance_utf16_offset(line, start_b, start_u16, end_b);
                prev_byte = end_b;
                prev_u16 = end_u16;
                let color_index = self.pattern_colors[m.pattern().as_usize()];
                out.push(HighlightSpan {
                    line_number,
                    start_column: start_u16 + 1,
                    end_column: end_u16 + 1,
                    color_index,
                });
            }
        } else {
            let lowered = line.to_lowercase();
            let mut prev_byte = 0usize;
            let mut prev_u16 = 0u32;
            for m in ac.find_iter(&lowered) {
                let start_b = m.start();
                let end_b = m.end();
                let start_u16 = advance_utf16_offset(&lowered, prev_byte, prev_u16, start_b);
                let end_u16 = advance_utf16_offset(&lowered, start_b, start_u16, end_b);
                prev_byte = end_b;
                prev_u16 = end_u16;
                let color_index = self.pattern_colors[m.pattern().as_usize()];
                out.push(HighlightSpan {
                    line_number,
                    start_column: start_u16 + 1,
                    end_column: end_u16 + 1,
                    color_index,
                });
            }
        }
    }

    /// Highlight a slice of arbitrary lines (auto-parallelized for large slices).
    pub fn highlight_lines<S: AsRef<str> + Sync>(
        &self,
        lines: &[S],
        start_line_number: u32,
    ) -> Vec<HighlightSpan> {
        if self.ac.is_none() || lines.is_empty() {
            return Vec::new();
        }
        let base = start_line_number.max(1);
        if lines.len() < 512 {
            let mut out = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                self.highlight_line_into(line.as_ref(), base + i as u32, &mut out);
            }
            return out;
        }
        lines
            .par_iter()
            .enumerate()
            .flat_map_iter(|(i, line)| {
                let mut local = Vec::new();
                self.highlight_line_into(line.as_ref(), base + i as u32, &mut local);
                local
            })
            .collect()
    }

    /// Highlight a contiguous line range directly inside a loaded `Document` (zero line copy).
    pub fn highlight_document_slice(
        &self,
        doc: &Document,
        start_line_1based: u32,
        line_count: u32,
        edit_mode: bool,
    ) -> Vec<HighlightSpan> {
        if self.ac.is_none() || line_count == 0 {
            return Vec::new();
        }
        let (text, spans): (&str, &[LineSpan]) = if edit_mode {
            (&doc.physical_text, &doc.physical_spans)
        } else {
            doc.display_text_and_spans()
        };
        let total = spans.len();
        if total == 0 {
            return Vec::new();
        }
        let start = start_line_1based.max(1).min(total as u32);
        let start_idx = (start - 1) as usize;
        let end_idx = (start_idx.saturating_add(line_count as usize)).min(total);
        let target_spans = &spans[start_idx..end_idx];

        if target_spans.len() < 512 {
            let mut out = Vec::new();
            for (offset, sp) in target_spans.iter().enumerate() {
                self.highlight_line_into(&text[sp.start..sp.end], start + offset as u32, &mut out);
            }
            return out;
        }
        target_spans
            .par_iter()
            .enumerate()
            .flat_map_iter(|(offset, sp)| {
                let mut local = Vec::new();
                self.highlight_line_into(
                    &text[sp.start..sp.end],
                    start + offset as u32,
                    &mut local,
                );
                local
            })
            .collect()
    }
}

type MatcherCacheSlot = Mutex<Option<(Vec<HighlightTerm>, Arc<HighlightMatcher>)>>;

fn matcher_cache() -> &'static MatcherCacheSlot {
    static CACHE: OnceLock<MatcherCacheSlot> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Reuse the compiled `HighlightMatcher` across consecutive viewport/slice highlight calls.
pub fn get_or_build_matcher(terms: &[HighlightTerm]) -> CoreResult<Arc<HighlightMatcher>> {
    if let Ok(guard) = matcher_cache().lock() {
        if let Some((cached_terms, cached_matcher)) = guard.as_ref() {
            if cached_terms.as_slice() == terms {
                return Ok(Arc::clone(cached_matcher));
            }
        }
    }
    let matcher = Arc::new(HighlightMatcher::new(terms)?);
    if let Ok(mut guard) = matcher_cache().lock() {
        *guard = Some((terms.to_vec(), Arc::clone(&matcher)));
    }
    Ok(matcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_match_and_smaller_color_index_tiebreak() {
        let terms = vec![
            HighlightTerm {
                phrase: "石昊".into(),
                color_index: 2,
            },
            HighlightTerm {
                phrase: "石昊".into(),
                color_index: 0,
            },
            HighlightTerm {
                phrase: "荒天帝石昊".into(),
                color_index: 3,
            },
            HighlightTerm {
                phrase: "hero".into(),
                color_index: 4,
            },
            HighlightTerm {
                phrase: "HERO".into(),
                color_index: 1,
            },
        ];
        let matcher = HighlightMatcher::new(&terms).expect("matcher");
        let lines = vec!["😀荒天帝石昊与石昊以及Hero"];
        let spans = matcher.highlight_lines(&lines, 10);
        // '😀' = 2 UTF-16 units -> columns 1..3
        // "荒天帝石昊" = 5 units -> columns 3..8 (color 3 wins over shorter "石昊")
        // "与" = 1 unit -> col 8
        // "石昊" = 2 units -> columns 9..11 (color 0 wins tie over color 2)
        // "以及" = 2 units -> cols 11..13
        // "Hero" = 4 units -> columns 13..17 (color 1 wins tie over color 4, case-insensitive)
        assert_eq!(
            spans,
            vec![
                HighlightSpan {
                    line_number: 10,
                    start_column: 3,
                    end_column: 8,
                    color_index: 3,
                },
                HighlightSpan {
                    line_number: 10,
                    start_column: 9,
                    end_column: 11,
                    color_index: 0,
                },
                HighlightSpan {
                    line_number: 10,
                    start_column: 13,
                    end_column: 17,
                    color_index: 1,
                },
            ]
        );
    }
}
