//! ZIP archive access, POSIX path resolution inside EPUB packages, and charset-aware text decoding.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use zip::ZipArchive;

/// Normalize a ZIP path to forward slashes without leading slashes.
pub fn normalize_zip_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

/// Canonical comparison key for ZIP paths (forward slashes, no leading slash, lowercased).
pub fn zip_path_compare_key(path: &str) -> String {
    normalize_zip_path(path).to_lowercase()
}

/// Parent directory of a POSIX path inside a ZIP archive (empty string at package root).
pub fn zip_dir_of(posix_path: &str) -> &str {
    match posix_path.rfind('/') {
        Some(idx) => &posix_path[..idx],
        None => "",
    }
}

/// Last path segment (file name) of a ZIP path, matching `epubLinkKeyFromZipPath`.
pub fn epub_link_key_from_zip_path(zip_path: &str) -> String {
    let norm = zip_path.replace('\\', "/");
    let norm = norm.trim();
    match norm.rsplit('/').next() {
        Some(seg) if !seg.is_empty() => seg.to_string(),
        _ => norm.to_string(),
    }
}

/// Resolve a relative `href` against `base_dir_in_zip` (e.g. `OEBPS/Text` + `../Images/a.jpg` -> `OEBPS/Images/a.jpg`).
/// Strips any `#fragment`.
pub fn resolve_in_zip(base_dir_in_zip: &str, href: &str) -> String {
    let path_only = href.split('#').next().unwrap_or("").trim();
    let base_norm = base_dir_in_zip.replace('\\', "/");
    let mut stack: Vec<&str> = base_norm
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    let href_norm = path_only.replace('\\', "/");
    for seg in href_norm.split('/') {
        if seg == ".." {
            stack.pop();
        } else if !seg.is_empty() && seg != "." {
            stack.push(seg);
        }
    }
    stack.join("/")
}

/// Percent-decode a URI path/href without failing on malformed `%` sequences.
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Indexed ZIP archive reader with O(1) exact, case-insensitive, and percent-decoded lookups.
pub struct EpubArchive<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    exact_index: HashMap<String, usize>,
    lower_index: HashMap<String, usize>,
    decoded_lower_index: HashMap<String, usize>,
}

impl<'a> EpubArchive<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, String> {
        let cursor = Cursor::new(bytes);
        let zip = ZipArchive::new(cursor).map_err(|e| format!("无法打开 EPUB ZIP 归档: {e}"))?;
        let len = zip.len();
        let mut exact_index = HashMap::with_capacity(len);
        let mut lower_index = HashMap::with_capacity(len);
        let mut decoded_lower_index = HashMap::with_capacity(len);

        for i in 0..len {
            if let Some(raw_name) = zip.name_for_index(i) {
                if raw_name.ends_with('/') {
                    continue;
                }
                let norm = normalize_zip_path(raw_name);
                let low = norm.to_lowercase();
                let decoded_low = percent_decode(&norm).to_lowercase();
                exact_index.entry(norm).or_insert(i);
                lower_index.entry(low).or_insert(i);
                decoded_lower_index.entry(decoded_low).or_insert(i);
            }
        }

        Ok(Self {
            zip,
            exact_index,
            lower_index,
            decoded_lower_index,
        })
    }

    fn lookup_index(&self, posix_path: &str) -> Option<usize> {
        let norm = normalize_zip_path(posix_path);
        if let Some(&idx) = self.exact_index.get(&norm) {
            return Some(idx);
        }
        let low = norm.to_lowercase();
        if let Some(&idx) = self.lower_index.get(&low) {
            return Some(idx);
        }
        let decoded = percent_decode(&norm).to_lowercase();
        if let Some(&idx) = self.lower_index.get(&decoded) {
            return Some(idx);
        }
        self.decoded_lower_index.get(&decoded).copied()
    }

    pub fn has_file(&self, posix_path: &str) -> bool {
        self.lookup_index(posix_path).is_some()
    }

    pub fn read_bytes(&mut self, posix_path: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(idx) = self.lookup_index(posix_path) else {
            return Ok(None);
        };
        let mut entry = self
            .zip
            .by_index(idx)
            .map_err(|e| format!("读取 EPUB 条目 `{posix_path}` 失败: {e}"))?;
        if entry.is_dir() {
            return Ok(None);
        }
        let capacity = usize::try_from(entry.size())
            .unwrap_or(0)
            .min(32 * 1024 * 1024);
        let mut buf = Vec::with_capacity(capacity);
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("解压 EPUB 条目 `{posix_path}` 失败: {e}"))?;
        Ok(Some(buf))
    }

    pub fn read_text(&mut self, posix_path: &str) -> Result<Option<String>, String> {
        let Some(bytes) = self.read_bytes(posix_path)? else {
            return Ok(None);
        };
        Ok(Some(decode_epub_text_bytes(&bytes)))
    }
}

/// Decode XML/XHTML/HTML bytes to a UTF-8 `String`, respecting BOM, XML `encoding="..."`,
/// HTML `<meta charset="...">`, fast-path valid UTF-8, and `chardetng` fallback (GB18030/Big5/Shift_JIS/etc.).
pub fn decode_epub_text_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }

    // 1. BOM takes precedence.
    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        let rest = &bytes[bom_len..];
        if enc == encoding_rs::UTF_8 {
            if let Ok(s) = std::str::from_utf8(rest) {
                return s.to_owned();
            }
        }
        let (cow, _) = enc.decode_without_bom_handling(rest);
        return cow.into_owned();
    }

    // 2. Declared XML / HTML charset in ASCII header.
    if let Some(label) = sniff_declared_charset(bytes) {
        if let Some(enc) = Encoding::for_label(label.as_bytes()) {
            if enc == encoding_rs::UTF_8 {
                if let Ok(s) = std::str::from_utf8(bytes) {
                    return s.to_owned();
                }
            } else {
                let (cow, _, _) = enc.decode(bytes);
                return cow.into_owned();
            }
        }
    }

    // 3. Valid UTF-8 fast path.
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }

    // 4. Heuristic charset detection via chardetng (handles GBK/GB18030, Big5, Shift_JIS, Windows-1252, etc.).
    let mut detector = EncodingDetector::new();
    let sample_len = bytes.len().min(64 * 1024);
    detector.feed(&bytes[..sample_len], sample_len == bytes.len());
    let guessed = detector.guess(None, true);
    let (cow, _, _) = guessed.decode(bytes);
    cow.into_owned()
}

/// Extract charset label from `<?xml ... encoding="..."?>` or `<meta ... charset=...>`.
fn sniff_declared_charset(bytes: &[u8]) -> Option<String> {
    let head_len = bytes.len().min(2048);
    let head = &bytes[..head_len];
    // Convert ASCII range losslessly (non-ASCII bytes become spaces so ASCII tags remain searchable).
    let ascii: String = head
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { ' ' })
        .collect();
    let lower = ascii.to_ascii_lowercase();

    // XML declaration: <?xml ... encoding="gbk"?>
    if let Some(xml_start) = lower.find("<?xml") {
        if let Some(rel_end) = lower[xml_start..].find("?>") {
            let decl = &ascii[xml_start..xml_start + rel_end];
            if let Some(val) = extract_attr_value_ci(decl, "encoding") {
                return Some(val);
            }
        }
    }

    // HTML <meta ...> tags
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag = &ascii[start..start + end_rel + 1];
        if let Some(val) = extract_attr_value_ci(tag, "charset") {
            return Some(val);
        }
        if let Some(content) = extract_attr_value_ci(tag, "content") {
            let content_lower = content.to_ascii_lowercase();
            if let Some(idx) = content_lower.find("charset=") {
                let rest = content[idx + "charset=".len()..].trim();
                let end = rest
                    .find(|c: char| c == ';' || c.is_whitespace() || c == '"' || c == '\'')
                    .unwrap_or(rest.len());
                let candidate = rest[..end].trim();
                if !candidate.is_empty() {
                    return Some(candidate.to_string());
                }
            }
        }
        pos = start + end_rel + 1;
    }

    None
}

fn extract_attr_value_ci(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let idx = search_from + rel;
        // Require whitespace or start before attribute name so e.g. `myencoding` does not match.
        let prev_ok = idx == 0
            || lower.as_bytes()[idx - 1].is_ascii_whitespace()
            || lower.as_bytes()[idx - 1] == b'<';
        let after = idx + needle.len();
        if prev_ok {
            let rest = tag[after..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val_part = after_eq.trim_start();
                if let Some(stripped) = val_part.strip_prefix('"') {
                    if let Some(end) = stripped.find('"') {
                        let v = stripped[..end].trim();
                        if !v.is_empty() {
                            return Some(v.to_string());
                        }
                    }
                } else if let Some(stripped) = val_part.strip_prefix('\'') {
                    if let Some(end) = stripped.find('\'') {
                        let v = stripped[..end].trim();
                        if !v.is_empty() {
                            return Some(v.to_string());
                        }
                    }
                } else {
                    let end = val_part
                        .find(|c: char| c.is_whitespace() || c == '>' || c == '/' || c == '?')
                        .unwrap_or(val_part.len());
                    let v = val_part[..end].trim();
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
        search_from = after;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_zip_paths() {
        assert_eq!(
            resolve_in_zip("OEBPS/Text", "../Images/cover.jpg"),
            "OEBPS/Images/cover.jpg"
        );
        assert_eq!(
            resolve_in_zip("OEBPS/Text", "./ch2.xhtml#sec1"),
            "OEBPS/Text/ch2.xhtml"
        );
        assert_eq!(resolve_in_zip("", "OEBPS/content.opf"), "OEBPS/content.opf");
    }

    #[test]
    fn decodes_gbk_and_utf16_bytes() {
        let sample = "<?xml version=\"1.0\" encoding=\"gbk\"?><p>第一章 完美世界</p>";
        let (encoded, _, _) = encoding_rs::GBK.encode(sample);
        let decoded = decode_epub_text_bytes(&encoded);
        assert!(decoded.contains("第一章 完美世界"));

        let utf16_text = "测试UTF16标题";
        let mut utf16_le = vec![0xFF, 0xFE];
        for unit in utf16_text.encode_utf16() {
            utf16_le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_epub_text_bytes(&utf16_le), utf16_text);
    }

    #[test]
    fn percent_decodes_utf8_names() {
        assert_eq!(
            percent_decode("OEBPS/%E7%AC%AC1%E7%AB%A0%20test.xhtml"),
            "OEBPS/第1章 test.xhtml"
        );
        assert_eq!(percent_decode("100%_raw"), "100%_raw");
    }
}
