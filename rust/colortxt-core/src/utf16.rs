//! Helpers for JavaScript UTF-16 code-unit offsets and JS whitespace semantics.

/// Matches JavaScript `String.prototype.trim()` and RegExp `\s` whitespace characters.
#[inline]
pub fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

/// Trim leading and trailing JS whitespace (`c.is_whitespace() || c == '\u{FEFF}'`).
#[inline]
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// Count UTF-16 code units in `s` (matches JS `s.length`).
/// Uses a branchless UTF-8 byte count (every non-continuation byte contributes 1;
/// every 4-byte lead byte `>= 0xF0` contributes +1 for the UTF-16 surrogate pair).
#[inline]
pub fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    let mut units = 0usize;
    for &b in s.as_bytes() {
        // Non-continuation byte (`b < 0x80 || b >= 0xC0`) starts a scalar value (+1).
        units += usize::from((b as i8) >= -64);
        // 4-byte UTF-8 lead byte (`b >= 0xF0`) encodes U+10000..=U+10FFFF (+1 extra UTF-16 unit).
        units += usize::from(b >= 0xF0);
    }
    units
}

/// Convert a UTF-8 byte offset within `s` into a 0-based UTF-16 code unit offset.
/// If `byte_idx` is beyond `s.len()`, clamps to `utf16_len(s)`.
#[inline]
pub fn utf8_byte_to_utf16_offset(s: &str, byte_idx: usize) -> u32 {
    let clamped = byte_idx.min(s.len());
    if s.is_ascii() {
        return clamped as u32;
    }
    let mut prefix = clamped;
    while prefix > 0 && !s.is_char_boundary(prefix) {
        prefix -= 1;
    }
    s[..prefix].chars().map(char::len_utf16).sum::<usize>() as u32
}

/// Incrementally advance a `(byte_idx, utf16_idx)` cursor to `target_byte_idx`.
#[inline]
pub fn advance_utf16_offset(s: &str, prev_byte: usize, prev_utf16: u32, target_byte: usize) -> u32 {
    if target_byte <= prev_byte {
        return utf8_byte_to_utf16_offset(s, target_byte);
    }
    let end = target_byte.min(s.len());
    if s.is_ascii() {
        return end as u32;
    }
    let slice = &s[prev_byte..end];
    prev_utf16 + slice.chars().map(char::len_utf16).sum::<usize>() as u32
}

/// Convert a 0-based UTF-16 code unit offset within `s` into a UTF-8 byte index.
/// Clamps to `s.len()` if out of bounds.
#[inline]
pub fn utf16_offset_to_utf8_byte(s: &str, utf16_idx: u32) -> usize {
    let target = utf16_idx as usize;
    if s.is_ascii() {
        return target.min(s.len());
    }
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units >= target {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    s.len()
}

/// Matches `countCharsForLine(line)` in `src/renderer/src/utils/format.ts`:
/// `line.replace(/\s+/g, "").length` (non-whitespace UTF-16 code units).
#[inline]
pub fn count_chars_for_line(line: &str) -> u32 {
    let mut count = 0u32;
    for ch in line.chars() {
        if !is_js_whitespace(ch) {
            count = count.saturating_add(ch.len_utf16() as u32);
        }
    }
    count
}

/// Matches `leadingWhitespaceColumnCount(line)` in `src/renderer/src/chapter.ts`:
/// UTF-16 length of leading `\p{White_Space}+` characters.
#[inline]
pub fn leading_whitespace_column_count(line: &str) -> u32 {
    let mut count = 0u32;
    for ch in line.chars() {
        if ch.is_whitespace() {
            count = count.saturating_add(ch.len_utf16() as u32);
        } else {
            break;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_handle_ascii_cjk_and_surrogate_pairs() {
        let s = "a石😀b";
        // 'a' = 1 unit (byte 0..1)
        // '石' = 1 unit (byte 1..4)
        // '😀' = 2 units (byte 4..8)
        // 'b' = 1 unit (byte 8..9)
        assert_eq!(utf16_len(s), 5);
        assert_eq!(utf8_byte_to_utf16_offset(s, 0), 0);
        assert_eq!(utf8_byte_to_utf16_offset(s, 1), 1);
        assert_eq!(utf8_byte_to_utf16_offset(s, 4), 2);
        assert_eq!(utf8_byte_to_utf16_offset(s, 8), 4);
        assert_eq!(utf8_byte_to_utf16_offset(s, 9), 5);
        assert_eq!(utf16_offset_to_utf8_byte(s, 0), 0);
        assert_eq!(utf16_offset_to_utf8_byte(s, 2), 4);
        assert_eq!(utf16_offset_to_utf8_byte(s, 4), 8);
        assert_eq!(utf16_offset_to_utf8_byte(s, 5), 9);
    }

    #[test]
    fn count_chars_ignores_fullwidth_and_ascii_whitespace() {
        assert_eq!(count_chars_for_line("　　第一章 完美世界\t "), 7);
        assert_eq!(count_chars_for_line("a 😀 b"), 4);
        assert_eq!(count_chars_for_line("   \u{3000}\u{FEFF}"), 0);
    }

    #[test]
    fn leading_whitespace_counts_fullwidth_spaces() {
        assert_eq!(leading_whitespace_column_count("　　正文"), 2);
        assert_eq!(leading_whitespace_column_count("  \t正文"), 3);
        assert_eq!(leading_whitespace_column_count("正文"), 0);
    }
}
