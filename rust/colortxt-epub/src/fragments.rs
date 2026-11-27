//! Fragment allocation, footnote fragment compacting, and ColorTxt Markdown link/anchor/image formatting.
//!
//! Mirrors `ebookFootnoteLinkFragments.ts` and `ebookMarkdownEmit.ts`.

use std::collections::{HashMap, HashSet};

const MD_LINK_HINT_MAX: usize = 40;

/// JS `\s` whitespace predicate (Rust `char::is_whitespace()` plus BOM `\u{FEFF}`).
pub fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

/// Trim leading/trailing JS whitespace.
pub fn trim_js(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// Replace runs of JS whitespace (including `\u{00A0}` and `\u{3000}`) with a single ASCII space and trim.
pub fn normalize_space(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if is_js_whitespace(c) {
            if !out.is_empty() {
                in_ws = true;
            }
        } else {
            if in_ws {
                out.push(' ');
                in_ws = false;
            }
            out.push(c);
        }
    }
    out
}

/// Mirrors `chapterTitleForDisplay` in `chapter.ts`: strip zero-width chars and trim.
pub fn chapter_title_for_display(s: &str) -> String {
    let stripped: String = s
        .chars()
        .filter(|&c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}'))
        .collect();
    trim_js(&stripped).to_string()
}

/// Case-insensitive ASCII prefix strip returning the remaining non-empty slice.
fn strip_ascii_prefix_nonempty<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() <= prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Case-insensitive ASCII prefix test.
pub fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// `footnote_1_2` -> `f_1_2`, `footnote_ref_1_2` -> `fr_1_2`,
/// `endnote_1` -> `en_1`, `endnote_ref_1` -> `er_1`.
pub fn compact_footnote_link_fragment(frag: &str) -> String {
    let t = trim_js(frag);
    if t.is_empty() {
        return String::new();
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(t, "footnote_ref_") {
        return format!("fr_{rest}");
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(t, "endnote_ref_") {
        return format!("er_{rest}");
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(t, "footnote_") {
        return format!("f_{rest}");
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(t, "endnote_") {
        return format!("en_{rest}");
    }
    t.to_string()
}

pub fn is_footnote_body_logical_target(target_id: &str) -> bool {
    let Some(hash) = target_id.rfind('#') else {
        return false;
    };
    let frag = trim_js(&target_id[hash + 1..]);
    if starts_with_ignore_ascii_case(frag, "fr_")
        || starts_with_ignore_ascii_case(frag, "er_")
        || starts_with_ignore_ascii_case(frag, "footnote_ref_")
        || starts_with_ignore_ascii_case(frag, "endnote_ref_")
    {
        return false;
    }
    starts_with_ignore_ascii_case(frag, "f_")
        || starts_with_ignore_ascii_case(frag, "en_")
        || starts_with_ignore_ascii_case(frag, "footnote_")
        || starts_with_ignore_ascii_case(frag, "endnote_")
}

pub fn footnote_ref_raw_id_from_body_logical_target(body_target_id: &str) -> Option<String> {
    let hash = body_target_id.rfind('#')?;
    let frag = trim_js(&body_target_id[hash + 1..]);
    if let Some(rest) = frag.strip_prefix("f_") {
        return Some(format!("footnote_ref_{rest}"));
    }
    if let Some(rest) = frag.strip_prefix("en_") {
        return Some(format!("endnote_ref_{rest}"));
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(frag, "footnote_") {
        return Some(format!("footnote_ref_{rest}"));
    }
    if let Some(rest) = strip_ascii_prefix_nonempty(frag, "endnote_") {
        return Some(format!("endnote_ref_{rest}"));
    }
    None
}

pub fn is_footnote_ref_raw_element_id(id: &str) -> bool {
    let t = trim_js(id);
    starts_with_ignore_ascii_case(t, "footnote_ref_")
        || starts_with_ignore_ascii_case(t, "endnote_ref_")
}

pub fn footnote_ref_logical_target_from_body(body_target_id: &str) -> Option<String> {
    let raw_ref_id = footnote_ref_raw_id_from_body_logical_target(body_target_id)?;
    let hash = body_target_id.rfind('#')?;
    Some(format!("{}#{raw_ref_id}", &body_target_id[..hash]))
}

/// Book-wide unique fragment allocator (`epub-0003#f_1` -> `f_1` / `f_1_2`).
#[derive(Debug, Default)]
pub struct FragmentRegistry {
    used: HashSet<String>,
    logical_to_global: HashMap<String, String>,
}

impl FragmentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allocate(&mut self, logical_key: &str, preferred_frag: &str) -> String {
        let key = trim_js(logical_key);
        if let Some(existing) = self.logical_to_global.get(key) {
            return existing.clone();
        }
        let pref = trim_js(preferred_frag);
        let base = sanitize_fragment(if pref.is_empty() { "a" } else { pref });
        let mut candidate = base.clone();
        let mut n = 2usize;
        while self.used.contains(&candidate) {
            candidate = format!("{base}_{n}");
            n += 1;
        }
        self.used.insert(candidate.clone());
        self.logical_to_global
            .insert(key.to_string(), candidate.clone());
        candidate
    }
}

pub fn sanitize_fragment(frag: &str) -> String {
    let replaced: String = frag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = replaced.trim_start_matches('-');
    if trimmed.is_empty() {
        "a".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn format_span_anchor(fragment: &str) -> String {
    let id = trim_js(fragment);
    if id.is_empty() {
        return String::new();
    }
    format!("<span id=\"{}\"></span>", escape_html_attr(id))
}

fn escape_md_link_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out
}

fn truncate_hint(s: &str, max_chars: usize) -> String {
    let norm = normalize_space(s);
    if norm.is_empty() {
        return String::new();
    }
    if norm.chars().count() <= max_chars {
        norm
    } else {
        norm.chars().take(max_chars).collect()
    }
}

pub fn format_md_link_title_attr(title: Option<&str>, alt: Option<&str>) -> String {
    let h1 = title
        .map(|t| truncate_hint(t, MD_LINK_HINT_MAX))
        .unwrap_or_default();
    let hint = if !h1.is_empty() {
        h1
    } else {
        alt.map(|a| truncate_hint(a, MD_LINK_HINT_MAX))
            .unwrap_or_default()
    };
    if hint.is_empty() {
        String::new()
    } else {
        format!(" \"{}\"", escape_md_link_title(&hint))
    }
}

/// CommonMark destination escaping matching `escapeMdUrl`.
pub fn escape_md_url(s: &str) -> String {
    let t = trim_js(s);
    if t.is_empty() {
        return String::new();
    }
    if t.chars().any(is_js_whitespace) {
        let mut out = String::with_capacity(t.len() + 2);
        out.push('<');
        for c in t.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '>' => out.push_str("\\>"),
                _ => out.push(c),
            }
        }
        out.push('>');
        out
    } else {
        let mut out = String::with_capacity(t.len());
        for c in t.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '(' => out.push_str("\\("),
                ')' => out.push_str("\\)"),
                _ => out.push(c),
            }
        }
        out
    }
}

pub fn is_md_external_link_href(href: &str) -> bool {
    let h = trim_js(href);
    starts_with_ignore_ascii_case(h, "http://")
        || starts_with_ignore_ascii_case(h, "https://")
        || starts_with_ignore_ascii_case(h, "mailto:")
}

pub struct MdInternalLinkParams<'a> {
    pub label: &'a str,
    pub fragment: &'a str,
    pub icon_rel: Option<&'a str>,
    pub title: Option<&'a str>,
    pub alt: Option<&'a str>,
}

pub fn format_md_internal_link(params: &MdInternalLinkParams<'_>) -> String {
    let frag = trim_js(params.fragment);
    if frag.is_empty() {
        return params.label.to_string();
    }
    let title_attr = format_md_link_title_attr(params.title, params.alt);
    if let Some(icon) = params.icon_rel.map(trim_js).filter(|s| !s.is_empty()) {
        let alt_candidate = params
            .alt
            .filter(|a| !trim_js(a).is_empty())
            .or(params.title)
            .unwrap_or("");
        let alt = truncate_hint(alt_candidate, MD_LINK_HINT_MAX);
        let alt_str = if alt.is_empty() { "注" } else { &alt };
        return format!(
            "[![{alt_str}]({})](#{frag}{title_attr})",
            escape_md_url(icon)
        );
    }

    let label = normalize_space(params.label);
    if !label.is_empty() {
        format!("[{label}](#{frag}{title_attr})")
    } else {
        format!("[](#{frag}{title_attr})")
    }
}

pub fn format_md_external_link(
    label: &str,
    url: &str,
    title: Option<&str>,
    alt: Option<&str>,
) -> String {
    let u = trim_js(url);
    if u.is_empty() {
        return label.to_string();
    }
    let title_attr = format_md_link_title_attr(title, alt);
    let label_norm = normalize_space(label);
    let escaped_url = escape_md_url(u);
    if !label_norm.is_empty() {
        format!("[{label_norm}]({escaped_url}{title_attr})")
    } else {
        format!("[]({escaped_url}{title_attr})")
    }
}

pub fn format_md_block_image(rel: &str, alt: &str) -> String {
    let url = trim_js(rel);
    if url.is_empty() {
        return String::new();
    }
    let alt_t = trim_js(alt);
    let alt_out = if alt_t.is_empty() { " " } else { alt_t };
    format!("![{alt_out}]({})", escape_md_url(url))
}

pub fn global_fragment_for_logical_target(
    registry: &mut FragmentRegistry,
    logical_target_id: &str,
    preferred_frag: Option<&str>,
) -> String {
    let tid = trim_js(logical_target_id);
    let pref = preferred_frag
        .map(trim_js)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if let Some(hash) = tid.rfind('#') {
                tid[hash + 1..].to_string()
            } else {
                tid.chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect()
            }
        });
    registry.allocate(tid, &pref)
}

pub fn span_anchor_for_logical_target(
    registry: &mut FragmentRegistry,
    logical_target_id: &str,
    preferred_frag: Option<&str>,
) -> String {
    let frag = global_fragment_for_logical_target(registry, logical_target_id, preferred_frag);
    format_span_anchor(&frag)
}

pub fn md_internal_link_for_logical_target(
    registry: &mut FragmentRegistry,
    logical_target_id: &str,
    label: &str,
    icon_rel: Option<&str>,
    title: Option<&str>,
    alt: Option<&str>,
    preferred_frag: Option<&str>,
) -> String {
    let frag = global_fragment_for_logical_target(registry, logical_target_id, preferred_frag);
    format_md_internal_link(&MdInternalLinkParams {
        label,
        fragment: &frag,
        icon_rel,
        title,
        alt,
    })
}

/// ATX heading prefix: level 0 -> `# `, level 1 -> `## `, ..., capped at 6 `#`s.
pub fn atx_heading_prefix(level: u32) -> String {
    let count = (level.saturating_add(1)).clamp(1, 6) as usize;
    let mut s = String::with_capacity(count + 1);
    for _ in 0..count {
        s.push('#');
    }
    s.push(' ');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_footnote_fragments() {
        assert_eq!(compact_footnote_link_fragment("footnote_1_2"), "f_1_2");
        assert_eq!(compact_footnote_link_fragment("footnote_ref_1_2"), "fr_1_2");
        assert_eq!(compact_footnote_link_fragment("ENDNOTE_3"), "en_3");
        assert_eq!(compact_footnote_link_fragment("endnote_ref_3"), "er_3");
        assert_eq!(compact_footnote_link_fragment("sec_1"), "sec_1");
    }

    #[test]
    fn allocates_unique_fragments() {
        let mut reg = FragmentRegistry::new();
        assert_eq!(reg.allocate("epub-0001#f_1", "f_1"), "f_1");
        assert_eq!(reg.allocate("epub-0001#f_1", "f_1"), "f_1");
        assert_eq!(reg.allocate("epub-0002#f_1", "f_1"), "f_1_2");
        assert_eq!(reg.allocate("epub-0003#---", "---"), "a");
    }

    #[test]
    fn formats_links_and_images() {
        assert_eq!(
            format_md_block_image("book.epub.Images/a (1).jpg", ""),
            "![ ](<book.epub.Images/a (1).jpg>)"
        );
        assert_eq!(
            format_md_block_image("book.epub.Images/a(1).jpg", ""),
            "![ ](book.epub.Images/a\\(1\\).jpg)"
        );
        assert_eq!(
            format_md_internal_link(&MdInternalLinkParams {
                label: "注",
                fragment: "f_1",
                icon_rel: Some("book.epub.Images/note.png"),
                title: Some("注释1"),
                alt: None,
            }),
            "[![注释1](book.epub.Images/note.png)](#f_1 \"注释1\")"
        );
    }
}
