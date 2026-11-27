//! XHTML / HTML document parser and ColorTxt Markdown line emitter.
//!
//! Uses `roxmltree` as the fast, XML-exact path (preserving self-closing `<a id="..."/>` anchors
//! and XML namespaces like `epub:type` and `xlink:href`), with an automatic `scraper` (`html5ever`)
//! fallback for broken HTML or XHTML referencing external DTD named entities (`&nbsp;`, `&mdash;`).
//!
//! Mirrors `parseEpub.ts` and `ebookLinkIconHeuristics.ts`.

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node as XmlNode};

use crate::archive::{
    epub_link_key_from_zip_path, percent_decode, resolve_in_zip, zip_path_compare_key, EpubArchive,
};
use crate::fragments::{
    compact_footnote_link_fragment, footnote_ref_logical_target_from_body, format_md_block_image,
    format_md_external_link, format_md_internal_link, is_footnote_body_logical_target,
    is_footnote_ref_raw_element_id, is_js_whitespace, is_md_external_link_href,
    md_internal_link_for_logical_target, normalize_space, span_anchor_for_logical_target,
    starts_with_ignore_ascii_case, trim_js, FragmentRegistry, MdInternalLinkParams,
};
use crate::opf::{has_image_extension, parse_xml_tolerant};
use crate::ExtractedImage;

const EPUB_OPS_NS: &str = "http://www.idpf.org/2007/ops";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const LINK_ICON_LABEL_MAX_GLYPHS: usize = 2;

type NodeId = usize;

#[derive(Debug)]
enum DomNodeKind {
    Root,
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
}

#[derive(Debug)]
struct DomNode {
    kind: DomNodeKind,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
}

/// Lightweight arena-allocated DOM unifying `roxmltree` (fast XHTML) and `scraper` (tolerant HTML5).
#[derive(Debug)]
struct Dom {
    nodes: Vec<DomNode>,
}

impl Dom {
    fn new() -> Self {
        Self {
            nodes: vec![DomNode {
                kind: DomNodeKind::Root,
                parent: None,
                children: Vec::new(),
            }],
        }
    }

    fn push_node(&mut self, parent: NodeId, kind: DomNodeKind) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(DomNode {
            kind,
            parent: Some(parent),
            children: Vec::new(),
        });
        self.nodes[parent].children.push(id);
        id
    }

    fn parse_epub_document(html: &str) -> Self {
        if let Ok(xml_doc) = parse_xml_tolerant(html) {
            return Self::from_roxml(&xml_doc);
        }
        let expanded = expand_xhtml_self_closing_non_void_tags(html);
        let html_doc = scraper::Html::parse_document(&expanded);
        Self::from_scraper(&html_doc)
    }

    fn from_roxml(doc: &Document<'_>) -> Self {
        fn build(dom: &mut Dom, parent: NodeId, node: XmlNode<'_, '_>) {
            if node.is_text() {
                if let Some(t) = node.text() {
                    if !t.is_empty() {
                        dom.push_node(parent, DomNodeKind::Text(t.to_string()));
                    }
                }
                return;
            }
            if node.is_element() {
                let tag = node.tag_name().name().to_ascii_lowercase();
                let mut attrs = Vec::new();
                for a in node.attributes() {
                    let name = a.name();
                    let ns = a.namespace();
                    let norm_name = if ns.is_some_and(|u| u.eq_ignore_ascii_case(EPUB_OPS_NS))
                        && name.eq_ignore_ascii_case("type")
                    {
                        "epub:type".to_string()
                    } else if ns.is_some_and(|u| u.eq_ignore_ascii_case(XLINK_NS))
                        && name.eq_ignore_ascii_case("href")
                    {
                        "xlink:href".to_string()
                    } else {
                        name.to_ascii_lowercase()
                    };
                    attrs.push((norm_name, a.value().to_string()));
                }
                let el_id = dom.push_node(parent, DomNodeKind::Element { tag, attrs });
                for child in node.children() {
                    build(dom, el_id, child);
                }
            }
        }

        let mut dom = Self::new();
        for child in doc.root().children() {
            build(&mut dom, 0, child);
        }
        dom
    }

    fn from_scraper(doc: &scraper::Html) -> Self {
        fn build(dom: &mut Dom, parent: NodeId, node: ego_tree::NodeRef<'_, scraper::Node>) {
            match node.value() {
                scraper::Node::Text(t) => {
                    if !t.text.is_empty() {
                        dom.push_node(parent, DomNodeKind::Text(t.text.to_string()));
                    }
                }
                scraper::Node::Element(el) => {
                    let raw_name = el.name();
                    let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
                    let tag = local.to_ascii_lowercase();
                    let attrs: Vec<(String, String)> = el
                        .attrs()
                        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
                        .collect();
                    let el_id = dom.push_node(parent, DomNodeKind::Element { tag, attrs });
                    for child in node.children() {
                        build(dom, el_id, child);
                    }
                }
                scraper::Node::Document | scraper::Node::Fragment => {
                    for child in node.children() {
                        build(dom, parent, child);
                    }
                }
                _ => {}
            }
        }

        let mut dom = Self::new();
        build(&mut dom, 0, doc.tree.root());
        dom
    }

    fn tag(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            DomNodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    fn is_element(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, DomNodeKind::Element { .. })
    }

    fn text_slice(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            DomNodeKind::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        let p = self.nodes[id].parent?;
        if self.is_element(p) {
            Some(p)
        } else {
            None
        }
    }

    fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            DomNodeKind::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    fn epub_type(&self, id: NodeId) -> Option<&str> {
        self.attr(id, "epub:type")
            .map(trim_js)
            .filter(|s| !s.is_empty())
    }

    fn epub_type_has(&self, id: NodeId, needle: &str) -> bool {
        self.epub_type(id).is_some_and(|raw| {
            raw.split(is_js_whitespace)
                .any(|tok| tok.eq_ignore_ascii_case(needle))
        })
    }

    fn anchor_key(&self, id: NodeId) -> Option<&str> {
        self.attr(id, "id")
            .map(trim_js)
            .filter(|s| !s.is_empty())
            .or_else(|| self.attr(id, "name").map(trim_js).filter(|s| !s.is_empty()))
    }

    fn element_link_href(&self, id: NodeId) -> &str {
        if let Some(xlink) = self
            .attr(id, "xlink:href")
            .map(trim_js)
            .filter(|s| !s.is_empty())
        {
            return xlink;
        }
        self.attr(id, "href").map(trim_js).unwrap_or("")
    }

    fn img_href(&self, id: NodeId) -> &str {
        if let Some(src) = self.attr(id, "src").map(trim_js).filter(|s| !s.is_empty()) {
            return src;
        }
        if let Some(xlink) = self
            .attr(id, "xlink:href")
            .map(trim_js)
            .filter(|s| !s.is_empty())
        {
            return xlink;
        }
        self.attr(id, "href").map(trim_js).unwrap_or("")
    }

    fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id].children
    }

    fn direct_child_elements(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .filter(|&c| self.is_element(c))
            .collect()
    }

    fn direct_child_elements_with_tag(&self, id: NodeId, tag: &str) -> Vec<NodeId> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .filter(|&c| self.tag(c) == Some(tag))
            .collect()
    }

    fn direct_child_list(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .find(|&c| matches!(self.tag(c), Some("ol" | "ul")))
    }

    fn child_element_count(&self, id: NodeId) -> usize {
        self.nodes[id]
            .children
            .iter()
            .filter(|&&c| self.is_element(c))
            .count()
    }

    fn collect_descendant_elements(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for &c in &self.nodes[id].children {
            if self.is_element(c) {
                out.push(c);
                self.collect_descendant_elements(c, out);
            }
        }
    }

    fn find_first_descendant<F>(&self, id: NodeId, pred: &F) -> Option<NodeId>
    where
        F: Fn(&Self, NodeId) -> bool,
    {
        for &c in &self.nodes[id].children {
            if self.is_element(c) {
                if pred(self, c) {
                    return Some(c);
                }
                if let Some(found) = self.find_first_descendant(c, pred) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn has_descendant<F>(&self, id: NodeId, pred: &F) -> bool
    where
        F: Fn(&Self, NodeId) -> bool,
    {
        self.find_first_descendant(id, pred).is_some()
    }

    fn text_content(&self, id: NodeId) -> String {
        fn rec(dom: &Dom, node: NodeId, buf: &mut String) {
            match &dom.nodes[node].kind {
                DomNodeKind::Text(t) => buf.push_str(t),
                DomNodeKind::Root | DomNodeKind::Element { .. } => {
                    for &c in &dom.nodes[node].children {
                        rec(dom, c, buf);
                    }
                }
            }
        }
        let mut buf = String::new();
        rec(self, id, &mut buf);
        buf
    }

    fn contains(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes[id].parent;
        }
        false
    }

    fn closest_tag(&self, id: NodeId, tag: &str) -> Option<NodeId> {
        let mut cur = Some(id);
        while let Some(nid) = cur {
            if self.tag(nid) == Some(tag) {
                return Some(nid);
            }
            cur = self.parent_element(nid);
        }
        None
    }

    fn find_body(&self) -> Option<NodeId> {
        self.find_first_descendant(0, &|dom, nid| dom.tag(nid) == Some("body"))
    }

    fn document_element(&self) -> Option<NodeId> {
        self.direct_child_elements(0).into_iter().next()
    }
}

/// Expand self-closing non-void XHTML tags like `<a id="x"/>` or `<span id="y"/>` into
/// `<a id="x"></a>` before handing broken XHTML to HTML5 parser (`scraper`), so empty anchors
/// never swallow following sibling text.
fn expand_xhtml_self_closing_non_void_tags(input: &str) -> String {
    const VOID_OR_SVG_SELF_CLOSING: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr", "image", "path", "rect", "circle", "line", "polygon", "polyline",
        "ellipse", "use", "stop",
    ];

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 64);
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }

        // Preserve HTML comments, processing instructions, doctypes, and CDATA verbatim.
        if input[i..].starts_with("<!--") {
            let end = input[i + 4..]
                .find("-->")
                .map(|r| i + 4 + r + 3)
                .unwrap_or(bytes.len());
            out.push_str(&input[i..end]);
            i = end;
            continue;
        }
        if input[i..].starts_with("<![CDATA[") {
            let end = input[i + 9..]
                .find("]]>")
                .map(|r| i + 9 + r + 3)
                .unwrap_or(bytes.len());
            out.push_str(&input[i..end]);
            i = end;
            continue;
        }
        if input[i..].starts_with("<?") || input[i..].starts_with("<!") {
            let end = input[i + 2..]
                .find('>')
                .map(|r| i + 2 + r + 1)
                .unwrap_or(bytes.len());
            out.push_str(&input[i..end]);
            i = end;
            continue;
        }

        // Closing tag `</...>`
        if bytes.get(i + 1) == Some(&b'/') {
            let end = input[i + 2..]
                .find('>')
                .map(|r| i + 2 + r + 1)
                .unwrap_or(bytes.len());
            out.push_str(&input[i..end]);
            i = end;
            continue;
        }

        // Opening tag `<name ...>`
        let tag_start = i + 1;
        let mut name_end = tag_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric()
                || matches!(bytes[name_end], b':' | b'-' | b'_'))
        {
            name_end += 1;
        }
        if name_end == tag_start {
            out.push('<');
            i += 1;
            continue;
        }

        let tag_name = &input[tag_start..name_end];
        let mut j = name_end;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() {
            out.push_str(&input[i..]);
            break;
        }

        // Check whether there is a `/` right before `>` (ignoring ASCII whitespace between `/` and `>`).
        let mut k = j;
        while k > name_end && bytes[k - 1].is_ascii_whitespace() {
            k -= 1;
        }
        let is_self_closing = k > name_end && bytes[k - 1] == b'/';
        let local_lower = tag_name
            .rsplit(':')
            .next()
            .unwrap_or(tag_name)
            .to_ascii_lowercase();

        if is_self_closing && !VOID_OR_SVG_SELF_CLOSING.contains(&local_lower.as_str()) {
            out.push_str(&input[i..k - 1]);
            out.push('>');
            out.push_str("</");
            out.push_str(tag_name);
            out.push('>');
        } else {
            out.push_str(&input[i..=j]);
        }
        i = j + 1;
    }

    out
}

/// Shared conversion context across all spine HTML documents.
pub struct EpubEmitContext<'a, 'b> {
    pub archive: &'a mut EpubArchive<'b>,
    pub assets_rel_prefix: String,
    pub images: Vec<ExtractedImage>,
    pub used_rel_keys: HashSet<String>,
    pub exported_image_by_zip_key: HashMap<String, String>,
    pub link_stem: String,
    pub zip_path_to_link_stem: HashMap<String, String>,
    pub footnote_icon_rel: Option<String>,
    pub fragments: FragmentRegistry,
}

impl<'a, 'b> EpubEmitContext<'a, 'b> {
    pub fn new(
        archive: &'a mut EpubArchive<'b>,
        assets_rel_prefix: &str,
        zip_path_to_link_stem: HashMap<String, String>,
    ) -> Self {
        let prefix = assets_rel_prefix
            .replace('\\', "/")
            .trim()
            .trim_end_matches('/')
            .to_string();
        Self {
            archive,
            assets_rel_prefix: prefix,
            images: Vec::new(),
            used_rel_keys: HashSet::new(),
            exported_image_by_zip_key: HashMap::new(),
            link_stem: String::new(),
            zip_path_to_link_stem,
            footnote_icon_rel: None,
            fragments: FragmentRegistry::new(),
        }
    }

    fn link_stem_for_zip_path(&self, zip_path: &str) -> String {
        let key = zip_path_compare_key(zip_path);
        if let Some(mapped) = self.zip_path_to_link_stem.get(&key) {
            return mapped.clone();
        }
        let decoded_key = zip_path_compare_key(&percent_decode(zip_path));
        if let Some(mapped) = self.zip_path_to_link_stem.get(&decoded_key) {
            return mapped.clone();
        }
        epub_link_key_from_zip_path(zip_path)
    }

    fn make_element_anchor_id(&self, id_attr: &str) -> String {
        let frag = compact_footnote_link_fragment(trim_js(id_attr));
        format!("{}#{frag}", self.link_stem)
    }

    fn span_anchor_for_element_id(&mut self, raw_id: Option<&str>) -> String {
        let Some(id_attr) = raw_id.map(trim_js).filter(|s| !s.is_empty()) else {
            return String::new();
        };
        let logical = self.make_element_anchor_id(id_attr);
        let frag = compact_footnote_link_fragment(id_attr);
        span_anchor_for_logical_target(&mut self.fragments, &logical, Some(&frag))
    }

    fn noteref_back_anchor_span_for_target(&mut self, footnote_body_target_id: &str) -> String {
        let Some(ref_logical) = footnote_ref_logical_target_from_body(footnote_body_target_id)
        else {
            return String::new();
        };
        let raw_ref_id = match ref_logical.rfind('#') {
            Some(idx) => &ref_logical[idx + 1..],
            None => ref_logical.as_str(),
        };
        let compact = compact_footnote_link_fragment(raw_ref_id);
        span_anchor_for_logical_target(&mut self.fragments, &ref_logical, Some(&compact))
    }

    fn resolve_internal_link_target_id(&self, href: &str, html_dir_in_zip: &str) -> Option<String> {
        let h = trim_js(href);
        if h.is_empty() || is_external_href(h) {
            return None;
        }
        let (path_part, frag_raw) = match h.find('#') {
            Some(idx) => (trim_js(&h[..idx]), &h[idx + 1..]),
            None => (h, ""),
        };
        let frag = compact_footnote_link_fragment(frag_raw);

        if path_part.is_empty() {
            if frag.is_empty() {
                return None;
            }
            return Some(format!("{}#{frag}", self.link_stem));
        }

        let resolved_path = resolve_in_zip(html_dir_in_zip, path_part);
        let stem = self.link_stem_for_zip_path(&resolved_path);
        if frag.is_empty() {
            Some(stem)
        } else {
            Some(format!("{stem}#{frag}"))
        }
    }

    fn export_image_rel_from_href(
        &mut self,
        html_dir_in_zip: &str,
        href: &str,
    ) -> Result<Option<String>, String> {
        let path_only = trim_js(href.split('#').next().unwrap_or(""));
        if path_only.is_empty()
            || starts_with_ignore_ascii_case(path_only, "http://")
            || starts_with_ignore_ascii_case(path_only, "https://")
            || starts_with_ignore_ascii_case(path_only, "data:")
        {
            return Ok(None);
        }

        let zip_path = resolve_in_zip(html_dir_in_zip, path_only);
        if !has_image_extension(&zip_path) {
            return Ok(None);
        }

        let zip_key = zip_path_compare_key(&zip_path);
        if let Some(already) = self.exported_image_by_zip_key.get(&zip_key) {
            return Ok(Some(already.clone()));
        }

        let Some(data) = self.archive.read_bytes(&zip_path)? else {
            return Ok(None);
        };
        if data.is_empty() {
            return Ok(None);
        }

        let original_base = safe_image_file_base_from_zip_path(&zip_path);
        let (stem0, ext0) = match original_base.rfind('.') {
            Some(dot) if dot > 0 => (&original_base[..dot], &original_base[dot..]),
            _ => (original_base.as_str(), ""),
        };

        let mut n = 0usize;
        let (file_name, rel) = loop {
            let fname = if n == 0 {
                original_base.clone()
            } else {
                format!("{stem0}_{n}{ext0}")
            };
            let try_rel = if self.assets_rel_prefix.is_empty() {
                fname.clone()
            } else {
                format!("{}/{fname}", self.assets_rel_prefix)
            };
            if !self.used_rel_keys.contains(&try_rel.to_lowercase()) {
                break (fname, try_rel);
            }
            n += 1;
        };

        self.used_rel_keys.insert(rel.to_lowercase());
        self.exported_image_by_zip_key.insert(zip_key, rel.clone());
        self.images.push(ExtractedImage {
            file_name,
            relative_path: rel.clone(),
            data,
        });
        Ok(Some(rel))
    }
}

fn safe_image_file_base_from_zip_path(zip_path: &str) -> String {
    let norm = zip_path.replace('\\', "/");
    let seg = norm.rsplit('/').next().unwrap_or("image.bin");
    let mut cleaned = String::with_capacity(seg.len());
    let mut prev_underscore = false;
    for c in seg.chars() {
        let forbidden =
            matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) <= 0x1F;
        if forbidden {
            if !prev_underscore {
                cleaned.push('_');
                prev_underscore = true;
            }
        } else {
            cleaned.push(c);
            prev_underscore = false;
        }
    }
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        "image.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_external_href(href: &str) -> bool {
    let h = trim_js(href);
    starts_with_ignore_ascii_case(h, "http://")
        || starts_with_ignore_ascii_case(h, "https://")
        || starts_with_ignore_ascii_case(h, "mailto:")
        || starts_with_ignore_ascii_case(h, "tel:")
        || starts_with_ignore_ascii_case(h, "javascript:")
}

fn is_internal_link_anchor_href(href: &str) -> bool {
    let h = trim_js(href);
    !h.is_empty() && !is_external_href(h)
}

fn accept_link_icon_label(candidate: Option<&str>) -> Option<&str> {
    let t = candidate.map(trim_js).filter(|s| !s.is_empty())?;
    if t.chars().count() <= LINK_ICON_LABEL_MAX_GLYPHS {
        Some(t)
    } else {
        None
    }
}

fn is_ebook_link_icon_style_label(candidate: &str) -> bool {
    accept_link_icon_label(Some(candidate)).is_some()
}

fn resolve_link_icon_visible_label(dom: &Dom, img_id: NodeId, anchor_id: Option<NodeId>) -> String {
    if let Some(alt) = accept_link_icon_label(dom.attr(img_id, "alt")) {
        return alt.to_string();
    }
    if let Some(a_title) = anchor_id.and_then(|aid| accept_link_icon_label(dom.attr(aid, "title")))
    {
        return a_title.to_string();
    }
    if let Some(img_title) = accept_link_icon_label(dom.attr(img_id, "title")) {
        return img_title.to_string();
    }
    "注".to_string()
}

fn resolve_link_icon_hover_tip(dom: &Dom, img_id: NodeId, anchor_id: Option<NodeId>) -> String {
    if let Some(alt) = dom
        .attr(img_id, "alt")
        .map(trim_js)
        .filter(|s| !s.is_empty())
    {
        return alt.to_string();
    }
    if let Some(t) = anchor_id
        .and_then(|aid| dom.attr(aid, "title"))
        .map(trim_js)
        .filter(|s| !s.is_empty())
    {
        return t.to_string();
    }
    if let Some(t) = dom
        .attr(img_id, "title")
        .map(trim_js)
        .filter(|s| !s.is_empty())
    {
        return t.to_string();
    }
    if let Some(aid) = anchor_id {
        let txt = normalize_space(&dom.text_content(aid));
        if !txt.is_empty() {
            return txt;
        }
    }
    resolve_link_icon_visible_label(dom, img_id, anchor_id)
}

fn anchor_contains_only_image(dom: &Dom, anchor_id: NodeId) -> Option<NodeId> {
    let mut img: Option<NodeId> = None;
    for &c in dom.children(anchor_id) {
        if let Some(txt) = dom.text_slice(c) {
            if trim_js(txt).is_empty() {
                continue;
            }
            return None;
        }
        let tag = dom.tag(c)?;
        if tag != "img" && tag != "image" {
            return None;
        }
        if img.is_some() {
            return None;
        }
        img = Some(c);
    }
    img
}

fn is_inside_noteref_context(dom: &Dom, id: NodeId) -> bool {
    let mut cur = Some(id);
    while let Some(nid) = cur {
        if dom.epub_type_has(nid, "noteref") {
            return true;
        }
        cur = dom.parent_element(nid);
    }
    false
}

fn find_internal_link_anchor_parent(dom: &Dom, img_id: NodeId) -> Option<NodeId> {
    let parent = dom.parent_element(img_id)?;
    if dom.tag(parent) != Some("a") {
        return None;
    }
    let href = dom.element_link_href(parent);
    if is_internal_link_anchor_href(href) {
        Some(parent)
    } else {
        None
    }
}

fn should_treat_img_as_link_icon(dom: &Dom, img_id: NodeId) -> bool {
    find_internal_link_anchor_parent(dom, img_id).is_some()
        || is_inside_noteref_context(dom, img_id)
}

fn resolve_internal_link_target_for_link_icon(
    dom: &Dom,
    img_id: NodeId,
    html_dir_in_zip: &str,
    ctx: &EpubEmitContext<'_, '_>,
) -> Option<(NodeId, String)> {
    if let Some(direct_anchor) = find_internal_link_anchor_parent(dom, img_id) {
        let href = dom.element_link_href(direct_anchor);
        if let Some(tid) = ctx.resolve_internal_link_target_id(href, html_dir_in_zip) {
            return Some((direct_anchor, tid));
        }
    }
    if is_inside_noteref_context(dom, img_id) {
        let mut cur = dom.parent_element(img_id);
        while let Some(nid) = cur {
            if dom.tag(nid) == Some("a") {
                let href = dom.element_link_href(nid);
                if is_internal_link_anchor_href(href) {
                    if let Some(tid) = ctx.resolve_internal_link_target_id(href, html_dir_in_zip) {
                        return Some((nid, tid));
                    }
                }
            }
            cur = dom.parent_element(nid);
        }
    }
    None
}

fn append_anchor_id_mark_before_if_needed(
    acc: &mut String,
    ctx: &mut EpubEmitContext<'_, '_>,
    anchor_key: Option<&str>,
    footnote_body_target_id: Option<&str>,
) {
    let Some(key) = anchor_key else {
        return;
    };
    let defer_ref = footnote_body_target_id.is_some_and(is_footnote_body_logical_target)
        && is_footnote_ref_raw_element_id(key);
    if !defer_ref {
        acc.push_str(&ctx.span_anchor_for_element_id(Some(key)));
    }
}

fn append_noteref_back_anchor_after_link_if_needed(
    acc: &mut String,
    ctx: &mut EpubEmitContext<'_, '_>,
    dom: &Dom,
    anchor_id: NodeId,
    footnote_body_target_id: &str,
) {
    if !is_footnote_body_logical_target(footnote_body_target_id) {
        return;
    }
    let anchor_key = dom.anchor_key(anchor_id);
    if let Some(key) = anchor_key {
        if is_footnote_ref_raw_element_id(key) {
            acc.push_str(&ctx.span_anchor_for_element_id(Some(key)));
            return;
        }
        return;
    }
    acc.push_str(&ctx.noteref_back_anchor_span_for_target(footnote_body_target_id));
}

fn append_md_link_to_acc(
    acc: &mut String,
    ctx: &mut EpubEmitContext<'_, '_>,
    logical_target_id: &str,
    label: &str,
    icon_rel: Option<&str>,
    title: Option<&str>,
    alt: Option<&str>,
) {
    let tid = trim_js(logical_target_id);
    if tid.is_empty() {
        return;
    }
    if !tid.contains('#') {
        acc.push_str(&format_md_internal_link(&MdInternalLinkParams {
            label,
            fragment: tid,
            icon_rel,
            title,
            alt,
        }));
        return;
    }
    let pref = tid.rsplit('#').next();
    acc.push_str(&md_internal_link_for_logical_target(
        &mut ctx.fragments,
        tid,
        label,
        icon_rel,
        title,
        alt,
        pref,
    ));
}

fn append_inline_link_icon_to_acc(
    acc: &mut String,
    dom: &Dom,
    img_id: NodeId,
    anchor_id: NodeId,
    target_id: &str,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let href = dom.img_href(img_id).to_string();
    let rel = if href.is_empty() {
        None
    } else {
        ctx.export_image_rel_from_href(html_dir_in_zip, &href)?
    };
    let label = resolve_link_icon_visible_label(dom, img_id, Some(anchor_id));
    let hover_tip = resolve_link_icon_hover_tip(dom, img_id, Some(anchor_id));
    if let Some(ref r) = rel {
        if ctx.footnote_icon_rel.is_none() {
            ctx.footnote_icon_rel = Some(r.clone());
        }
    }
    let anchor_key = dom.anchor_key(anchor_id).map(ToString::to_string);
    append_anchor_id_mark_before_if_needed(acc, ctx, anchor_key.as_deref(), Some(target_id));
    append_md_link_to_acc(
        acc,
        ctx,
        target_id,
        &label,
        rel.as_deref(),
        Some(hover_tip.as_str()),
        None,
    );
    append_noteref_back_anchor_after_link_if_needed(acc, ctx, dom, anchor_id, target_id);
    Ok(())
}

fn try_append_inline_link_icon_from_anchor(
    acc: &mut String,
    dom: &Dom,
    anchor_id: NodeId,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<bool, String> {
    let Some(only_img) = anchor_contains_only_image(dom, anchor_id) else {
        return Ok(false);
    };
    let href = dom.element_link_href(anchor_id);
    if !is_internal_link_anchor_href(href) {
        return Ok(false);
    }
    let Some(tid) = ctx.resolve_internal_link_target_id(href, html_dir_in_zip) else {
        return Ok(false);
    };
    append_inline_link_icon_to_acc(acc, dom, only_img, anchor_id, &tid, ctx, html_dir_in_zip)?;
    Ok(true)
}

fn append_inline_image_to_acc(
    acc: &mut String,
    dom: &Dom,
    img_id: NodeId,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let href = dom.img_href(img_id).to_string();
    if href.is_empty() {
        return Ok(());
    }
    let Some(rel) = ctx.export_image_rel_from_href(html_dir_in_zip, &href)? else {
        return Ok(());
    };
    let alt = dom.attr(img_id, "alt").map(trim_js).unwrap_or("");
    acc.push_str(&format_md_block_image(&rel, alt));
    Ok(())
}

fn append_image_line_from_href(
    href: &str,
    html_dir_in_zip: &str,
    ctx: &mut EpubEmitContext<'_, '_>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(rel) = ctx.export_image_rel_from_href(html_dir_in_zip, href)? {
        let line = format_md_block_image(&rel, "");
        if !line.is_empty() {
            out.push(line);
        }
    }
    Ok(())
}

fn emit_anchor_inline(
    acc: &mut String,
    dom: &Dom,
    el_id: NodeId,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let anchor_key = dom.anchor_key(el_id).map(ToString::to_string);
    if try_append_inline_link_icon_from_anchor(acc, dom, el_id, ctx, html_dir_in_zip)? {
        return Ok(());
    }
    let href = dom.element_link_href(el_id).to_string();
    let label = normalize_space(&dom.text_content(el_id));
    if is_md_external_link_href(&href) {
        if let Some(ref k) = anchor_key {
            acc.push_str(&ctx.span_anchor_for_element_id(Some(k)));
        }
        acc.push_str(&format_md_external_link(&label, &href, None, None));
    } else if let Some(tid) = ctx.resolve_internal_link_target_id(&href, html_dir_in_zip) {
        append_anchor_id_mark_before_if_needed(acc, ctx, anchor_key.as_deref(), Some(&tid));
        let hover = resolve_link_icon_hover_tip(dom, el_id, Some(el_id));
        let reuse_icon = if !label.is_empty()
            && is_ebook_link_icon_style_label(&label)
            && (is_inside_noteref_context(dom, el_id) || dom.epub_type_has(el_id, "noteref"))
        {
            ctx.footnote_icon_rel.clone()
        } else {
            None
        };
        append_md_link_to_acc(
            acc,
            ctx,
            &tid,
            &label,
            reuse_icon.as_deref(),
            Some(hover.as_str()),
            None,
        );
        append_noteref_back_anchor_after_link_if_needed(acc, ctx, dom, el_id, &tid);
    } else if !label.is_empty() {
        if let Some(ref k) = anchor_key {
            acc.push_str(&ctx.span_anchor_for_element_id(Some(k)));
        }
        acc.push_str(&label);
    } else if let Some(ref k) = anchor_key {
        acc.push_str(&ctx.span_anchor_for_element_id(Some(k)));
    }
    Ok(())
}

fn is_inline_walk_tag(tag: &str) -> bool {
    matches!(
        tag,
        "span"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "u"
            | "small"
            | "sub"
            | "sup"
            | "code"
            | "kbd"
            | "s"
            | "strike"
            | "mark"
            | "cite"
            | "q"
            | "ruby"
            | "rb"
            | "rtc"
            | "rbc"
            | "font"
            | "big"
            | "tt"
            | "ins"
            | "del"
            | "bdi"
            | "bdo"
            | "data"
            | "time"
            | "abbr"
            | "dfn"
    )
}

fn is_emit_as_inline_paragraph_tag(tag: &str) -> bool {
    matches!(
        tag,
        "a" | "span"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "u"
            | "small"
            | "cite"
            | "kbd"
            | "code"
            | "mark"
            | "abbr"
            | "dfn"
            | "q"
            | "s"
            | "strike"
            | "sub"
            | "sup"
    )
}

fn is_block_inner_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "ul"
            | "ol"
            | "table"
            | "figure"
            | "section"
            | "article"
            | "aside"
            | "nav"
            | "header"
            | "footer"
            | "dl"
            | "pre"
            | "address"
    )
}

fn is_note_typed_element(dom: &Dom, id: NodeId) -> bool {
    dom.epub_type_has(id, "footnote")
        || dom.epub_type_has(id, "endnote")
        || dom.epub_type_has(id, "rearnote")
}

fn is_note_group_container(dom: &Dom, id: NodeId) -> bool {
    dom.epub_type_has(id, "footnotes")
        || dom.epub_type_has(id, "endnotes")
        || dom.epub_type_has(id, "rearnotes")
}

/// Footnote/endnote id heuristics: `footnote*`, `endnote*`, `ft[-_]*`, `fn[-_]?\d*`, `en\d*`, `n\d+$`.
fn looks_like_note_anchor_id(raw_id: Option<&str>) -> bool {
    let Some(id) = raw_id.map(trim_js).filter(|s| !s.is_empty()) else {
        return false;
    };
    if starts_with_ignore_ascii_case(id, "footnote")
        || starts_with_ignore_ascii_case(id, "endnote")
        || starts_with_ignore_ascii_case(id, "ft-")
        || starts_with_ignore_ascii_case(id, "ft_")
    {
        return true;
    }
    if starts_with_ignore_ascii_case(id, "fn") {
        let rest = &id[2..];
        let after_sep = rest
            .strip_prefix('-')
            .or_else(|| rest.strip_prefix('_'))
            .unwrap_or(rest);
        if after_sep.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return true;
        }
    }
    if starts_with_ignore_ascii_case(id, "en")
        && id.as_bytes().get(2).is_some_and(u8::is_ascii_digit)
    {
        return true;
    }
    if (id.starts_with('n') || id.starts_with('N'))
        && id.len() >= 2
        && id[1..].bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    false
}

fn list_item_looks_like_note(dom: &Dom, li_id: NodeId) -> bool {
    is_note_typed_element(dom, li_id)
        || looks_like_note_anchor_id(dom.attr(li_id, "id"))
        || looks_like_note_anchor_id(dom.attr(li_id, "name"))
}

fn is_footnote_container(dom: &Dom, id: NodeId) -> bool {
    let Some(tag) = dom.tag(id) else {
        return false;
    };
    if tag == "ol" || tag == "ul" {
        return false;
    }
    if is_note_typed_element(dom, id) {
        return true;
    }
    if matches!(tag, "section" | "div" | "aside" | "footer") && is_note_group_container(dom, id) {
        return true;
    }
    if matches!(tag, "aside" | "li" | "div" | "section" | "p" | "footer")
        && (looks_like_note_anchor_id(dom.attr(id, "id"))
            || looks_like_note_anchor_id(dom.attr(id, "name")))
    {
        return true;
    }
    if let Some(list_id) = dom.direct_child_list(id) {
        for li in dom.direct_child_elements_with_tag(list_id, "li") {
            if list_item_looks_like_note(dom, li) {
                return true;
            }
        }
    }
    false
}

fn is_footnote_list(dom: &Dom, id: NodeId) -> bool {
    let Some(tag) = dom.tag(id) else {
        return false;
    };
    if tag != "ol" && tag != "ul" {
        return false;
    }
    if is_note_group_container(dom, id) {
        return true;
    }
    if let Some(parent) = dom.parent_element(id) {
        if is_note_group_container(dom, parent) || is_note_typed_element(dom, parent) {
            return true;
        }
        if parent != id
            && is_footnote_container(dom, parent)
            && dom.direct_child_list(parent) == Some(id)
        {
            return true;
        }
    }
    for li in dom.direct_child_elements_with_tag(id, "li") {
        if list_item_looks_like_note(dom, li) {
            return true;
        }
    }
    false
}

fn has_block_structure_inside(dom: &Dom, id: NodeId) -> bool {
    dom.has_descendant(id, &|d, nid| {
        let Some(tag) = d.tag(nid) else {
            return false;
        };
        if is_block_inner_tag(tag) || matches!(tag, "br" | "hr" | "img" | "image") {
            return true;
        }
        if tag == "a"
            && (d.attr(nid, "href").is_some()
                || d.attr(nid, "xlink:href").is_some()
                || d.attr(nid, "id").is_some()
                || d.attr(nid, "name").is_some())
        {
            return true;
        }
        false
    })
}

fn has_block_inner_descendant(dom: &Dom, id: NodeId) -> bool {
    dom.has_descendant(id, &|d, nid| d.tag(nid).is_some_and(is_block_inner_tag))
}

fn flush_acc(acc: &mut String, out: &mut Vec<String>) {
    let raw = normalize_space(acc);
    acc.clear();
    if !trim_js(&raw).is_empty() {
        out.push(raw);
    }
}

fn walk_inline_nodes(
    dom: &Dom,
    parent_id: NodeId,
    acc: &mut String,
    html_dir_in_zip: &str,
    ctx: &mut EpubEmitContext<'_, '_>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let children: Vec<NodeId> = dom.children(parent_id).to_vec();
    for node_id in children {
        if let Some(txt) = dom.text_slice(node_id) {
            acc.push_str(txt);
            continue;
        }
        let Some(tag) = dom.tag(node_id) else {
            continue;
        };
        if tag == "br" || tag == "hr" {
            flush_acc(acc, out);
            continue;
        }
        if tag == "img" || tag == "image" {
            if should_treat_img_as_link_icon(dom, node_id) {
                if let Some((anchor_id, tid)) =
                    resolve_internal_link_target_for_link_icon(dom, node_id, html_dir_in_zip, ctx)
                {
                    append_inline_link_icon_to_acc(
                        acc,
                        dom,
                        node_id,
                        anchor_id,
                        &tid,
                        ctx,
                        html_dir_in_zip,
                    )?;
                    continue;
                }
            }
            append_inline_image_to_acc(acc, dom, node_id, ctx, html_dir_in_zip)?;
            continue;
        }
        // Skip ruby pronunciation / fallback parentheses.
        if tag == "rt" || tag == "rp" || tag == "script" || tag == "style" || tag == "noscript" {
            continue;
        }
        if tag == "a" {
            emit_anchor_inline(acc, dom, node_id, ctx, html_dir_in_zip)?;
            continue;
        }
        if dom.epub_type(node_id) == Some("noteref") || is_inline_walk_tag(tag) {
            walk_inline_nodes(dom, node_id, acc, html_dir_in_zip, ctx, out)?;
        }
    }
    Ok(())
}

fn paragraph_to_lines(
    dom: &Dom,
    p_id: NodeId,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
    anchor_id_fallback: Option<&str>,
) -> Result<(), String> {
    let mut acc = String::new();
    let self_id = dom.anchor_key(p_id);
    let id_attr = self_id.or_else(|| anchor_id_fallback.map(trim_js).filter(|s| !s.is_empty()));
    let id_mark = ctx.span_anchor_for_element_id(id_attr);
    if !id_mark.is_empty() {
        acc.push_str(&id_mark);
    }

    fn visit(
        dom: &Dom,
        node_id: NodeId,
        acc: &mut String,
        out: &mut Vec<String>,
        ctx: &mut EpubEmitContext<'_, '_>,
        html_dir_in_zip: &str,
    ) -> Result<(), String> {
        if let Some(txt) = dom.text_slice(node_id) {
            acc.push_str(txt);
            return Ok(());
        }
        let Some(tag) = dom.tag(node_id) else {
            return Ok(());
        };
        if tag == "script" || tag == "style" || tag == "noscript" || tag == "rt" || tag == "rp" {
            return Ok(());
        }
        if tag == "img" || tag == "image" {
            if should_treat_img_as_link_icon(dom, node_id) {
                if let Some((anchor_id, tid)) =
                    resolve_internal_link_target_for_link_icon(dom, node_id, html_dir_in_zip, ctx)
                {
                    append_inline_link_icon_to_acc(
                        acc,
                        dom,
                        node_id,
                        anchor_id,
                        &tid,
                        ctx,
                        html_dir_in_zip,
                    )?;
                    return Ok(());
                }
            }
            append_inline_image_to_acc(acc, dom, node_id, ctx, html_dir_in_zip)?;
            return Ok(());
        }
        if tag == "br" || tag == "hr" {
            flush_acc(acc, out);
            return Ok(());
        }
        if tag == "a" {
            emit_anchor_inline(acc, dom, node_id, ctx, html_dir_in_zip)?;
            return Ok(());
        }
        if dom.epub_type(node_id) == Some("noteref") {
            walk_inline_nodes(dom, node_id, acc, html_dir_in_zip, ctx, out)?;
            return Ok(());
        }
        let has_nested_img = dom.has_descendant(node_id, &|d, nid| {
            matches!(d.tag(nid), Some("img" | "image"))
        });
        if !has_nested_img {
            walk_inline_nodes(dom, node_id, acc, html_dir_in_zip, ctx, out)?;
            return Ok(());
        }
        for &c in dom.children(node_id) {
            visit(dom, c, acc, out, ctx, html_dir_in_zip)?;
        }
        Ok(())
    }

    let children: Vec<NodeId> = dom.children(p_id).to_vec();
    for c in children {
        visit(dom, c, &mut acc, out, ctx, html_dir_in_zip)?;
    }
    flush_acc(&mut acc, out);
    Ok(())
}

fn emit_footnote_list_items(
    dom: &Dom,
    list_id: NodeId,
    container_fallback_id: Option<&str>,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let items = dom.direct_child_elements_with_tag(list_id, "li");
    let single = items.len() == 1;
    for li in items {
        let li_id = dom.anchor_key(li);
        let fallback = if li_id.is_none() && single {
            container_fallback_id
        } else {
            None
        };
        paragraph_to_lines(dom, li, out, ctx, html_dir_in_zip, fallback)?;
    }
    Ok(())
}

fn emit_footnote_block(
    dom: &Dom,
    el_id: NodeId,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let tag = dom.tag(el_id).unwrap_or("");
    let container_id = dom.anchor_key(el_id).map(ToString::to_string);

    if tag == "ol" || tag == "ul" {
        return emit_footnote_list_items(
            dom,
            el_id,
            container_id.as_deref(),
            out,
            ctx,
            html_dir_in_zip,
        );
    }

    if let Some(direct_list) = dom.direct_child_list(el_id) {
        return emit_footnote_list_items(
            dom,
            direct_list,
            container_id.as_deref(),
            out,
            ctx,
            html_dir_in_zip,
        );
    }

    let child_asides = dom.direct_child_elements_with_tag(el_id, "aside");
    if !child_asides.is_empty() {
        for aside in child_asides {
            emit_footnote_block(dom, aside, out, ctx, html_dir_in_zip)?;
        }
        return Ok(());
    }

    if tag != "li" {
        if let Some(nested_list) =
            dom.find_first_descendant(el_id, &|d, nid| matches!(d.tag(nid), Some("ol" | "ul")))
        {
            return emit_footnote_list_items(
                dom,
                nested_list,
                container_id.as_deref(),
                out,
                ctx,
                html_dir_in_zip,
            );
        }
    }

    paragraph_to_lines(
        dom,
        el_id,
        out,
        ctx,
        html_dir_in_zip,
        container_id.as_deref(),
    )
}

fn emit_figure(
    dom: &Dom,
    fig_id: NodeId,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let fig_span = ctx.span_anchor_for_element_id(dom.attr(fig_id, "id"));
    if !fig_span.is_empty() {
        out.push(fig_span);
    }
    let cap = dom.find_first_descendant(fig_id, &|d, nid| d.tag(nid) == Some("figcaption"));
    if let Some(cap_id) = cap {
        paragraph_to_lines(dom, cap_id, out, ctx, html_dir_in_zip, None)?;
    }
    let mut descs = Vec::new();
    dom.collect_descendant_elements(fig_id, &mut descs);
    for img in descs {
        if !matches!(dom.tag(img), Some("img" | "image")) {
            continue;
        }
        if cap.is_some_and(|cap_id| dom.contains(cap_id, img)) {
            continue;
        }
        let href = dom.img_href(img).to_string();
        if !href.is_empty() {
            append_image_line_from_href(&href, html_dir_in_zip, ctx, out)?;
        }
    }
    Ok(())
}

fn emit_flow_child_nodes(
    dom: &Dom,
    el_id: NodeId,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let children: Vec<NodeId> = dom.children(el_id).to_vec();
    for child in children {
        if let Some(txt) = dom.text_slice(child) {
            let t = normalize_space(txt);
            if !t.is_empty() {
                out.push(t);
            }
        } else if dom.is_element(child) {
            emit_flow_block(dom, child, out, ctx, html_dir_in_zip)?;
        }
    }
    Ok(())
}

fn emit_flow_block(
    dom: &Dom,
    el_id: NodeId,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let Some(tag) = dom.tag(el_id) else {
        return Ok(());
    };

    if matches!(tag, "script" | "style" | "noscript" | "br" | "hr") {
        return Ok(());
    }

    if is_footnote_container(dom, el_id) {
        return emit_footnote_block(dom, el_id, out, ctx, html_dir_in_zip);
    }

    if is_emit_as_inline_paragraph_tag(tag) {
        return paragraph_to_lines(dom, el_id, out, ctx, html_dir_in_zip, None);
    }

    if tag == "figure" {
        return emit_figure(dom, el_id, out, ctx, html_dir_in_zip);
    }

    if tag == "li" && list_item_looks_like_note(dom, el_id) {
        return paragraph_to_lines(dom, el_id, out, ctx, html_dir_in_zip, None);
    }

    if tag == "ul" || tag == "ol" {
        if is_footnote_list(dom, el_id) {
            let list_id = dom.anchor_key(el_id).map(ToString::to_string);
            return emit_footnote_list_items(
                dom,
                el_id,
                list_id.as_deref(),
                out,
                ctx,
                html_dir_in_zip,
            );
        }
        let list_span = ctx.span_anchor_for_element_id(dom.attr(el_id, "id"));
        if !list_span.is_empty() {
            out.push(list_span);
        }
        for li in dom.direct_child_elements_with_tag(el_id, "li") {
            paragraph_to_lines(dom, li, out, ctx, html_dir_in_zip, None)?;
        }
        return Ok(());
    }

    if tag == "p" || matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        return paragraph_to_lines(dom, el_id, out, ctx, html_dir_in_zip, None);
    }

    if tag == "blockquote" {
        if has_block_inner_descendant(dom, el_id) {
            let wrap_id = ctx.span_anchor_for_element_id(dom.attr(el_id, "id"));
            if !wrap_id.is_empty() {
                out.push(wrap_id);
            }
            return emit_flow_child_nodes(dom, el_id, out, ctx, html_dir_in_zip);
        }
        return paragraph_to_lines(dom, el_id, out, ctx, html_dir_in_zip, None);
    }

    if tag == "img" || tag == "image" {
        let href = dom.img_href(el_id).to_string();
        if !href.is_empty() {
            append_image_line_from_href(&href, html_dir_in_zip, ctx, out)?;
        }
        return Ok(());
    }

    if matches!(
        tag,
        "div" | "section" | "article" | "header" | "aside" | "nav" | "main" | "footer"
    ) {
        let wrap_id = ctx.span_anchor_for_element_id(dom.attr(el_id, "id"));
        if !has_block_structure_inside(dom, el_id) {
            let mut t = normalize_space(&dom.text_content(el_id));
            if !wrap_id.is_empty() {
                t = if t.is_empty() {
                    wrap_id
                } else {
                    format!("{wrap_id}{t}")
                };
            }
            if !t.is_empty() {
                out.push(t);
            }
            return Ok(());
        }
        if !has_block_inner_descendant(dom, el_id) {
            return paragraph_to_lines(dom, el_id, out, ctx, html_dir_in_zip, None);
        }
        if !wrap_id.is_empty() {
            out.push(wrap_id);
        }
        return emit_flow_child_nodes(dom, el_id, out, ctx, html_dir_in_zip);
    }

    if matches!(tag, "table" | "dl" | "pre" | "address") {
        let block_id = ctx.span_anchor_for_element_id(dom.attr(el_id, "id"));
        let has_img =
            dom.has_descendant(el_id, &|d, nid| matches!(d.tag(nid), Some("img" | "image")));
        if has_img {
            if !block_id.is_empty() {
                out.push(block_id);
            }
            return emit_flow_child_nodes(dom, el_id, out, ctx, html_dir_in_zip);
        }
        let mut t = normalize_space(&dom.text_content(el_id));
        if !block_id.is_empty() {
            t = if t.is_empty() {
                block_id
            } else {
                format!("{block_id}{t}")
            };
        }
        if !t.is_empty() {
            out.push(t);
        }
        return Ok(());
    }

    if dom.child_element_count(el_id) == 0 {
        let leaf_id = ctx.span_anchor_for_element_id(dom.attr(el_id, "id"));
        let mut t = normalize_space(&dom.text_content(el_id));
        if !leaf_id.is_empty() {
            t = if t.is_empty() {
                leaf_id
            } else {
                format!("{leaf_id}{t}")
            };
        }
        if !t.is_empty() {
            out.push(t);
        }
        return Ok(());
    }

    emit_flow_child_nodes(dom, el_id, out, ctx, html_dir_in_zip)
}

fn looks_chapterish(s: &str) -> bool {
    let t = normalize_space(s);
    let char_len = t.chars().count();
    if char_len == 0 || char_len > 100 {
        return false;
    }
    if t.contains('折') {
        return true;
    }
    let Some(rest) = t.strip_prefix('第') else {
        return false;
    };
    let mut num_len = 0usize;
    let mut after_num = rest;
    for (idx, c) in rest.char_indices() {
        let is_num = c.is_ascii_digit()
            || ('０'..='９').contains(&c)
            || matches!(
                c,
                '一' | '二'
                    | '三'
                    | '四'
                    | '五'
                    | '六'
                    | '七'
                    | '八'
                    | '九'
                    | '十'
                    | '百'
                    | '千'
                    | '两'
                    | '〇'
                    | '零'
            );
        if is_num {
            num_len = idx + c.len_utf8();
        } else {
            after_num = &rest[idx..];
            break;
        }
    }
    if num_len == 0 {
        return false;
    }
    if num_len == rest.len() {
        return false;
    }
    let mut chars = after_num.chars();
    let Some(unit) = chars.next() else {
        return false;
    };
    if !matches!(unit, '折' | '回' | '章' | '卷' | '篇' | '幕' | '部' | '节') {
        return false;
    }
    match chars.next() {
        None => true,
        Some(next) => is_js_whitespace(next) || ('\u{4E00}'..='\u{9FFF}').contains(&next),
    }
}

fn first_epub_typed_plain_text(dom: &Dom, type_token: &str) -> Option<String> {
    let mut all = Vec::new();
    dom.collect_descendant_elements(0, &mut all);
    for el in all {
        if dom.closest_tag(el, "nav").is_some() {
            continue;
        }
        if !dom.epub_type_has(el, type_token) {
            continue;
        }
        let t = normalize_space(&dom.text_content(el));
        let len = t.chars().count();
        if len > 0 && len <= 120 {
            return Some(t);
        }
    }
    None
}

fn first_chapterish_heading_plain(dom: &Dom, body_id: NodeId) -> Option<String> {
    let mut all = Vec::new();
    dom.collect_descendant_elements(body_id, &mut all);
    for el in all {
        if !matches!(dom.tag(el), Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6")) {
            continue;
        }
        if dom.closest_tag(el, "nav").is_some() {
            continue;
        }
        let t = normalize_space(&dom.text_content(el));
        if !t.is_empty() && looks_chapterish(&t) {
            return Some(t);
        }
    }
    None
}

fn prepend_missing_chapter_lead(dom: &Dom, body_id: NodeId, out: &mut Vec<String>) {
    let sample = out
        .iter()
        .take(25)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");

    let is_missing = |line: &str| -> bool {
        let t = normalize_space(line);
        let len = t.chars().count();
        len > 0 && len <= 120 && !sample.contains(&t)
    };

    if let Some(epub_title) = first_epub_typed_plain_text(dom, "title")
        .or_else(|| first_epub_typed_plain_text(dom, "doc-title"))
    {
        if is_missing(&epub_title) && (looks_chapterish(&epub_title) || epub_title.contains('折'))
        {
            out.insert(0, epub_title);
            return;
        }
    }

    if let Some(h_line) = first_chapterish_heading_plain(dom, body_id) {
        if is_missing(&h_line) {
            out.insert(0, h_line);
        }
    }
}

fn append_footnotes_outside_body(
    dom: &Dom,
    body_id: Option<NodeId>,
    out: &mut Vec<String>,
    ctx: &mut EpubEmitContext<'_, '_>,
    html_dir_in_zip: &str,
) -> Result<(), String> {
    let Some(root) = dom.document_element() else {
        return Ok(());
    };
    let mut descs = Vec::new();
    dom.collect_descendant_elements(root, &mut descs);
    for nid in descs {
        let Some(tag) = dom.tag(nid) else {
            continue;
        };
        if !matches!(tag, "aside" | "section" | "div" | "footer" | "ol" | "ul") {
            continue;
        }
        if body_id.is_some_and(|b| dom.contains(b, nid)) {
            continue;
        }
        if tag == "ol" || tag == "ul" {
            if !is_footnote_list(dom, nid) {
                continue;
            }
            let list_id = dom.anchor_key(nid).map(ToString::to_string);
            emit_footnote_list_items(dom, nid, list_id.as_deref(), out, ctx, html_dir_in_zip)?;
            continue;
        }
        if !is_footnote_container(dom, nid) {
            continue;
        }
        emit_footnote_block(dom, nid, out, ctx, html_dir_in_zip)?;
    }
    Ok(())
}

/// Convert one EPUB spine XHTML/HTML document into ColorTxt Markdown lines.
pub fn xhtml_to_lines(
    html: &str,
    html_dir_in_zip: &str,
    ctx: &mut EpubEmitContext<'_, '_>,
) -> Result<Vec<String>, String> {
    let dom = Dom::parse_epub_document(html);
    let body = dom.find_body();
    let mut out: Vec<String> = Vec::new();

    if let Some(body_id) = body {
        let body_span = ctx.span_anchor_for_element_id(dom.attr(body_id, "id"));
        if !body_span.is_empty() {
            out.push(body_span);
        }
        let children: Vec<NodeId> = dom.children(body_id).to_vec();
        for child in children {
            if let Some(txt) = dom.text_slice(child) {
                let t = normalize_space(txt);
                if !t.is_empty() {
                    out.push(t);
                }
            } else if dom.is_element(child) {
                emit_flow_block(&dom, child, &mut out, ctx, html_dir_in_zip)?;
            }
        }
        if out.is_empty() {
            let fallback = normalize_space(&dom.text_content(body_id));
            if !fallback.is_empty() {
                out.push(fallback);
            }
        }
        prepend_missing_chapter_lead(&dom, body_id, &mut out);
    } else if let Some(root_id) = dom.document_element() {
        // Broken HTML fragment without `<body>` tag: still walk root element children cleanly.
        emit_flow_child_nodes(&dom, root_id, &mut out, ctx, html_dir_in_zip)?;
    }

    append_footnotes_outside_body(&dom, body, &mut out, ctx, html_dir_in_zip)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_self_closing_non_void_tags_only() {
        let src = r#"<p><a id="ch1"/>标题<br/><img src="a.png"/><svg><image xlink:href="b.jpg"/></svg></p>"#;
        let expanded = expand_xhtml_self_closing_non_void_tags(src);
        assert!(expanded.contains(r#"<a id="ch1"></a>标题"#));
        assert!(expanded.contains(r#"<br/>"#));
        assert!(expanded.contains(r#"<img src="a.png"/>"#));
        assert!(expanded.contains(r#"<image xlink:href="b.jpg"/>"#));
    }

    #[test]
    fn detects_chapterish_chinese_titles() {
        assert!(looks_chapterish("第一章 初入荒域"));
        assert!(looks_chapterish("第十二回 凤求凰"));
        assert!(looks_chapterish("第一折"));
        assert!(!looks_chapterish("全书目录"));
    }

    #[test]
    fn detects_note_anchor_ids() {
        assert!(looks_like_note_anchor_id(Some("footnote_1")));
        assert!(looks_like_note_anchor_id(Some("endnote-2")));
        assert!(looks_like_note_anchor_id(Some("ft_1_2")));
        assert!(looks_like_note_anchor_id(Some("fn1")));
        assert!(looks_like_note_anchor_id(Some("en01")));
        assert!(looks_like_note_anchor_id(Some("n12")));
        assert!(!looks_like_note_anchor_id(Some("chapter_1")));
    }
}
