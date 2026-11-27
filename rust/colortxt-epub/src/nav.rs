//! EPUB 3 `nav.xhtml` and EPUB 2 `toc.ncx` TOC parsing, tree flattening, and deduplication.
//!
//! Mirrors `ebookEpubNav.ts` and `ebookTocTypes.ts`.

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node};

use crate::archive::{
    epub_link_key_from_zip_path, percent_decode, resolve_in_zip, zip_path_compare_key, EpubArchive,
};
use crate::fragments::{
    compact_footnote_link_fragment, normalize_space, starts_with_ignore_ascii_case, trim_js,
};
use crate::opf::{parse_xml_tolerant, OpfPackage};
use crate::EpubTocItem;

const EPUB_NS: &str = "http://www.idpf.org/2007/ops";

#[derive(Debug, Clone)]
struct TocTreeNode {
    label: Option<String>,
    href: Option<String>,
    subitems: Vec<TocTreeNode>,
}

fn resolve_url(base_href: &str, url: &str) -> String {
    // Check scheme like `http:` / `mailto:`
    if has_uri_scheme(url) {
        return url.to_string();
    }
    let base_dir = match base_href.rfind('/') {
        Some(idx) => &base_href[..idx],
        None => "",
    };
    if let Some(stripped) = url.strip_prefix('/') {
        return stripped.trim_start_matches('/').to_string();
    }
    if base_dir.is_empty() {
        url.to_string()
    } else {
        format!("{base_dir}/{url}")
    }
}

fn has_uri_scheme(url: &str) -> bool {
    let mut chars = url.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

fn collect_xml_text(node: Node<'_, '_>) -> String {
    let mut s = String::new();
    for d in node.descendants() {
        if d.is_text() {
            if let Some(t) = d.text() {
                s.push_str(t);
            }
        }
    }
    normalize_space(&s)
}

fn xml_attr_epub_type<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attribute((EPUB_NS, "type"))
        .or_else(|| node.attribute("epub:type"))
        .or_else(|| {
            node.attributes()
                .find(|a| {
                    a.name() == "type"
                        && a.namespace()
                            .is_some_and(|ns| ns.eq_ignore_ascii_case(EPUB_NS))
                })
                .map(|a| a.value())
        })
}

fn direct_children_by_local<'a, 'input>(
    parent: Node<'a, 'input>,
    local: &str,
) -> Vec<Node<'a, 'input>> {
    parent
        .children()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(local))
        .collect()
}

fn first_descendant_by_local<'a, 'input>(
    parent: Node<'a, 'input>,
    local: &str,
) -> Option<Node<'a, 'input>> {
    parent
        .descendants()
        .skip(1)
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(local))
}

fn parse_nav_xml(doc: &Document<'_>, nav_path: &str) -> Option<Vec<TocTreeNode>> {
    fn parse_li(li: Node<'_, '_>, nav_path: &str) -> TocTreeNode {
        let link_node =
            first_descendant_by_local(li, "a").or_else(|| first_descendant_by_local(li, "span"));
        let ol_node = direct_children_by_local(li, "ol")
            .into_iter()
            .next()
            .or_else(|| first_descendant_by_local(li, "ol"));

        let href = link_node
            .and_then(|a| a.attribute("href"))
            .map(trim_js)
            .filter(|s| !s.is_empty())
            .map(|h| percent_decode(&resolve_url(nav_path, h)));

        let label = link_node.and_then(|a| {
            let txt = collect_xml_text(a);
            if !txt.is_empty() {
                Some(txt)
            } else {
                a.attribute("title")
                    .map(normalize_space)
                    .filter(|s| !s.is_empty())
            }
        });

        let subitems = ol_node.map(|ol| parse_ol(ol, nav_path)).unwrap_or_default();
        TocTreeNode {
            label,
            href,
            subitems,
        }
    }

    fn parse_ol(ol: Node<'_, '_>, nav_path: &str) -> Vec<TocTreeNode> {
        direct_children_by_local(ol, "li")
            .into_iter()
            .map(|li| parse_li(li, nav_path))
            .collect()
    }

    for node in doc.descendants().filter(|n| n.is_element()) {
        if !node.tag_name().name().eq_ignore_ascii_case("nav") {
            continue;
        }
        let is_toc = xml_attr_epub_type(node).is_some_and(|raw| {
            raw.split_whitespace()
                .any(|tok| tok.eq_ignore_ascii_case("toc"))
        });
        if is_toc {
            let ol = first_descendant_by_local(node, "ol")?;
            let items = parse_ol(ol, nav_path);
            if !items.is_empty() {
                return Some(items);
            }
        }
    }
    None
}

fn parse_nav_html_fallback(html: &str, nav_path: &str) -> Option<Vec<TocTreeNode>> {
    fn parse_li(li: scraper::ElementRef<'_>, nav_path: &str) -> TocTreeNode {
        let mut link_node: Option<scraper::ElementRef<'_>> = None;
        let mut ol_node: Option<scraper::ElementRef<'_>> = None;
        for child in li.children().filter_map(scraper::ElementRef::wrap) {
            let name = child.value().name();
            if link_node.is_none()
                && (name.eq_ignore_ascii_case("a") || name.eq_ignore_ascii_case("span"))
            {
                link_node = Some(child);
            } else if ol_node.is_none() && name.eq_ignore_ascii_case("ol") {
                ol_node = Some(child);
            }
        }
        if link_node.is_none() {
            if let Ok(sel) = scraper::Selector::parse("a, span") {
                link_node = li.select(&sel).next();
            }
        }
        if ol_node.is_none() {
            if let Ok(sel) = scraper::Selector::parse("ol") {
                ol_node = li.select(&sel).next();
            }
        }
        let href = link_node
            .and_then(|a| a.value().attr("href"))
            .map(trim_js)
            .filter(|s| !s.is_empty())
            .map(|h| percent_decode(&resolve_url(nav_path, h)));
        let label = link_node.and_then(|a| {
            let txt = normalize_space(&a.text().collect::<String>());
            if !txt.is_empty() {
                Some(txt)
            } else {
                a.value()
                    .attr("title")
                    .map(normalize_space)
                    .filter(|s| !s.is_empty())
            }
        });
        let subitems = ol_node.map(|ol| parse_ol(ol, nav_path)).unwrap_or_default();
        TocTreeNode {
            label,
            href,
            subitems,
        }
    }

    fn parse_ol(ol: scraper::ElementRef<'_>, nav_path: &str) -> Vec<TocTreeNode> {
        ol.children()
            .filter_map(scraper::ElementRef::wrap)
            .filter(|el| el.value().name().eq_ignore_ascii_case("li"))
            .map(|li| parse_li(li, nav_path))
            .collect()
    }

    let doc = scraper::Html::parse_document(html);
    let sel_nav = scraper::Selector::parse("nav").ok()?;
    let sel_ol = scraper::Selector::parse("ol").ok()?;
    for nav in doc.select(&sel_nav) {
        let epub_type = nav
            .value()
            .attr("epub:type")
            .or_else(|| nav.value().attr("type"));
        let is_toc = epub_type.is_some_and(|raw| {
            raw.split_whitespace()
                .any(|tok| tok.eq_ignore_ascii_case("toc"))
        });
        if is_toc {
            if let Some(ol) = nav.select(&sel_ol).next() {
                let items = parse_ol(ol, nav_path);
                if !items.is_empty() {
                    return Some(items);
                }
            }
        }
    }
    None
}

fn parse_ncx_xml(doc: &Document<'_>, ncx_path: &str) -> Option<Vec<TocTreeNode>> {
    fn parse_nav_point(np: Node<'_, '_>, ncx_path: &str) -> TocTreeNode {
        let label = direct_children_by_local(np, "navLabel")
            .into_iter()
            .next()
            .or_else(|| first_descendant_by_local(np, "navLabel"))
            .map(collect_xml_text)
            .filter(|s| !s.is_empty());

        let href = direct_children_by_local(np, "content")
            .into_iter()
            .next()
            .or_else(|| first_descendant_by_local(np, "content"))
            .and_then(|c| c.attribute("src"))
            .map(trim_js)
            .filter(|s| !s.is_empty())
            .map(|src| percent_decode(&resolve_url(ncx_path, src)));

        let subitems = direct_children_by_local(np, "navPoint")
            .into_iter()
            .map(|child| parse_nav_point(child, ncx_path))
            .collect();

        TocTreeNode {
            label,
            href,
            subitems,
        }
    }

    let root = doc.root_element();
    let nav_map = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("navMap"))?;
    let items: Vec<TocTreeNode> = direct_children_by_local(nav_map, "navPoint")
        .into_iter()
        .map(|np| parse_nav_point(np, ncx_path))
        .collect();
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

fn parse_ncx_html_fallback(xml: &str, ncx_path: &str) -> Option<Vec<TocTreeNode>> {
    fn parse_nav_point(np: scraper::ElementRef<'_>, ncx_path: &str) -> TocTreeNode {
        let mut label: Option<String> = None;
        let mut href: Option<String> = None;
        let mut subitems: Vec<TocTreeNode> = Vec::new();
        for child in np.children().filter_map(scraper::ElementRef::wrap) {
            let name = child.value().name();
            if name.eq_ignore_ascii_case("navlabel") && label.is_none() {
                let txt = normalize_space(&child.text().collect::<String>());
                if !txt.is_empty() {
                    label = Some(txt);
                }
            } else if name.eq_ignore_ascii_case("content") && href.is_none() {
                href = child
                    .value()
                    .attr("src")
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                    .map(|src| percent_decode(&resolve_url(ncx_path, src)));
            } else if name.eq_ignore_ascii_case("navpoint") {
                subitems.push(parse_nav_point(child, ncx_path));
            }
        }
        TocTreeNode {
            label,
            href,
            subitems,
        }
    }

    let doc = scraper::Html::parse_document(xml);
    let sel_map = scraper::Selector::parse("navmap").ok()?;
    let nav_map = doc.select(&sel_map).next()?;
    let items: Vec<TocTreeNode> = nav_map
        .children()
        .filter_map(scraper::ElementRef::wrap)
        .filter(|el| el.value().name().eq_ignore_ascii_case("navpoint"))
        .map(|np| parse_nav_point(np, ncx_path))
        .collect();
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

fn resolve_epub_toc_href_to_target_id(
    href: &str,
    opf_dir: &str,
    zip_path_to_link_stem: &HashMap<String, String>,
) -> Option<String> {
    let h = trim_js(href);
    if h.is_empty()
        || starts_with_ignore_ascii_case(h, "http://")
        || starts_with_ignore_ascii_case(h, "https://")
    {
        return None;
    }

    let (path_part, frag_raw) = match h.find('#') {
        Some(idx) => (trim_js(&h[..idx]), &h[idx + 1..]),
        None => (h, ""),
    };
    if path_part.is_empty() {
        return None;
    }

    let frag = compact_footnote_link_fragment(frag_raw);
    let zip_path = resolve_in_zip(opf_dir, path_part);
    let key = zip_path_compare_key(&zip_path);
    let stem = zip_path_to_link_stem
        .get(&key)
        .cloned()
        .or_else(|| {
            let decoded_key = zip_path_compare_key(&percent_decode(&zip_path));
            zip_path_to_link_stem.get(&decoded_key).cloned()
        })
        .unwrap_or_else(|| epub_link_key_from_zip_path(&zip_path));

    if frag.is_empty() {
        Some(stem)
    } else {
        Some(format!("{stem}#{frag}"))
    }
}

pub fn stem_from_ebook_target_id(target_id: &str) -> &str {
    match target_id.find('#') {
        Some(idx) => &target_id[..idx],
        None => target_id,
    }
}

fn flatten_toc_tree(
    items: &[TocTreeNode],
    opf_dir: &str,
    zip_path_to_link_stem: &HashMap<String, String>,
    level: u32,
    out: &mut Vec<EpubTocItem>,
) {
    for item in items {
        if let (Some(raw_title), Some(raw_href)) = (item.label.as_deref(), item.href.as_deref()) {
            let title = normalize_space(raw_title);
            let href = trim_js(raw_href);
            if !title.is_empty() && !href.is_empty() {
                if let Some(target_id) =
                    resolve_epub_toc_href_to_target_id(href, opf_dir, zip_path_to_link_stem)
                {
                    out.push(EpubTocItem {
                        title,
                        level,
                        target_id,
                    });
                }
            }
        }
        if !item.subitems.is_empty() {
            flatten_toc_tree(
                &item.subitems,
                opf_dir,
                zip_path_to_link_stem,
                level + 1,
                out,
            );
        }
    }
}

/// Mirrors `dedupeEmbeddedTocEntries` in `ebookTocTypes.ts`.
pub fn dedupe_embedded_toc_entries(entries: Vec<EpubTocItem>) -> Vec<EpubTocItem> {
    if entries.len() <= 1 {
        return entries;
    }

    let mut max_level_by_key: HashMap<String, u32> = HashMap::new();
    for e in &entries {
        let key = format!(
            "{}\0{}",
            stem_from_ebook_target_id(&e.target_id),
            trim_js(&e.title)
        );
        let cur = max_level_by_key.entry(key).or_insert(0);
        if e.level > *cur {
            *cur = e.level;
        }
    }

    let mut kept_keys: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let key = format!(
            "{}\0{}",
            stem_from_ebook_target_id(&e.target_id),
            trim_js(&e.title)
        );
        let max_lvl = max_level_by_key.get(&key).copied().unwrap_or(0);
        if e.level < max_lvl {
            continue;
        }
        if !kept_keys.insert(key) {
            continue;
        }
        out.push(e);
    }
    out
}

/// Extract flattened, deduplicated TOC entries from EPUB 3 `nav` (preferred) or EPUB 2 `toc.ncx`.
pub fn extract_epub_toc_entries(
    archive: &mut EpubArchive<'_>,
    opf: &OpfPackage,
    zip_path_to_link_stem: &HashMap<String, String>,
) -> Result<Vec<EpubTocItem>, String> {
    let mut tree: Option<Vec<TocTreeNode>> = None;

    if let Some(nav_href) = opf.nav_href.as_deref() {
        let full_nav = resolve_in_zip(&opf.opf_dir, nav_href);
        if let Some(xml) = archive.read_text(&full_nav)? {
            tree = match parse_xml_tolerant(&xml) {
                Ok(doc) => parse_nav_xml(&doc, nav_href),
                Err(_) => None,
            }
            .or_else(|| parse_nav_html_fallback(&xml, nav_href));
        }
    }

    if tree.as_ref().is_none_or(Vec::is_empty) {
        if let Some(ncx_href) = opf.ncx_href.as_deref() {
            let full_ncx = resolve_in_zip(&opf.opf_dir, ncx_href);
            if let Some(xml) = archive.read_text(&full_ncx)? {
                tree = match parse_xml_tolerant(&xml) {
                    Ok(doc) => parse_ncx_xml(&doc, ncx_href),
                    Err(_) => None,
                }
                .or_else(|| parse_ncx_html_fallback(&xml, ncx_href));
            }
        }
    }

    let Some(tree) = tree else {
        return Ok(Vec::new());
    };
    if tree.is_empty() {
        return Ok(Vec::new());
    }

    let mut flat = Vec::new();
    flatten_toc_tree(&tree, &opf.opf_dir, zip_path_to_link_stem, 0, &mut flat);
    Ok(dedupe_embedded_toc_entries(flat))
}
