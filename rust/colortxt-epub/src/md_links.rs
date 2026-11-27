//! Pure-Rust Markdown inline link/image scanner and title plain-text extractor.
//!
//! Mirrors `markdownLinkShared.ts` and `ebookTitleMatch.ts` so TOC matching and stem-only link
//! rewriting match ColorTxt's reader behavior without needing JS `marked`.

use crate::fragments::{
    chapter_title_for_display, is_md_external_link_href, starts_with_ignore_ascii_case, trim_js,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMdInternalLink {
    /// Byte offset start in the line.
    pub start: usize,
    /// Byte offset end (exclusive) in the line.
    pub end: usize,
    pub text_label: String,
    pub icon_alt: String,
    pub icon_rel: Option<String>,
    pub fragment: String,
    pub title_attr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMdExternalLink {
    pub start: usize,
    pub end: usize,
    pub text_label: String,
    pub icon_alt: String,
    pub icon_rel: Option<String>,
    pub url: String,
    pub title_attr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMdStandaloneImage {
    pub start: usize,
    pub end: usize,
    pub alt: String,
    pub url: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdStripToken {
    Internal(ParsedMdInternalLink),
    External(ParsedMdExternalLink),
    Image(ParsedMdStandaloneImage),
}

pub fn unescape_md_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn unescape_md_title_attr(s: &str) -> String {
    s.replace("\\\"", "\"").replace("\\\\", "\\")
}

/// Find matching `]` for `[` at byte index `open_bracket`, respecting backslash escapes and nested `[...]`.
fn find_matching_bracket(s: &str, open_bracket: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_bracket).copied() != Some(b'[') {
        return None;
    }
    let mut i = open_bracket + 1;
    let mut depth = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
        i += 1;
    }
    None
}

/// Parse `(destination [title])` starting at `open_paren` (which must point to `(`).
/// Returns `(close_paren_byte_index, raw_href, optional_title)`.
fn parse_md_paren_dest_and_title(
    s: &str,
    open_paren: usize,
) -> Option<(usize, String, Option<String>)> {
    let bytes = s.as_bytes();
    if bytes.get(open_paren).copied() != Some(b'(') {
        return None;
    }
    let mut i = open_paren + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    // Parse destination: either `<...>` or balanced-paren non-whitespace token.
    let dest = if bytes[i] == b'<' {
        let start = i + 1;
        i += 1;
        let mut buf = String::new();
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                buf.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if bytes[i] == b'>' {
                closed = true;
                i += 1;
                break;
            }
            if bytes[i] == b'\n' || bytes[i] == b'\r' {
                return None;
            }
            let ch = s[i..].chars().next()?;
            buf.push(ch);
            i += ch.len_utf8();
        }
        if !closed || start > bytes.len() {
            return None;
        }
        buf
    } else {
        let mut buf = String::new();
        let mut paren_depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                let next_ch = s[i + 1..].chars().next()?;
                buf.push(next_ch);
                i += 1 + next_ch.len_utf8();
                continue;
            }
            if b == b'(' {
                paren_depth += 1;
                buf.push('(');
                i += 1;
                continue;
            }
            if b == b')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
                buf.push(')');
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                break;
            }
            let ch = s[i..].chars().next()?;
            buf.push(ch);
            i += ch.len_utf8();
        }
        buf
    };

    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }

    // Optional title: `"..."`, `'...'`, or `(...)`
    let mut title: Option<String> = None;
    if i < bytes.len() && matches!(bytes[i], b'"' | b'\'' | b'(') {
        let close_delim = if bytes[i] == b'(' { b')' } else { bytes[i] };
        i += 1;
        let mut tbuf = String::new();
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next_ch = s[i + 1..].chars().next()?;
                tbuf.push(next_ch);
                i += 1 + next_ch.len_utf8();
                continue;
            }
            if bytes[i] == close_delim {
                closed = true;
                i += 1;
                break;
            }
            let ch = s[i..].chars().next()?;
            tbuf.push(ch);
            i += ch.len_utf8();
        }
        if !closed {
            return None;
        }
        let trimmed = trim_js(&tbuf);
        if !trimmed.is_empty() {
            title = Some(trimmed.to_string());
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }

    if bytes.get(i).copied() != Some(b')') {
        return None;
    }

    Some((i, dest, title))
}

fn parse_inline_image_from_link_text(text: &str) -> Option<(String, String)> {
    let src = trim_js(text);
    if !src.starts_with("![") {
        return None;
    }
    let alt_close = find_matching_bracket(src, 1)?;
    let alt = &src[2..alt_close];
    if src.as_bytes().get(alt_close + 1).copied() != Some(b'(') {
        return None;
    }
    let (_, href, _) = parse_md_paren_dest_and_title(src, alt_close + 1)?;
    let href_t = trim_js(&href);
    if href_t.is_empty() {
        None
    } else {
        Some((alt.to_string(), href_t.to_string()))
    }
}

/// Try to parse a Markdown image `![alt](url "title")` starting at `bang`.
pub fn try_parse_image_at(line: &str, bang: usize) -> Option<ParsedMdStandaloneImage> {
    if !line.get(bang..)?.starts_with("![") {
        return None;
    }
    let close_bracket = find_matching_bracket(line, bang + 1)?;
    if line.as_bytes().get(close_bracket + 1).copied() != Some(b'(') {
        return None;
    }
    let (close_paren, href, title) = parse_md_paren_dest_and_title(line, close_bracket + 1)?;
    let url = trim_js(&href);
    if url.is_empty() {
        return None;
    }
    Some(ParsedMdStandaloneImage {
        start: bang,
        end: close_paren + 1,
        alt: line[bang + 2..close_bracket].to_string(),
        url: url.to_string(),
        title,
    })
}

enum ParsedLinkKind {
    Internal(ParsedMdInternalLink),
    External(ParsedMdExternalLink),
}

fn try_parse_link_at(line: &str, open: usize) -> Option<ParsedLinkKind> {
    if line.as_bytes().get(open).copied() != Some(b'[') {
        return None;
    }
    let close_bracket = find_matching_bracket(line, open)?;
    if line.as_bytes().get(close_bracket + 1).copied() != Some(b'(') {
        return None;
    }
    let (close_paren, raw_href, title_attr) =
        parse_md_paren_dest_and_title(line, close_bracket + 1)?;
    let href = trim_js(&raw_href);
    let inner_text = &line[open + 1..close_bracket];
    let icon = parse_inline_image_from_link_text(inner_text);

    let (text_label, icon_alt, icon_rel) = match icon {
        Some((alt, rel)) => (
            String::new(),
            unescape_md_label(&alt),
            Some(unescape_md_label(&rel)),
        ),
        None => (unescape_md_label(inner_text), String::new(), None),
    };

    if let Some(frag_raw) = href.strip_prefix('#') {
        let fragment = trim_js(frag_raw);
        if fragment.is_empty()
            || starts_with_ignore_ascii_case(href, "#http:")
            || starts_with_ignore_ascii_case(href, "#https:")
        {
            return None;
        }
        return Some(ParsedLinkKind::Internal(ParsedMdInternalLink {
            start: open,
            end: close_paren + 1,
            text_label,
            icon_alt,
            icon_rel,
            fragment: fragment.to_string(),
            title_attr,
        }));
    }

    if is_md_external_link_href(href) {
        return Some(ParsedLinkKind::External(ParsedMdExternalLink {
            start: open,
            end: close_paren + 1,
            text_label,
            icon_alt,
            icon_rel,
            url: href.to_string(),
            title_attr,
        }));
    }

    None
}

fn skip_after_image_bracket(line: &str, open_bracket: usize) -> Option<usize> {
    if open_bracket == 0 || line.as_bytes()[open_bracket - 1] != b'!' {
        return None;
    }
    let img = try_parse_image_at(line, open_bracket - 1)?;
    Some(img.end)
}

pub fn scan_md_internal_link_at(line: &str, from: usize) -> Option<ParsedMdInternalLink> {
    let mut pos = from;
    while pos < line.len() {
        let rel = line[pos..].find('[')?;
        let open = pos + rel;
        if let Some(after) = skip_after_image_bracket(line, open) {
            pos = after;
            continue;
        }
        if let Some(ParsedLinkKind::Internal(link)) = try_parse_link_at(line, open) {
            return Some(link);
        }
        pos = open + 1;
    }
    None
}

pub fn scan_md_internal_links_on_line(line: &str) -> Vec<ParsedMdInternalLink> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < line.len() {
        match scan_md_internal_link_at(line, from) {
            Some(link) => {
                from = link.end;
                out.push(link);
            }
            None => break,
        }
    }
    out
}

pub fn scan_next_md_strip_token_at(line: &str, from: usize) -> Option<MdStripToken> {
    let mut pos = from;
    while pos < line.len() {
        let bang = line[pos..].find("![").map(|r| pos + r);
        let open = line[pos..].find('[').map(|r| pos + r);
        if open.is_none() && bang.is_none() {
            return None;
        }
        let link_first = match (open, bang) {
            (Some(o), Some(b)) => o < b,
            (Some(_), None) => true,
            _ => false,
        };
        if link_first {
            if let Some(o) = open {
                if let Some(after) = skip_after_image_bracket(line, o) {
                    pos = after;
                    continue;
                }
                if let Some(kind) = try_parse_link_at(line, o) {
                    return Some(match kind {
                        ParsedLinkKind::Internal(l) => MdStripToken::Internal(l),
                        ParsedLinkKind::External(l) => MdStripToken::External(l),
                    });
                }
                pos = o + 1;
                continue;
            }
        }
        let b = bang?;
        if let Some(img) = try_parse_image_at(line, b) {
            return Some(MdStripToken::Image(img));
        }
        pos = b + 2;
    }
    None
}

pub fn strip_md_links_from_line(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut last = 0;
    let mut from = 0;
    while from < line.len() {
        let Some(tok) = scan_next_md_strip_token_at(line, from) else {
            break;
        };
        let (start, end) = match tok {
            MdStripToken::Internal(l) => (l.start, l.end),
            MdStripToken::External(l) => (l.start, l.end),
            MdStripToken::Image(img) => (img.start, img.end),
        };
        result.push_str(&line[last..start]);
        last = end;
        from = end;
    }
    result.push_str(&line[last..]);
    result
}

/// Strip all `<span id="..."></span>` tags from a line (case-insensitive).
pub fn strip_span_id_anchors(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((start, end)) = find_next_span_id_tag(rest) {
        out.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Match `<span\s+id="[^"]*"\s*></span>` (case-insensitive). Returns `(start_byte, end_byte)`.
fn find_next_span_id_tag(s: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<span") {
        let start = pos + rel;
        if let Some(len) = match_span_id_tag_at(&s[start..]) {
            return Some((start, start + len));
        }
        pos = start + 5;
    }
    None
}

/// If `s` begins with `<span\s+id="[^"]*"\s*></span>` (case-insensitive), returns its byte length.
pub fn match_span_id_tag_at(s: &str) -> Option<usize> {
    if !starts_with_ignore_ascii_case(s, "<span") {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 5;
    let ws_start = i;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i == ws_start {
        return None;
    }
    if !starts_with_ignore_ascii_case(&s[i..], "id=\"") {
        return None;
    }
    i += 4;
    let close_quote_rel = s[i..].find('"')?;
    i += close_quote_rel + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if !starts_with_ignore_ascii_case(&s[i..], "></span>") {
        return None;
    }
    Some(i + "></span>".len())
}

/// Strip leading `^\s{0,3}#{1,6}\s+` ATX heading prefix if present.
pub fn strip_leading_atx_prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut spaces = 0;
    while i < bytes.len() && spaces < 3 && bytes[i] == b' ' {
        i += 1;
        spaces += 1;
    }
    let hash_start = i;
    while i < bytes.len() && bytes[i] == b'#' {
        i += 1;
    }
    let hash_count = i - hash_start;
    if hash_count == 0 || hash_count > 6 {
        return line;
    }
    let ws_start = i;
    for c in line[i..].chars() {
        if c.is_whitespace() {
            i += c.len_utf8();
        } else {
            break;
        }
    }
    if i == ws_start {
        return line;
    }
    &line[i..]
}

pub fn line_already_has_atx_heading(line: &str) -> bool {
    strip_leading_atx_prefix(line).len() != line.len()
}

/// Mirrors `plainTextForEbookTitleMatch` in `ebookTitleMatch.ts`.
pub fn plain_text_for_ebook_title_match(raw_line: &str) -> String {
    let first = raw_line
        .split('\n')
        .next()
        .unwrap_or(raw_line)
        .trim_end_matches('\r');
    let no_spans = strip_span_id_anchors(first);
    let no_atx = strip_leading_atx_prefix(&no_spans);
    let no_links = strip_md_links_from_line(no_atx);
    chapter_title_for_display(&no_links)
}

/// Mirrors `isMdInternalLinkOnlyLine` in `ebookSpineLineMatch.ts`.
pub fn is_md_internal_link_only_line(line: &str) -> bool {
    let trimmed = trim_js(line);
    if !trimmed.starts_with('[') {
        return false;
    }
    match scan_md_internal_link_at(trimmed, 0) {
        Some(link) => link.start == 0 && link.end == trimmed.len(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_internal_and_icon_links() {
        let line = "正文[![注](book.epub.Images/i.png)](#f_1 \"注释\")以及[第二章](#epub-0002)";
        let links = scan_md_internal_links_on_line(line);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].fragment, "f_1");
        assert_eq!(links[0].icon_rel.as_deref(), Some("book.epub.Images/i.png"));
        assert_eq!(links[0].title_attr.as_deref(), Some("注释"));
        assert_eq!(links[1].fragment, "epub-0002");
        assert_eq!(links[1].text_label, "第二章");
    }

    #[test]
    fn strips_spans_atx_and_links_for_title_match() {
        let line = "<span id=\"c1\"></span>## 第一章 初遇[注](#f_1)";
        assert_eq!(plain_text_for_ebook_title_match(line), "第一章 初遇");
    }
}
