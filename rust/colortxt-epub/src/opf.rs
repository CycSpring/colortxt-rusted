//! `META-INF/container.xml` and OPF package parser (EPUB 2 & EPUB 3).

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};

use crate::archive::{resolve_in_zip, zip_dir_of, EpubArchive};
use crate::fragments::{normalize_space, trim_js};
use crate::EpubMetadata;

#[derive(Debug, Clone)]
pub struct ManifestItem {
    pub href: String,
    pub media_type: String,
    pub properties: String,
}

impl ManifestItem {
    pub fn has_property(&self, prop: &str) -> bool {
        self.properties
            .split_whitespace()
            .any(|p| p.eq_ignore_ascii_case(prop))
    }

    pub fn is_html_content(&self) -> bool {
        if self.media_type.starts_with("image/") {
            return false;
        }
        let lower = self.href.to_ascii_lowercase();
        lower.ends_with(".xhtml")
            || lower.ends_with(".html")
            || lower.ends_with(".htm")
            || self.media_type == "application/xhtml+xml"
            || self.media_type == "text/html"
    }
}

#[derive(Debug, Clone)]
pub struct OpfPackage {
    pub opf_dir: String,
    pub metadata: EpubMetadata,
    pub cover_zip_path: Option<String>,
    pub manifest: Vec<ManifestItem>,
    pub manifest_by_id: HashMap<String, usize>,
    pub spine_ids: Vec<String>,
    pub nav_href: Option<String>,
    pub ncx_href: Option<String>,
}

impl OpfPackage {
    pub fn manifest_item(&self, id: &str) -> Option<&ManifestItem> {
        self.manifest_by_id
            .get(id)
            .and_then(|&idx| self.manifest.get(idx))
    }
}

pub fn parse_xml_tolerant(xml: &str) -> Result<Document<'_>, String> {
    let opts = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(xml, opts).map_err(|e| e.to_string())
}

/// Extract OPF relative path from `META-INF/container.xml`.
pub fn parse_container_opf_path(container_xml: &str) -> Result<String, String> {
    if let Ok(doc) = parse_xml_tolerant(container_xml) {
        for node in doc.descendants() {
            if node.is_element() && node.tag_name().name().eq_ignore_ascii_case("rootfile") {
                if let Some(fp) = node.attribute("full-path") {
                    let trimmed = trim_js(fp);
                    if !trimmed.is_empty() {
                        return Ok(trimmed
                            .replace('\\', "/")
                            .trim_start_matches('/')
                            .to_string());
                    }
                }
            }
        }
    }

    // Fallback: HTML/lenient tag scan if XML has non-standard DTD/characters.
    let doc = scraper::Html::parse_document(container_xml);
    if let Ok(sel) = scraper::Selector::parse("rootfile[full-path]") {
        if let Some(el) = doc.select(&sel).next() {
            if let Some(fp) = el.value().attr("full-path") {
                let trimmed = trim_js(fp);
                if !trimmed.is_empty() {
                    return Ok(trimmed
                        .replace('\\', "/")
                        .trim_start_matches('/')
                        .to_string());
                }
            }
        }
    }

    Err("EPUB container 未找到 OPF 路径".to_string())
}

/// Load and parse `META-INF/container.xml` and the referenced OPF package.
pub fn load_opf_package(archive: &mut EpubArchive<'_>) -> Result<OpfPackage, String> {
    let container_xml = archive
        .read_text("META-INF/container.xml")?
        .ok_or_else(|| "EPUB 缺少 META-INF/container.xml".to_string())?;

    let opf_path = parse_container_opf_path(&container_xml)?;
    let opf_dir = zip_dir_of(&opf_path).to_string();

    let opf_xml = archive
        .read_text(&opf_path)?
        .ok_or_else(|| format!("无法读取 OPF 文件: {opf_path}"))?;

    parse_opf_xml(&opf_xml, &opf_dir)
}

pub fn parse_opf_xml(opf_xml: &str, opf_dir: &str) -> Result<OpfPackage, String> {
    if let Ok(doc) = parse_xml_tolerant(opf_xml) {
        return Ok(extract_opf_from_roxml(&doc, opf_dir));
    }
    Ok(extract_opf_from_html_fallback(opf_xml, opf_dir))
}

fn collect_node_text(node: Node<'_, '_>) -> String {
    let mut s = String::new();
    for desc in node.descendants() {
        if desc.is_text() {
            if let Some(t) = desc.text() {
                s.push_str(t);
            }
        }
    }
    normalize_space(&s)
}

fn extract_opf_from_roxml(doc: &Document<'_>, opf_dir: &str) -> OpfPackage {
    let mut title: Option<String> = None;
    let mut author: Option<String> = None;
    let mut language: Option<String> = None;
    let mut meta_cover_id: Option<String> = None;
    let mut manifest: Vec<ManifestItem> = Vec::new();
    let mut manifest_by_id: HashMap<String, usize> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut spine_toc_id: Option<String> = None;

    for node in doc.descendants().filter(|n| n.is_element()) {
        let local = node.tag_name().name();
        if local.eq_ignore_ascii_case("metadata") {
            for child in node.children().filter(|n| n.is_element()) {
                let cname = child.tag_name().name();
                if cname.eq_ignore_ascii_case("title") && title.is_none() {
                    let t = collect_node_text(child);
                    if !t.is_empty() {
                        title = Some(t);
                    }
                } else if cname.eq_ignore_ascii_case("creator") && author.is_none() {
                    let t = collect_node_text(child);
                    if !t.is_empty() {
                        author = Some(t);
                    }
                } else if cname.eq_ignore_ascii_case("language") && language.is_none() {
                    let t = collect_node_text(child);
                    if !t.is_empty() {
                        language = Some(t);
                    }
                } else if cname.eq_ignore_ascii_case("meta") {
                    if let (Some(name), Some(content)) =
                        (child.attribute("name"), child.attribute("content"))
                    {
                        if name.eq_ignore_ascii_case("cover") && meta_cover_id.is_none() {
                            let c = trim_js(content);
                            if !c.is_empty() {
                                meta_cover_id = Some(c.to_string());
                            }
                        }
                    }
                }
            }
        } else if local.eq_ignore_ascii_case("manifest") {
            for item in node.children().filter(|n| n.is_element()) {
                if !item.tag_name().name().eq_ignore_ascii_case("item") {
                    continue;
                }
                let Some(id) = item.attribute("id").map(trim_js).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Some(href) = item
                    .attribute("href")
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let media_type = item
                    .attribute("media-type")
                    .map(|s| trim_js(s).to_ascii_lowercase())
                    .unwrap_or_default();
                let properties = item
                    .attribute("properties")
                    .map(|s| trim_js(s).to_ascii_lowercase())
                    .unwrap_or_default();
                let idx = manifest.len();
                manifest_by_id.insert(id.to_string(), idx);
                manifest.push(ManifestItem {
                    href: href.to_string(),
                    media_type,
                    properties,
                });
            }
        } else if local.eq_ignore_ascii_case("spine") {
            if spine_toc_id.is_none() {
                spine_toc_id = node
                    .attribute("toc")
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            for itemref in node.children().filter(|n| n.is_element()) {
                if !itemref.tag_name().name().eq_ignore_ascii_case("itemref") {
                    continue;
                }
                if let Some(idref) = itemref
                    .attribute("idref")
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                {
                    spine_ids.push(idref.to_string());
                }
            }
        }
    }

    finalize_opf(
        opf_dir,
        RawOpfParts {
            title,
            author,
            language,
            meta_cover_id,
            manifest,
            manifest_by_id,
            spine_ids,
            spine_toc_id,
        },
    )
}

fn extract_opf_from_html_fallback(opf_xml: &str, opf_dir: &str) -> OpfPackage {
    let doc = scraper::Html::parse_document(opf_xml);
    let mut title: Option<String> = None;
    let mut author: Option<String> = None;
    let mut language: Option<String> = None;
    let mut meta_cover_id: Option<String> = None;
    let mut manifest: Vec<ManifestItem> = Vec::new();
    let mut manifest_by_id: HashMap<String, usize> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut spine_toc_id: Option<String> = None;

    for el in doc.tree.nodes().filter_map(scraper::ElementRef::wrap) {
        let name = el.value().name();
        let local = name.rsplit(':').next().unwrap_or(name);
        if local.eq_ignore_ascii_case("title") && title.is_none() {
            let t = normalize_space(&el.text().collect::<String>());
            if !t.is_empty() {
                title = Some(t);
            }
        } else if local.eq_ignore_ascii_case("creator") && author.is_none() {
            let t = normalize_space(&el.text().collect::<String>());
            if !t.is_empty() {
                author = Some(t);
            }
        } else if local.eq_ignore_ascii_case("language") && language.is_none() {
            let t = normalize_space(&el.text().collect::<String>());
            if !t.is_empty() {
                language = Some(t);
            }
        } else if local.eq_ignore_ascii_case("meta") && meta_cover_id.is_none() {
            if let (Some(n), Some(c)) = (el.value().attr("name"), el.value().attr("content")) {
                if n.eq_ignore_ascii_case("cover") {
                    let ct = trim_js(c);
                    if !ct.is_empty() {
                        meta_cover_id = Some(ct.to_string());
                    }
                }
            }
        } else if local.eq_ignore_ascii_case("item") {
            if let (Some(id), Some(href)) = (el.value().attr("id"), el.value().attr("href")) {
                let id_t = trim_js(id);
                let href_t = trim_js(href);
                if !id_t.is_empty() && !href_t.is_empty() {
                    let media_type = el
                        .value()
                        .attr("media-type")
                        .map(|s| trim_js(s).to_ascii_lowercase())
                        .unwrap_or_default();
                    let properties = el
                        .value()
                        .attr("properties")
                        .map(|s| trim_js(s).to_ascii_lowercase())
                        .unwrap_or_default();
                    let idx = manifest.len();
                    manifest_by_id.insert(id_t.to_string(), idx);
                    manifest.push(ManifestItem {
                        href: href_t.to_string(),
                        media_type,
                        properties,
                    });
                }
            }
        } else if local.eq_ignore_ascii_case("spine") && spine_toc_id.is_none() {
            spine_toc_id = el
                .value()
                .attr("toc")
                .map(trim_js)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
        } else if local.eq_ignore_ascii_case("itemref") {
            if let Some(idref) = el
                .value()
                .attr("idref")
                .map(trim_js)
                .filter(|s| !s.is_empty())
            {
                spine_ids.push(idref.to_string());
            }
        }
    }

    finalize_opf(
        opf_dir,
        RawOpfParts {
            title,
            author,
            language,
            meta_cover_id,
            manifest,
            manifest_by_id,
            spine_ids,
            spine_toc_id,
        },
    )
}

struct RawOpfParts {
    title: Option<String>,
    author: Option<String>,
    language: Option<String>,
    meta_cover_id: Option<String>,
    manifest: Vec<ManifestItem>,
    manifest_by_id: HashMap<String, usize>,
    spine_ids: Vec<String>,
    spine_toc_id: Option<String>,
}

fn finalize_opf(opf_dir: &str, parts: RawOpfParts) -> OpfPackage {
    let RawOpfParts {
        title,
        author,
        language,
        meta_cover_id,
        manifest,
        manifest_by_id,
        spine_ids,
        spine_toc_id,
    } = parts;
    let nav_href = manifest
        .iter()
        .find(|m| m.has_property("nav"))
        .map(|m| m.href.clone());

    let ncx_href = spine_toc_id
        .as_deref()
        .and_then(|id| manifest_by_id.get(id).and_then(|&idx| manifest.get(idx)))
        .or_else(|| {
            manifest
                .iter()
                .find(|m| m.media_type == "application/x-dtbncx+xml")
        })
        .map(|m| m.href.clone());

    let cover_href = manifest
        .iter()
        .find(|m| m.has_property("cover-image"))
        .or_else(|| {
            meta_cover_id
                .as_deref()
                .and_then(|id| manifest_by_id.get(id).and_then(|&idx| manifest.get(idx)))
        })
        .filter(|m| m.media_type.starts_with("image/") || has_image_extension(&m.href))
        .map(|m| m.href.clone());

    let cover_zip_path = cover_href.map(|h| resolve_in_zip(opf_dir, &h));

    OpfPackage {
        opf_dir: opf_dir.to_string(),
        metadata: EpubMetadata {
            title,
            author,
            language,
            cover_image: cover_zip_path.clone(),
        },
        cover_zip_path,
        manifest,
        manifest_by_id,
        spine_ids,
        nav_href,
        ncx_href,
    }
}

pub fn has_image_extension(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    low.ends_with(".png")
        || low.ends_with(".jpg")
        || low.ends_with(".jpeg")
        || low.ends_with(".gif")
        || low.ends_with(".webp")
        || low.ends_with(".bmp")
        || low.ends_with(".svg")
}
