//! Pure-Rust EPUB 2 & EPUB 3 to ColorTxt Markdown converter.
//!
//! Zero Node/Electron dependencies so both `colortxt-native` (Electron napi-rs) and
//! future Tauri 2 commands can invoke this crate directly.

mod archive;
mod fragments;
mod html_emit;
mod md_links;
mod nav;
mod opf;
mod postprocess;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::archive::{
    percent_decode, resolve_in_zip, zip_dir_of, zip_path_compare_key, EpubArchive,
};
use crate::fragments::trim_js;
use crate::html_emit::{xhtml_to_lines, EpubEmitContext};
use crate::md_links::line_already_has_atx_heading;
use crate::nav::extract_epub_toc_entries;
use crate::opf::load_opf_package;
use crate::postprocess::{
    apply_line_mutations, collect_epub_toc_anchor_mutations, inject_stem_only_md_link_anchors,
    shift_spine_section_ranges_for_mutations, EpubSpineSectionRange,
};

/// Metadata extracted from the EPUB OPF `<metadata>` block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub language: Option<String>,
    /// Exported relative path (e.g. `book.epub.Images/cover.jpg`) if extracted, or OPF cover ZIP path.
    pub cover_image: Option<String>,
}

/// Flattened, deduplicated TOC entry resolved from EPUB 3 `nav.xhtml` or EPUB 2 `toc.ncx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubTocItem {
    pub title: String,
    /// 0-based nesting depth (`0` = `#`, `1` = `##`, ...).
    pub level: u32,
    /// Logical target key (`epub-NNNN` or `epub-NNNN#fragment`).
    pub target_id: String,
}

/// An image extracted from the EPUB archive during conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedImage {
    /// Collision-free file name inside `assets_dir` (e.g. `cover.jpg` or `cover_1.jpg`).
    pub file_name: String,
    /// Relative path emitted into the Markdown document (e.g. `book.epub.Images/cover.jpg`).
    pub relative_path: String,
    /// Raw image bytes from the EPUB archive.
    pub data: Vec<u8>,
}

/// Full in-memory result returned by [`convert_epub_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubConvertBytesResult {
    pub markdown: String,
    pub metadata: EpubMetadata,
    pub toc: Vec<EpubTocItem>,
    pub images: Vec<ExtractedImage>,
    pub spine_count: usize,
    pub chapter_count: usize,
}

/// Disk conversion summary returned by [`convert_epub_file_to_markdown`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubConvertResult {
    pub output_md_path: String,
    pub assets_dir: String,
    pub metadata: EpubMetadata,
    pub markdown_bytes: usize,
    pub line_count: usize,
    pub spine_count: usize,
    pub chapter_count: usize,
    pub image_count: usize,
    pub extracted_images: Vec<String>,
    pub elapsed_ms: u64,
}

fn epub_spine_link_stem(spine_html_index: usize) -> String {
    format!("epub-{spine_html_index:04}")
}

/// Collapse runs of 3+ consecutive newlines to `\n\n`, trim leading/trailing whitespace,
/// and ensure a single trailing `\n` (matching `parseEpub.ts` final join).
fn finalize_markdown_lines(lines: &[String]) -> String {
    let joined = lines.join("\n");
    let mut collapsed = String::with_capacity(joined.len() + 1);
    let mut consecutive_newlines = 0usize;
    for ch in joined.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                collapsed.push('\n');
            }
        } else {
            consecutive_newlines = 0;
            collapsed.push(ch);
        }
    }
    let trimmed = trim_js(&collapsed);
    let mut out = String::with_capacity(trimmed.len() + 1);
    out.push_str(trimmed);
    out.push('\n');
    out
}

/// Convert raw EPUB archive bytes in memory into ColorTxt-compatible Markdown + extracted images.
///
/// `assets_rel_prefix` is the relative directory prefix emitted in Markdown image links
/// (typically `{source_file_name}.Images`, e.g. `"mybook.epub.Images"`).
pub fn convert_epub_bytes(
    epub_bytes: &[u8],
    assets_rel_prefix: &str,
) -> Result<EpubConvertBytesResult, String> {
    let mut archive = EpubArchive::new(epub_bytes)?;
    let opf = load_opf_package(&mut archive)?;

    // Pass 1: Pre-assign `epub-NNNN` stems to all HTML spine items so cross-chapter links
    // (including early HTML TOC pages) resolve to short stems before later chapters are parsed.
    let mut zip_path_to_link_stem: HashMap<String, String> = HashMap::new();
    let mut spine_html_entries: Vec<(String, String)> = Vec::new();
    let mut spine_html_index = 0usize;

    for id in &opf.spine_ids {
        let Some(item) = opf.manifest_item(id) else {
            continue;
        };
        if !item.is_html_content() {
            continue;
        }
        spine_html_index += 1;
        let stem = epub_spine_link_stem(spine_html_index);
        let zip_path = resolve_in_zip(&opf.opf_dir, &item.href);
        let raw_key = zip_path_compare_key(&zip_path);
        zip_path_to_link_stem.insert(raw_key, stem.clone());
        let decoded_key = zip_path_compare_key(&percent_decode(&zip_path));
        zip_path_to_link_stem
            .entry(decoded_key)
            .or_insert_with(|| stem.clone());
        spine_html_entries.push((zip_path, stem));
    }

    // Pass 2: Extract XHTML spine sections in reading order.
    let mut ctx = EpubEmitContext::new(&mut archive, assets_rel_prefix, zip_path_to_link_stem);
    let mut lines: Vec<String> = Vec::new();
    let mut spine_section_ranges: Vec<EpubSpineSectionRange> =
        Vec::with_capacity(spine_html_entries.len());
    let mut processed_spine_count = 0usize;

    for (zip_path, link_stem) in &spine_html_entries {
        let Some(raw_html) = ctx.archive.read_text(zip_path)? else {
            continue;
        };
        processed_spine_count += 1;
        ctx.link_stem = link_stem.clone();
        let html_dir = zip_dir_of(zip_path);

        let section_start = lines.len();
        let chunk = xhtml_to_lines(&raw_html, html_dir, &mut ctx)?;
        for ln in chunk {
            if !trim_js(&ln).is_empty() {
                lines.push(ln);
            }
        }
        lines.push(String::new());
        let section_end = lines.len().saturating_sub(1);
        spine_section_ranges.push(EpubSpineSectionRange {
            stem: link_stem.clone(),
            start_line: section_start,
            end_line: section_end,
        });
    }

    // Pass 3: Parse EPUB3 nav / EPUB2 NCX TOC, inject ATX headings + `<span id="toc_N">`,
    // then rewrite stem-only `#epub-NNNN` links.
    let toc_entries = extract_epub_toc_entries(ctx.archive, &opf, &ctx.zip_path_to_link_stem)?;
    let toc_mutations = collect_epub_toc_anchor_mutations(
        &lines,
        &spine_section_ranges,
        &toc_entries,
        &mut ctx.fragments,
    );
    if !toc_mutations.is_empty() {
        apply_line_mutations(&mut lines, &toc_mutations);
    }
    shift_spine_section_ranges_for_mutations(&mut spine_section_ranges, &toc_mutations);
    inject_stem_only_md_link_anchors(&mut lines, &spine_section_ranges, &mut ctx.fragments);

    let chapter_count = lines
        .iter()
        .filter(|ln| line_already_has_atx_heading(ln))
        .count();

    let markdown = finalize_markdown_lines(&lines);

    // Resolve cover image metadata to exported relative path if that cover was exported.
    let mut metadata = opf.metadata;
    if let Some(ref cover_zip) = opf.cover_zip_path {
        let key = zip_path_compare_key(cover_zip);
        if let Some(exported_rel) = ctx.exported_image_by_zip_key.get(&key) {
            metadata.cover_image = Some(exported_rel.clone());
        }
    }

    Ok(EpubConvertBytesResult {
        markdown,
        metadata,
        toc: toc_entries,
        images: ctx.images,
        spine_count: processed_spine_count,
        chapter_count,
    })
}

/// Probe whether raw bytes are a ZIP-packaged EPUB (`META-INF/container.xml` present) and convert.
/// Mirrors `tryConvertZipAsEpub` in `parseEpub.ts` (for ZIP-packaged `.azw3`/`.mobi` fallback).
pub fn try_convert_zip_as_epub_bytes(
    bytes: &[u8],
    assets_rel_prefix: &str,
) -> Option<EpubConvertBytesResult> {
    let archive = EpubArchive::new(bytes).ok()?;
    if !archive.has_file("META-INF/container.xml") {
        return None;
    }
    drop(archive);
    convert_epub_bytes(bytes, assets_rel_prefix).ok()
}

/// Check whether `assets_dir` is a dedicated `.Images` directory safe to clean before re-writing.
fn should_clean_stale_assets_dir(
    assets_dir: &Path,
    output_md_path: &Path,
    epub_path: &Path,
) -> bool {
    if !assets_dir.exists() || !assets_dir.is_dir() {
        return false;
    }
    if output_md_path.starts_with(assets_dir) || epub_path.starts_with(assets_dir) {
        return false;
    }
    assets_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".images"))
}

/// Convert an EPUB file on disk to a ColorTxt Markdown file and extract referenced images
/// into `assets_dir`.
pub fn convert_epub_file_to_markdown(
    epub_path: &Path,
    output_md_path: &Path,
    assets_dir: &Path,
    assets_rel_prefix: &str,
) -> Result<EpubConvertResult, String> {
    let start = Instant::now();
    let epub_bytes = fs::read(epub_path)
        .map_err(|e| format!("无法读取 EPUB 文件 `{}`: {e}", epub_path.display()))?;

    let converted = convert_epub_bytes(&epub_bytes, assets_rel_prefix)?;

    if let Some(parent) = output_md_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建输出目录 `{}`: {e}", parent.display()))?;
        }
    }

    fs::write(output_md_path, converted.markdown.as_bytes()).map_err(|e| {
        format!(
            "写入 Markdown 文件 `{}` 失败: {e}",
            output_md_path.display()
        )
    })?;

    // Mirror `writeEbookConversionArtifacts`: remove stale `.Images` directory when re-converting.
    if should_clean_stale_assets_dir(assets_dir, output_md_path, epub_path) {
        fs::remove_dir_all(assets_dir)
            .map_err(|e| format!("清理旧图片目录 `{}` 失败: {e}", assets_dir.display()))?;
    }

    let mut extracted_images = Vec::with_capacity(converted.images.len());
    if !converted.images.is_empty() {
        fs::create_dir_all(assets_dir)
            .map_err(|e| format!("无法创建图片目录 `{}`: {e}", assets_dir.display()))?;
        for img in &converted.images {
            let dest = assets_dir.join(&img.file_name);
            fs::write(&dest, &img.data)
                .map_err(|e| format!("写入插图文件 `{}` 失败: {e}", dest.display()))?;
            extracted_images.push(img.relative_path.clone());
        }
    }

    let line_count = converted.markdown.lines().count();
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(EpubConvertResult {
        output_md_path: output_md_path.to_string_lossy().into_owned(),
        assets_dir: assets_dir.to_string_lossy().into_owned(),
        metadata: converted.metadata,
        markdown_bytes: converted.markdown.len(),
        line_count,
        spine_count: converted.spine_count,
        chapter_count: converted.chapter_count,
        image_count: converted.images.len(),
        extracted_images,
        elapsed_ms,
    })
}
