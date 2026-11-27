use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use regex::Regex;

use crate::CoreResult;

pub const SAMPLE_BYTES: usize = 64 * 1024;
const SHORT_SAMPLE_BYTES: usize = 512;

fn is_western_encoding_label(enc_lower: &str) -> bool {
    matches!(
        enc_lower,
        "ascii"
            | "iso-8859-1"
            | "iso-8859-2"
            | "iso-8859-15"
            | "windows-1250"
            | "windows-1252"
            | "latin1"
            | "latin-1"
            | "cp1252"
    )
}

/// Normalize encoding names to match ColorTxt's `detectTextEncoding.ts` / `iconv-lite` names.
pub fn normalize_encoding_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| {
            if c == '_' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if lower.is_empty() || lower == "utf-8" || lower == "utf8" {
        return "utf8".to_string();
    }
    if lower == "gb2312" || lower == "gbk" || lower == "gb-2312" || lower == "gb18030" {
        return "gb18030".to_string();
    }
    if lower == "utf-16le" || lower == "utf-16-le" || lower == "utf16le" {
        return "utf16le".to_string();
    }
    if lower == "utf-16be" || lower == "utf-16-be" || lower == "utf16be" {
        return "utf16be".to_string();
    }
    trimmed.to_string()
}

/// Map canonical / iconv-lite encoding name to `encoding_rs::Encoding`.
pub fn resolve_encoding(name: &str) -> Option<&'static Encoding> {
    let normalized = normalize_encoding_name(name);
    let label = match normalized.as_str() {
        "utf8" => "utf-8",
        "utf16le" => "utf-16le",
        "utf16be" => "utf-16be",
        "gb18030" => "gb18030",
        other => other,
    };
    Encoding::for_label(label.as_bytes())
}

fn encoding_from_bom(sample: &[u8]) -> Option<&'static str> {
    if sample.len() >= 3 && sample[0] == 0xEF && sample[1] == 0xBB && sample[2] == 0xBF {
        return Some("utf8");
    }
    if sample.len() >= 2 {
        if sample[0] == 0xFF && sample[1] == 0xFE {
            return Some("utf16le");
        }
        if sample[0] == 0xFE && sample[1] == 0xFF {
            return Some("utf16be");
        }
    }
    None
}

#[inline]
fn is_ascii_only(sample: &[u8]) -> bool {
    !sample.iter().any(|&b| b >= 0x80)
}

#[inline]
fn is_valid_utf8(sample: &[u8], allow_trailing_incomplete: bool) -> bool {
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) => {
            if !allow_trailing_incomplete {
                return false;
            }
            // Only accept an incomplete multi-byte character cut cleanly at the end of a sample buffer.
            e.error_len().is_none() && e.valid_up_to() > 0
        }
    }
}

#[inline]
fn is_gbk_lead(byte: u8) -> bool {
    (0x81..=0xFE).contains(&byte)
}

#[inline]
fn is_gbk_trail(byte: u8) -> bool {
    (0x40..=0x7E).contains(&byte) || (0x80..=0xFE).contains(&byte)
}

/// Exact port of `looksLikeGbkFamily` in `detectTextEncoding.ts`.
pub fn looks_like_gbk_family(sample: &[u8]) -> bool {
    let mut i = 0usize;
    let mut has_high_byte = false;
    while i < sample.len() {
        let b = sample[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        has_high_byte = true;
        if !is_gbk_lead(b) {
            return false;
        }
        if i + 1 >= sample.len() {
            return true;
        }
        if !is_gbk_trail(sample[i + 1]) {
            return false;
        }
        i += 2;
    }
    has_high_byte
}

fn is_chinese_locale(locale: Option<&str>) -> bool {
    locale
        .map(|l| l.trim().to_ascii_lowercase().starts_with("zh"))
        .unwrap_or(false)
}

fn detect_encoding_internal(sample: &[u8], locale: Option<&str>, is_truncated: bool) -> String {
    if sample.is_empty() {
        return "utf8".to_string();
    }
    if let Some(bom) = encoding_from_bom(sample) {
        return bom.to_string();
    }
    if is_ascii_only(sample) {
        return "utf8".to_string();
    }
    // Check UTF-8 validity (handling mid-character boundary cut on 64KB samples cleanly).
    let allow_incomplete = is_truncated || sample.len() >= 1024;
    if is_valid_utf8(sample, allow_incomplete) {
        return "utf8".to_string();
    }

    let mut detector = EncodingDetector::new();
    detector.feed(sample, !is_truncated);
    let tld = if is_chinese_locale(locale) {
        Some(b"cn".as_slice())
    } else {
        None
    };
    let (guessed_enc, high_confidence) = detector.guess_assess(tld, true);
    let guessed_name_lower = guessed_enc.name().to_ascii_lowercase();
    let normalized_guess = normalize_encoding_name(guessed_enc.name());

    let looks_gbk = looks_like_gbk_family(sample);
    if looks_gbk {
        if sample.len() < SHORT_SAMPLE_BYTES {
            return "gb18030".to_string();
        }
        if !high_confidence {
            return "gb18030".to_string();
        }
        if is_western_encoding_label(&guessed_name_lower) {
            return "gb18030".to_string();
        }
        if is_chinese_locale(locale) && normalized_guess != "gb18030" && !high_confidence {
            return "gb18030".to_string();
        }
    }

    if !normalized_guess.is_empty() {
        return normalized_guess;
    }

    if looks_gbk {
        return "gb18030".to_string();
    }
    "utf8".to_string()
}

/// Infer text encoding from a byte buffer sample (matching `detectEncodingFromSample` in TS).
pub fn detect_encoding_from_sample(sample: &[u8], locale: Option<&str>) -> String {
    detect_encoding_internal(sample, locale, false)
}

/// Infer text encoding by reading up to 64 KiB from `file_path`.
pub fn detect_file_encoding(file_path: &Path, locale: Option<&str>) -> CoreResult<String> {
    let mut file = File::open(file_path)?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut header = vec![0u8; SAMPLE_BYTES];
    let mut total_read = 0usize;
    while total_read < header.len() {
        let n = file.read(&mut header[total_read..])?;
        if n == 0 {
            break;
        }
        total_read += n;
    }
    if total_read == 0 {
        return Ok("utf8".to_string());
    }
    let is_truncated = (total_read as u64) < file_len;
    Ok(detect_encoding_internal(
        &header[..total_read],
        locale,
        is_truncated,
    ))
}

/// Decode raw bytes with the specified encoding name, stripping matching BOM (like `iconv-lite`).
pub fn decode_bytes(raw: &[u8], encoding_name: &str) -> String {
    let normalized = normalize_encoding_name(encoding_name);
    if normalized == "utf8" {
        let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
        if let Ok(s) = std::str::from_utf8(body) {
            return s.to_string();
        }
        let (cow, _) = encoding_rs::UTF_8.decode_without_bom_handling(body);
        return cow.into_owned();
    }
    let enc = resolve_encoding(&normalized).unwrap_or(encoding_rs::UTF_8);
    let (cow, _) = enc.decode_with_bom_removal(raw);
    cow.into_owned()
}

fn is_utf8_request_charset(charset: Option<&str>) -> bool {
    match charset.map(str::trim) {
        None | Some("") => true,
        Some(cs) => {
            let l = cs.to_ascii_lowercase();
            l == "utf-8" || l == "utf8"
        }
    }
}

fn decode_with_known_encoding(raw: &[u8], encoding_name: &str) -> Option<String> {
    let normalized = normalize_encoding_name(encoding_name);
    let enc = resolve_encoding(&normalized)?;
    if normalized == "utf8" {
        let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
        if let Ok(s) = std::str::from_utf8(body) {
            return Some(s.to_string());
        }
        let (cow, _) = encoding_rs::UTF_8.decode_without_bom_handling(body);
        return Some(cow.into_owned());
    }
    let (cow, _) = enc.decode_with_bom_removal(raw);
    Some(cow.into_owned())
}

fn re_html_meta_charset() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<meta[^>]+charset=["']?\s*([a-z0-9_-]+)"#).ok())
        .as_ref()
}

fn re_generic_charset() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)charset\s*=\s*["']?\s*([a-z0-9_-]+)"#).ok())
        .as_ref()
}

fn re_content_type_charset() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)charset=([^;]+)"#).ok())
        .as_ref()
}

fn parse_html_charset_from_sample(sample: &[u8]) -> Option<String> {
    let slice = &sample[..sample.len().min(8192)];
    let head: String = slice.iter().map(|&b| b as char).collect();
    let matched = re_html_meta_charset()
        .and_then(|re| re.captures(&head))
        .or_else(|| re_generic_charset().and_then(|re| re.captures(&head)))?;
    let enc = matched.get(1)?.as_str().trim();
    if enc.is_empty() {
        return None;
    }
    let normalized = normalize_encoding_name(enc);
    if resolve_encoding(&normalized).is_some() {
        Some(normalized)
    } else {
        Some(enc.to_string())
    }
}

/// Port of `decodeHttpResponseBody` in `src/main/detectTextEncoding.ts`.
pub fn decode_http_body(
    raw: &[u8],
    charset: Option<&str>,
    content_type: Option<&str>,
    locale: Option<&str>,
) -> String {
    if let Some(ct) = content_type {
        if let Some(caps) = re_content_type_charset().and_then(|re| re.captures(ct)) {
            if let Some(m) = caps.get(1) {
                let ct_charset = m.as_str().trim().trim_matches('"').trim_matches('\'');
                if !ct_charset.is_empty() {
                    if let Some(decoded) = decode_with_known_encoding(raw, ct_charset) {
                        return decoded;
                    }
                }
            }
        }
    }

    let req_charset = charset.map(str::trim).filter(|s| !s.is_empty());
    if let Some(rc) = req_charset {
        if !is_utf8_request_charset(Some(rc)) {
            if let Some(decoded) = decode_with_known_encoding(raw, rc) {
                return decoded;
            }
        }
    }

    if let Some(meta_charset) = parse_html_charset_from_sample(raw) {
        if let Some(decoded) = decode_with_known_encoding(raw, &meta_charset) {
            return decoded;
        }
    }

    if is_utf8_request_charset(req_charset) {
        if !is_valid_utf8(raw, false) {
            let detected = detect_encoding_from_sample(raw, Some(locale.unwrap_or("zh-CN")));
            if detected != "utf8" {
                if let Some(decoded) = decode_with_known_encoding(raw, &detected) {
                    return decoded;
                }
            }
        }
        return String::from_utf8_lossy(raw).into_owned();
    }

    if let Some(rc) = req_charset {
        if let Some(decoded) = decode_with_known_encoding(raw, rc) {
            return decoded;
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bom_ascii_utf8_and_gbk() {
        assert_eq!(detect_encoding_from_sample(b"", None), "utf8");
        assert_eq!(detect_encoding_from_sample(b"hello world", None), "utf8");
        assert_eq!(
            detect_encoding_from_sample(b"\xEF\xBB\xBF\xE4\xBD\xA0\xE5\xA5\xBD", None),
            "utf8"
        );
        assert_eq!(
            detect_encoding_from_sample(b"\xFF\xFEa\x00", None),
            "utf16le"
        );
        assert_eq!(
            detect_encoding_from_sample(b"\xFE\xFF\x00a", None),
            "utf16be"
        );
        assert_eq!(
            detect_encoding_from_sample("完美世界 第一章".as_bytes(), Some("zh-CN")),
            "utf8"
        );

        // Encode Chinese in GB18030
        let (gbk_bytes, _, _) = encoding_rs::GB18030.encode("第一章 完美世界 荒天帝石昊");
        assert_eq!(
            detect_encoding_from_sample(&gbk_bytes, Some("zh-CN")),
            "gb18030"
        );
        assert_eq!(
            decode_bytes(&gbk_bytes, "gb18030"),
            "第一章 完美世界 荒天帝石昊"
        );
    }

    #[test]
    fn decodes_http_body_meta_charset_gbk() {
        let html = "<html><head><meta charset=\"gbk\"></head><body>石昊</body></html>";
        let (encoded, _, _) = encoding_rs::GB18030.encode(html);
        let decoded = decode_http_body(&encoded, None, Some("text/html"), Some("zh-CN"));
        assert!(decoded.contains("石昊"));
    }

    #[test]
    fn utf8_bom_is_stripped_on_decode() {
        let mut raw = vec![0xEF, 0xBB, 0xBF];
        raw.extend_from_slice("序章 大荒".as_bytes());
        assert_eq!(decode_bytes(&raw, "utf8"), "序章 大荒");
    }
}
