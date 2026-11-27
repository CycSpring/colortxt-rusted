use std::borrow::Cow;

use regex::RegexBuilder;

/// Hybrid compiled regular expression:
/// - Fast linear-time `regex::Regex` when pattern uses standard syntax
/// - Automatic fallback to `fancy_regex::Regex` for lookaround / backreferences
#[derive(Debug, Clone)]
pub enum CompiledRegex {
    Standard(regex::Regex),
    Fancy(Box<fancy_regex::Regex>),
}

/// Convert JavaScript `\uHHHH` (4-hex-digit) escapes into Rust `\u{HHHH}` syntax
/// while leaving already-escaped `\\uHHHH` and `\u{...}` untouched.
pub fn normalize_js_regex_escapes(pattern: &str) -> Cow<'_, str> {
    if !pattern.contains("\\u") {
        return Cow::Borrowed(pattern);
    }
    let bytes = pattern.as_bytes();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut i = 0;
    let mut changed = false;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'\\' {
                out.push_str("\\\\");
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'u'
                && i + 5 < bytes.len()
                && bytes[i + 2] != b'{'
                && bytes[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit)
            {
                out.push_str("\\u{");
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 6]) {
                    out.push_str(hex);
                }
                out.push('}');
                i += 6;
                changed = true;
                continue;
            }
        }
        // Advance one UTF-8 char
        if let Some(ch) = pattern[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(pattern)
    }
}

impl CompiledRegex {
    pub fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String> {
        let normalized = normalize_js_regex_escapes(pattern);
        if let Ok(re) = RegexBuilder::new(&normalized)
            .case_insensitive(case_insensitive)
            .build()
        {
            return Ok(Self::Standard(re));
        }

        let fancy_pattern = if case_insensitive {
            format!("(?i:{normalized})")
        } else {
            normalized.into_owned()
        };
        fancy_regex::Regex::new(&fancy_pattern)
            .map(|re| Self::Fancy(Box::new(re)))
            .map_err(|e| e.to_string())
    }

    /// Return `(full_match, group1, group2)` for the first match in `text`.
    pub fn captures_first_two<'a>(
        &self,
        text: &'a str,
    ) -> Option<(&'a str, Option<&'a str>, Option<&'a str>)> {
        match self {
            Self::Standard(re) => {
                let caps = re.captures(text)?;
                let m0 = caps.get(0)?.as_str();
                let g1 = caps.get(1).map(|m| m.as_str());
                let g2 = caps.get(2).map(|m| m.as_str());
                Some((m0, g1, g2))
            }
            Self::Fancy(re) => {
                let caps = re.captures(text).ok()??;
                let m0 = caps.get(0)?.as_str();
                let g1 = caps.get(1).map(|m| m.as_str());
                let g2 = caps.get(2).map(|m| m.as_str());
                Some((m0, g1, g2))
            }
        }
    }

    /// Collect all non-empty match byte ranges `(start, end)` in `text`,
    /// matching JS `while ((m = reg.exec(text)) != null)` with empty-match skipping.
    pub fn find_all_non_empty(&self, text: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        match self {
            Self::Standard(re) => {
                for m in re.find_iter(text) {
                    if m.start() < m.end() {
                        out.push((m.start(), m.end()));
                    }
                }
            }
            Self::Fancy(re) => {
                let mut pos = 0usize;
                while pos <= text.len() {
                    match re.find_from_pos(text, pos) {
                        Ok(Some(m)) => {
                            if m.start() < m.end() {
                                out.push((m.start(), m.end()));
                                pos = m.end();
                            } else {
                                // Advance by one char on empty match
                                if let Some(ch) = text[m.start()..].chars().next() {
                                    pos = m.start() + ch.len_utf8();
                                } else {
                                    break;
                                }
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        out
    }

    /// Replace all matches using JavaScript `String.prototype.replace` replacement
    /// template semantics (`$$`, `$&`, `` $` ``, `$'`, `$1`..`$99`).
    pub fn replace_all_js(&self, text: &str, replacement: &str) -> String {
        let has_dollar = replacement.contains('$');
        match self {
            Self::Standard(re) => {
                if !has_dollar {
                    return re
                        .replace_all(text, regex::NoExpand(replacement))
                        .into_owned();
                }
                let mut out = String::with_capacity(text.len());
                let mut last = 0usize;
                for caps in re.captures_iter(text) {
                    let Some(m0) = caps.get(0) else {
                        continue;
                    };
                    out.push_str(&text[last..m0.start()]);
                    expand_js_replacement_std(
                        text,
                        m0.start(),
                        m0.end(),
                        &caps,
                        replacement,
                        &mut out,
                    );
                    last = m0.end();
                }
                if last == 0 {
                    return text.to_string();
                }
                out.push_str(&text[last..]);
                out
            }
            Self::Fancy(re) => {
                let mut out = String::with_capacity(text.len());
                let mut last = 0usize;
                let mut pos = 0usize;
                let mut matched_any = false;
                while pos <= text.len() {
                    match re.captures_from_pos(text, pos) {
                        Ok(Some(caps)) => {
                            let Some(m0) = caps.get(0) else {
                                break;
                            };
                            matched_any = true;
                            out.push_str(&text[last..m0.start()]);
                            if has_dollar {
                                expand_js_replacement_fancy(
                                    text,
                                    m0.start(),
                                    m0.end(),
                                    &caps,
                                    replacement,
                                    &mut out,
                                );
                            } else {
                                out.push_str(replacement);
                            }
                            last = m0.end();
                            if m0.start() == m0.end() {
                                if let Some(ch) = text[m0.end()..].chars().next() {
                                    pos = m0.end() + ch.len_utf8();
                                } else {
                                    break;
                                }
                            } else {
                                pos = m0.end();
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                if !matched_any {
                    return text.to_string();
                }
                out.push_str(&text[last..]);
                out
            }
        }
    }
}

fn expand_js_replacement_with<F>(
    full_text: &str,
    match_start: usize,
    match_end: usize,
    num_groups: usize,
    get_group: F,
    replacement: &str,
    out: &mut String,
) where
    F: Fn(usize) -> Option<String>,
{
    let bytes = replacement.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                b'&' => {
                    out.push_str(&full_text[match_start..match_end]);
                    i += 2;
                    continue;
                }
                b'`' => {
                    out.push_str(&full_text[..match_start]);
                    i += 2;
                    continue;
                }
                b'\'' => {
                    out.push_str(&full_text[match_end..]);
                    i += 2;
                    continue;
                }
                d1 if d1.is_ascii_digit() => {
                    let digit1 = (d1 - b'0') as usize;
                    // Check two-digit group $nn first (JS spec: if <= num_groups, use 2 digits)
                    if i + 2 < bytes.len() && bytes[i + 2].is_ascii_digit() {
                        let digit2 = (bytes[i + 2] - b'0') as usize;
                        let two = digit1 * 10 + digit2;
                        if two >= 1 && two < num_groups {
                            if let Some(val) = get_group(two) {
                                out.push_str(&val);
                            }
                            i += 3;
                            continue;
                        }
                    }
                    if digit1 >= 1 && digit1 < num_groups {
                        if let Some(val) = get_group(digit1) {
                            out.push_str(&val);
                        }
                        i += 2;
                        continue;
                    }
                }
                _ => {}
            }
        }
        if let Some(ch) = replacement[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
}

fn expand_js_replacement_std(
    full_text: &str,
    match_start: usize,
    match_end: usize,
    caps: &regex::Captures<'_>,
    replacement: &str,
    out: &mut String,
) {
    expand_js_replacement_with(
        full_text,
        match_start,
        match_end,
        caps.len(),
        |idx| caps.get(idx).map(|m| m.as_str().to_string()),
        replacement,
        out,
    );
}

fn expand_js_replacement_fancy(
    full_text: &str,
    match_start: usize,
    match_end: usize,
    caps: &fancy_regex::Captures<'_>,
    replacement: &str,
    out: &mut String,
) {
    expand_js_replacement_with(
        full_text,
        match_start,
        match_end,
        caps.len(),
        |idx| caps.get(idx).map(|m| m.as_str().to_string()),
        replacement,
        out,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_js_unicode_escapes() {
        assert_eq!(
            normalize_js_regex_escapes(r"[\u4e00-\u9fa5]+\u3000"),
            r"[\u{4e00}-\u{9fa5}]+\u{3000}"
        );
        // Already braced or double-escaped must remain unchanged
        assert_eq!(
            normalize_js_regex_escapes(r"\\u4e00\u{3000}"),
            r"\\u4e00\u{3000}"
        );
    }

    #[test]
    fn hybrid_regex_supports_lookahead_and_js_replacement() {
        let re = CompiledRegex::compile(r"(\w+)(?=\s*章)", false).expect("valid lookahead");
        let replaced = re.replace_all_js("第1章 第2节", "[$1:$&]");
        assert_eq!(replaced, "[第1:第1]章 第2节");
    }

    #[test]
    fn standard_regex_js_dollar_escapes() {
        let re = CompiledRegex::compile(r"(石)(昊)", false).expect("valid regex");
        assert_eq!(re.replace_all_js("石昊!", "$2-$1-$$"), "昊-石-$!");
    }
}
