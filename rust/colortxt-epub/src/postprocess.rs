//! Spine line matching, TOC ATX heading + `<span id="toc_N">` injection, and stem-only link rewriting.
//!
//! Mirrors `ebookSpineLineMatch.ts`, `ebookTocAnchorInjection.ts`, and `ebookStemOnlyMdLinks.ts`.

use std::collections::{BTreeMap, HashMap};

use crate::fragments::{
    atx_heading_prefix, chapter_title_for_display, format_md_internal_link, format_span_anchor,
    global_fragment_for_logical_target, md_internal_link_for_logical_target,
    starts_with_ignore_ascii_case, trim_js, FragmentRegistry, MdInternalLinkParams,
};
use crate::md_links::{
    is_md_internal_link_only_line, line_already_has_atx_heading, match_span_id_tag_at,
    plain_text_for_ebook_title_match, scan_md_internal_links_on_line, unescape_md_title_attr,
    ParsedMdInternalLink,
};
use crate::nav::stem_from_ebook_target_id;
use crate::EpubTocItem;

#[derive(Debug, Clone)]
pub struct EpubSpineSectionRange {
    pub stem: String,
    /// Inclusive 0-based start line index.
    pub start_line: usize,
    /// Inclusive 0-based end line index.
    pub end_line: usize,
}

#[derive(Debug, Clone)]
pub enum LineMutation {
    Insert {
        at: usize,
        text: String,
        replace: bool,
    },
}

impl LineMutation {
    fn at(&self) -> usize {
        match self {
            Self::Insert { at, .. } => *at,
        }
    }
}

fn section_range_by_stem(ranges: &[EpubSpineSectionRange]) -> HashMap<&str, usize> {
    let mut map = HashMap::with_capacity(ranges.len());
    for (idx, r) in ranges.iter().enumerate() {
        map.insert(r.stem.as_str(), idx);
    }
    map
}

fn visible_plain_at_line(lines: &[String], index: usize) -> String {
    let raw = lines.get(index).map(String::as_str).unwrap_or("");
    chapter_title_for_display(&plain_text_for_ebook_title_match(raw))
}

/// Exact title match within `[start..=end]` (skipping link-only TOC lines).
pub fn find_title_line_in_spine_section(
    lines: &[String],
    start: usize,
    end: usize,
    title: &str,
) -> Option<usize> {
    let want = chapter_title_for_display(title);
    if want.is_empty() || lines.is_empty() {
        return None;
    }
    let hi = end.min(lines.len() - 1);
    if start > hi {
        return None;
    }
    for (i, line) in lines.iter().enumerate().take(hi + 1).skip(start) {
        if is_md_internal_link_only_line(line) {
            continue;
        }
        let plain = visible_plain_at_line(lines, i);
        if !plain.is_empty() && plain == want {
            return Some(i);
        }
    }
    None
}

/// Extract `<span id="VALUE"></span>` id when the entire trimmed line is a single span anchor.
fn fragment_id_from_span_only_line(line: &str) -> Option<&str> {
    let trimmed = trim_js(line);
    let len = match_span_id_tag_at(trimmed)?;
    if len != trimmed.len() {
        return None;
    }
    let id_pos = trimmed.to_ascii_lowercase().find("id=\"")?;
    let val_start = id_pos + 4;
    let val_end = val_start + trimmed[val_start..].find('"')?;
    let val = trim_js(&trimmed[val_start..val_end]);
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn is_toc_span_only_line(line: &str) -> bool {
    fragment_id_from_span_only_line(line)
        .is_some_and(|id| starts_with_ignore_ascii_case(id, "toc_") && id.len() > 4)
}

fn is_span_only_line(line: &str) -> bool {
    let trimmed = trim_js(line);
    match_span_id_tag_at(trimmed).is_some_and(|len| len == trimmed.len())
}

fn find_embedded_toc_span_line_for_title(
    lines: &[String],
    start: usize,
    end: usize,
    title: &str,
    near_line: Option<usize>,
) -> Option<usize> {
    let want = chapter_title_for_display(title);
    if want.is_empty() || lines.len() < 2 {
        return None;
    }
    let anchor = near_line.unwrap_or(start);
    let hi = end.min(lines.len() - 1);
    if start > hi {
        return None;
    }
    let mut best: Option<usize> = None;
    let mut best_dist = usize::MAX;
    for i in start..=hi {
        if i >= lines.len() - 1 {
            break;
        }
        if !is_toc_span_only_line(&lines[i]) {
            continue;
        }
        let next_plain = visible_plain_at_line(lines, i + 1);
        if next_plain != want {
            continue;
        }
        let dist = i.abs_diff(anchor);
        if dist < best_dist {
            best_dist = dist;
            best = Some(i);
        }
    }
    best
}

fn should_replace_line_when_injecting_toc_heading(line: &str) -> bool {
    let t = trim_js(line);
    t.is_empty() || is_span_only_line(line)
}

/// Split leading `<span id="..."></span>` prefixes from a line so ATX `# ` starts at column 0.
fn split_leading_span_anchor_line(line: &str) -> (Option<String>, String) {
    let mut rest = line;
    let mut spans = String::new();
    loop {
        let trimmed_start = rest.trim_start_matches(char::is_whitespace);
        let leading_ws_len = rest.len() - trimmed_start.len();
        if let Some(tag_len) = match_span_id_tag_at(trimmed_start) {
            spans.push_str(&rest[..leading_ws_len + tag_len]);
            rest = &rest[leading_ws_len + tag_len..];
        } else {
            break;
        }
    }
    let span_line = if spans.is_empty() { None } else { Some(spans) };
    (span_line, rest.trim_start().to_string())
}

fn push_toc_anchor_and_heading(
    mutations: &mut Vec<LineMutation>,
    at: usize,
    span: String,
    heading_line: String,
    replace_heading: bool,
    preserve_span_line: Option<String>,
) {
    mutations.push(LineMutation::Insert {
        at,
        text: heading_line,
        replace: replace_heading,
    });
    if let Some(pres) = preserve_span_line {
        mutations.push(LineMutation::Insert {
            at,
            text: pres,
            replace: false,
        });
    }
    mutations.push(LineMutation::Insert {
        at,
        text: span,
        replace: false,
    });
}

fn queue_toc_heading_mutations(
    mutations: &mut Vec<LineMutation>,
    lines: &[String],
    line_idx: Option<usize>,
    range_start_line: usize,
    span: String,
    title: &str,
    level: u32,
) {
    let prefix = atx_heading_prefix(level);
    if let Some(idx) = line_idx {
        let raw = lines.get(idx).map(String::as_str).unwrap_or("");
        if line_already_has_atx_heading(raw) {
            mutations.push(LineMutation::Insert {
                at: idx,
                text: span,
                replace: false,
            });
            return;
        }
        let (span_line, body) = split_leading_span_anchor_line(raw);
        if !body.is_empty() {
            push_toc_anchor_and_heading(
                mutations,
                idx,
                span,
                format!("{prefix}{body}"),
                true,
                span_line,
            );
            return;
        }
        let next_idx = idx + 1;
        let next_raw = lines.get(next_idx).map(String::as_str).unwrap_or("");
        let (next_span_line, next_body_raw) = split_leading_span_anchor_line(next_raw);
        let next_body = trim_js(&next_body_raw);
        if !next_body.is_empty() {
            push_toc_anchor_and_heading(
                mutations,
                next_idx,
                span,
                format!("{prefix}{next_body}"),
                true,
                next_span_line,
            );
            return;
        }
    }

    let replace = should_replace_line_when_injecting_toc_heading(
        lines
            .get(range_start_line)
            .map(String::as_str)
            .unwrap_or(""),
    );
    push_toc_anchor_and_heading(
        mutations,
        range_start_line,
        span,
        format!("{prefix}{title}"),
        replace,
        None,
    );
}

/// Apply line mutations in descending `at` order (stable sort preserves same-index insertion order).
pub fn apply_line_mutations(lines: &mut Vec<String>, mutations: &[LineMutation]) {
    let mut sorted: Vec<&LineMutation> = mutations.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.at()));
    for m in sorted {
        match m {
            LineMutation::Insert { at, text, replace } => {
                if *replace {
                    if *at < lines.len() {
                        lines[*at] = text.clone();
                    } else {
                        lines.push(text.clone());
                    }
                } else {
                    let pos = (*at).min(lines.len());
                    lines.insert(pos, text.clone());
                }
            }
        }
    }
}

/// Shift spine section ranges after inserting TOC lines.
pub fn shift_spine_section_ranges_for_mutations(
    ranges: &mut [EpubSpineSectionRange],
    mutations: &[LineMutation],
) {
    let mut delta_by_at: BTreeMap<usize, usize> = BTreeMap::new();
    for m in mutations {
        if let LineMutation::Insert {
            at, replace: false, ..
        } = m
        {
            *delta_by_at.entry(*at).or_insert(0) += 1;
        }
    }
    let mut offset = 0usize;
    for (at, delta) in delta_by_at {
        let pos = at + offset;
        for r in ranges.iter_mut() {
            if r.start_line >= pos {
                r.start_line += delta;
            }
            if r.end_line >= pos {
                r.end_line += delta;
            }
        }
        offset += delta;
    }
}

/// Collect TOC ATX heading + `<span id="toc_N">` mutations.
pub fn collect_epub_toc_anchor_mutations(
    lines: &[String],
    section_ranges: &[EpubSpineSectionRange],
    toc_entries: &[EpubTocItem],
    registry: &mut FragmentRegistry,
) -> Vec<LineMutation> {
    if toc_entries.is_empty() || section_ranges.is_empty() {
        return Vec::new();
    }

    let section_by_stem = section_range_by_stem(section_ranges);
    let mut toc_counter_by_stem: HashMap<String, usize> = HashMap::new();
    let mut search_start_by_stem: HashMap<String, usize> = HashMap::new();
    let mut mutations: Vec<LineMutation> = Vec::new();

    for entry in toc_entries {
        let stem = stem_from_ebook_target_id(&entry.target_id);
        let Some(&range_idx) = section_by_stem.get(stem) else {
            continue;
        };
        let range = &section_ranges[range_idx];

        let n = toc_counter_by_stem.get(stem).copied().unwrap_or(0) + 1;
        toc_counter_by_stem.insert(stem.to_string(), n);
        let logical_anchor = format!("{stem}#toc_{n}");
        let pref = format!("toc_{n}");
        let global_frag =
            global_fragment_for_logical_target(registry, &logical_anchor, Some(&pref));
        let span = format_span_anchor(&global_frag);

        let search_start = range.start_line.max(
            search_start_by_stem
                .get(stem)
                .copied()
                .unwrap_or(range.start_line),
        );
        let line_idx =
            find_title_line_in_spine_section(lines, search_start, range.end_line, &entry.title);

        if let Some(hit) = line_idx {
            queue_toc_heading_mutations(
                &mut mutations,
                lines,
                Some(hit),
                range.start_line,
                span,
                &entry.title,
                entry.level,
            );
            search_start_by_stem.insert(stem.to_string(), hit + 1);
        } else {
            queue_toc_heading_mutations(
                &mut mutations,
                lines,
                None,
                range.start_line,
                span,
                &entry.title,
                entry.level,
            );
            search_start_by_stem.insert(stem.to_string(), range.start_line + 1);
        }
    }

    mutations
}

/// Match `^(?:epub|mobi)-\d{4}$` ASCII case-insensitive.
fn is_stem_only_fragment(frag: &str) -> bool {
    let bytes = frag.as_bytes();
    if bytes.len() != 9 {
        return false;
    }
    let prefix_ok = starts_with_ignore_ascii_case(frag, "epub-")
        || starts_with_ignore_ascii_case(frag, "mobi-");
    prefix_ok && bytes[5..9].iter().all(u8::is_ascii_digit)
}

fn normalize_stem_link_label_for_title_match(label: &str) -> String {
    let t = trim_js(label);
    let unwrapped = if t.len() >= 2 && t.starts_with('*') && t.ends_with('*') {
        trim_js(&t[1..t.len() - 1])
    } else {
        trim_js(t.trim_start_matches('*'))
    };
    chapter_title_for_display(unwrapped)
}

fn resolve_stem_link_anchor_line(
    lines: &[String],
    range: &EpubSpineSectionRange,
    search_start: usize,
    title_for_match: &str,
) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let slack = 12usize;
    let from = search_start.min(range.start_line).saturating_sub(slack);
    let to = (range.end_line + slack).min(lines.len() - 1);
    if let Some(toc_line) = find_embedded_toc_span_line_for_title(
        lines,
        from,
        to,
        title_for_match,
        Some(range.start_line),
    ) {
        return Some(toc_line);
    }
    let title_line = find_title_line_in_spine_section(lines, from, to, title_for_match)?;
    if title_line < range.start_line.saturating_sub(slack) || title_line > range.end_line + slack {
        return None;
    }
    Some(title_line)
}

fn link_effective_label(link: &ParsedMdInternalLink) -> &str {
    if link.icon_rel.is_some() {
        if !link.icon_alt.is_empty() {
            &link.icon_alt
        } else {
            &link.text_label
        }
    } else {
        &link.text_label
    }
}

/// Post-process stem-only links `[...](#epub-NNNN)` into concrete `#toc_K` / `#link_K` targets
/// and inject missing target `<span id>` lines.
pub fn inject_stem_only_md_link_anchors(
    lines: &mut Vec<String>,
    section_ranges: &[EpubSpineSectionRange],
    registry: &mut FragmentRegistry,
) {
    if section_ranges.is_empty() || lines.is_empty() {
        return;
    }

    let section_by_stem = section_range_by_stem(section_ranges);
    let mut link_counter_by_stem: HashMap<String, usize> = HashMap::new();
    let mut search_start_by_stem: HashMap<String, usize> = HashMap::new();
    let mut anchor_mutations: Vec<LineMutation> = Vec::new();
    let mut line_rewrites: HashMap<usize, String> = HashMap::new();

    for line_idx in 0..lines.len() {
        let raw_line = &lines[line_idx];
        if !raw_line.contains("](#") {
            continue;
        }
        let parsed_links = scan_md_internal_links_on_line(raw_line);
        if parsed_links.is_empty() {
            continue;
        }

        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for link in &parsed_links {
            if !is_stem_only_fragment(&link.fragment) {
                continue;
            }
            let stem = link.fragment.as_str();
            let Some(&range_idx) = section_by_stem.get(stem) else {
                continue;
            };
            let range = &section_ranges[range_idx];

            let search_start = range.start_line.max(
                search_start_by_stem
                    .get(stem)
                    .copied()
                    .unwrap_or(range.start_line),
            );
            let label = link_effective_label(link);
            let title_for_match = normalize_stem_link_label_for_title_match(if label.is_empty() {
                stem
            } else {
                label
            });

            let slack = 12usize;
            let search_from = search_start.min(range.start_line).saturating_sub(slack);
            let search_to = (range.end_line + slack).min(lines.len() - 1);

            let toc_line = find_embedded_toc_span_line_for_title(
                lines,
                search_from,
                search_to,
                &title_for_match,
                Some(range.start_line),
            );
            let toc_frag = toc_line
                .and_then(|idx| fragment_id_from_span_only_line(&lines[idx]))
                .map(ToString::to_string);

            let unescaped_title = link
                .title_attr
                .as_deref()
                .map(unescape_md_title_attr)
                .map(|s| trim_js(&s).to_string())
                .filter(|s| !s.is_empty());

            if let Some(frag) = toc_frag {
                let replacement = format_md_internal_link(&MdInternalLinkParams {
                    label,
                    fragment: &frag,
                    icon_rel: None,
                    title: unescaped_title.as_deref(),
                    alt: None,
                });
                replacements.push((link.start, link.end, replacement));
                if let Some(tl) = toc_line {
                    search_start_by_stem.insert(stem.to_string(), tl + 1);
                }
                continue;
            }

            let n = link_counter_by_stem.get(stem).copied().unwrap_or(0) + 1;
            link_counter_by_stem.insert(stem.to_string(), n);
            let logical_anchor = format!("{stem}#link_{n}");
            let pref = format!("link_{n}");
            let global_frag =
                global_fragment_for_logical_target(registry, &logical_anchor, Some(&pref));

            let anchor_line =
                resolve_stem_link_anchor_line(lines, range, search_start, &title_for_match);
            let span_line = format_span_anchor(&global_frag);
            if let Some(al) = anchor_line {
                anchor_mutations.push(LineMutation::Insert {
                    at: al,
                    text: span_line,
                    replace: false,
                });
                search_start_by_stem.insert(stem.to_string(), al + 1);
            } else {
                anchor_mutations.push(LineMutation::Insert {
                    at: range.start_line,
                    text: span_line,
                    replace: false,
                });
                search_start_by_stem.insert(stem.to_string(), range.start_line + 1);
            }

            let replacement = md_internal_link_for_logical_target(
                registry,
                &logical_anchor,
                label,
                None,
                unescaped_title.as_deref(),
                None,
                Some(&pref),
            );
            replacements.push((link.start, link.end, replacement));
        }

        if !replacements.is_empty() {
            // Rebuild the line cleanly in one left-to-right pass so multi-link lines never shift offsets.
            let mut rebuilt = String::with_capacity(raw_line.len() + 32);
            let mut cursor = 0usize;
            for (start, end, repl) in replacements {
                if start >= cursor && end <= raw_line.len() {
                    rebuilt.push_str(&raw_line[cursor..start]);
                    rebuilt.push_str(&repl);
                    cursor = end;
                }
            }
            rebuilt.push_str(&raw_line[cursor..]);
            line_rewrites.insert(line_idx, rebuilt);
        }
    }

    for (idx, text) in line_rewrites {
        lines[idx] = text;
    }
    if !anchor_mutations.is_empty() {
        apply_line_mutations(lines, &anchor_mutations);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_toc_span_above_preserved_span_and_atx_heading() {
        let mut lines = vec![
            "<span id=\"orig\"></span>第一章 开端".to_string(),
            "正文段落。".to_string(),
            "".to_string(),
        ];
        let mut ranges = vec![EpubSpineSectionRange {
            stem: "epub-0001".to_string(),
            start_line: 0,
            end_line: 2,
        }];
        let toc = vec![EpubTocItem {
            title: "第一章 开端".to_string(),
            level: 0,
            target_id: "epub-0001".to_string(),
        }];
        let mut reg = FragmentRegistry::new();
        let muts = collect_epub_toc_anchor_mutations(&lines, &ranges, &toc, &mut reg);
        apply_line_mutations(&mut lines, &muts);
        shift_spine_section_ranges_for_mutations(&mut ranges, &muts);

        assert_eq!(lines[0], "<span id=\"toc_1\"></span>");
        assert_eq!(lines[1], "<span id=\"orig\"></span>");
        assert_eq!(lines[2], "# 第一章 开端");
        assert_eq!(lines[3], "正文段落。");
    }
}
