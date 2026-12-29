//! A small HTML tree builder for the documents `kinora_scene::html` emits.
//!
//! The renderer's output is generated, well-formed markup (plus SVG from template assets), so
//! this is not a general HTML5 parser: it handles start/end tags, quoted and unquoted
//! attributes, void elements, raw-text elements (`script`, `style`), comments, character
//! references, self-closing tags in SVG, optional end tags and implied table bodies.
//! Mis-nested end tags close up to the nearest open element with the same name, as the HTML
//! tree builder does for the common cases.

/// A parsed document: a flat arena, `nodes[0]` is the synthetic document root.
#[derive(Debug, Default)]
pub struct Dom {
    pub nodes: Vec<DomNode>,
}

#[derive(Debug)]
pub struct DomNode {
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub data: NodeData,
}

#[derive(Debug, Clone)]
pub enum NodeData {
    Document,
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Element {
    /// Lower-case for HTML elements; SVG element names keep their case (`linearGradient`).
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub ns: Namespace,
}

/// Namespace the HTML parser puts an element in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Namespace {
    #[default]
    Html,
    Svg,
    MathMl,
}

impl Namespace {
    /// Of an element called `tag` in `parent`.
    fn of(tag: &str, parent: Option<&Element>) -> Self {
        let inside = match parent {
            // Text integration points: what is in a token is HTML again.
            Some(p) if p.ns == Self::MathMl && matches!(p.tag.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext") => Self::Html,
            Some(p) => p.ns,
            None => Self::Html,
        };
        if inside != Self::Svg && tag.eq_ignore_ascii_case("svg") {
            Self::Svg
        } else if inside == Self::Html && tag.eq_ignore_ascii_case("math") {
            Self::MathMl
        } else {
            inside
        }
    }
}

impl Element {
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: &str, value: String) {
        if let Some(slot) = self.attrs.iter_mut().find(|(k, _)| k == name) {
            slot.1 = value;
        } else {
            self.attrs.push((name.to_owned(), value));
        }
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.attr("class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|x| x == class))
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

impl Dom {
    #[must_use]
    pub fn element(&self, i: usize) -> Option<&Element> {
        match &self.nodes[i].data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn element_mut(&mut self, i: usize) -> Option<&mut Element> {
        match &mut self.nodes[i].data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    /// Element children of `i`.
    pub fn element_children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.nodes[i]
            .children
            .iter()
            .copied()
            .filter(|&c| matches!(self.nodes[c].data, NodeData::Element(_)))
    }

    /// Pre-order descendants of `i` (excluding `i`).
    #[must_use]
    pub fn descendants(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.nodes[i].children.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev().copied());
        }
        out
    }

    /// First element (pre-order) matching `pred`.
    pub fn find(&self, mut pred: impl FnMut(&Element) -> bool) -> Option<usize> {
        self.descendants(0)
            .into_iter()
            .find(|&i| self.element(i).is_some_and(&mut pred))
    }

    /// Concatenated text of `i`'s text children (not descendants).
    #[must_use]
    pub fn own_text(&self, i: usize) -> String {
        let mut s = String::new();
        for &c in &self.nodes[i].children {
            if let NodeData::Text(t) = &self.nodes[c].data {
                s.push_str(t);
            }
        }
        s
    }

    /// Copy the contents of `other` into element `parent`.
    pub fn graft(&mut self, parent: usize, other: &Dom) {
        let mut stack: Vec<(usize, usize)> = other.nodes[0].children.iter().rev().map(|&c| (c, parent)).collect();
        while let Some((n, to)) = stack.pop() {
            let id = self.push(to, other.nodes[n].data.clone());
            stack.extend(other.nodes[n].children.iter().rev().map(|&c| (c, id)));
        }
    }

    /// Append a `<style>` element holding `css` to `parent`.
    pub fn append_style(&mut self, parent: usize, css: &str) {
        let style = self.push(parent, NodeData::Element(Element { tag: "style".into(), attrs: Vec::new(), ns: Namespace::Html }));
        self.push(style, NodeData::Text(css.to_owned()));
    }

    fn push(&mut self, parent: usize, data: NodeData) -> usize {
        let id = self.nodes.len();
        self.nodes.push(DomNode {
            parent: Some(parent),
            children: Vec::new(),
            data,
        });
        self.nodes[parent].children.push(id);
        id
    }
}

/// Parse markup as `element.innerHTML = html` does: without `<html>`, `<head>` and `<body>`
/// elements, their contents kept.
#[must_use]
pub fn parse_fragment(html: &str) -> Dom {
    let mut dom = parse(html);
    while let Some(i) = dom.find(|e| e.ns == Namespace::Html && matches!(e.tag.as_str(), "html" | "head" | "body")) {
        let Some(parent) = dom.nodes[i].parent else { break };
        let kids = std::mem::take(&mut dom.nodes[i].children);
        for &k in &kids {
            dom.nodes[k].parent = Some(parent);
        }
        if let Some(at) = dom.nodes[parent].children.iter().position(|&c| c == i) {
            dom.nodes[parent].children.splice(at..=at, kids);
        }
        dom.nodes[i].parent = None;
    }
    dom
}

/// Parse a document (or fragment).
#[must_use]
pub fn parse(html: &str) -> Dom {
    let mut dom = Dom {
        nodes: vec![DomNode {
            parent: None,
            children: Vec::new(),
            data: NodeData::Document,
        }],
    };
    let mut stack: Vec<usize> = vec![0];
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    let flush_text = |dom: &mut Dom, stack: &[usize], from: usize, to: usize| {
        if to > from {
            let parent = *stack.last().expect("root");
            let text = decode_entities(&html[from..to]);
            if let Some(&last) = dom.nodes[parent].children.last()
                && let NodeData::Text(t) = &mut dom.nodes[last].data
            {
                t.push_str(&text);
                return;
            }
            dom.push(parent, NodeData::Text(text));
        }
    };
    while i < bytes.len() && dom.nodes.len() < MAX_NODES {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &html[i..];
        if rest.starts_with("<!--") {
            flush_text(&mut dom, &stack, text_start, i);
            let end = rest.find("-->").map_or(html.len(), |e| i + e + 3);
            i = end;
            text_start = i;
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            flush_text(&mut dom, &stack, text_start, i);
            let end = rest.find('>').map_or(html.len(), |e| i + e + 1);
            i = end;
            text_start = i;
            continue;
        }
        if let Some(stripped) = rest.strip_prefix("</") {
            let name_len = stripped
                .find(|c: char| c == '>' || c.is_ascii_whitespace())
                .unwrap_or(stripped.len());
            if name_len == 0 {
                i += 1;
                continue;
            }
            flush_text(&mut dom, &stack, text_start, i);
            let name = &stripped[..name_len];
            let end = rest.find('>').map_or(html.len(), |e| i + e + 1);
            if let Some(pos) = stack.iter().rposition(|&n| {
                dom.element(n)
                    .is_some_and(|e| e.tag.eq_ignore_ascii_case(name))
            }) {
                stack.truncate(pos);
            }
            i = end;
            text_start = i;
            continue;
        }
        let Some(first) = rest[1..].chars().next() else {
            break;
        };
        if !first.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        flush_text(&mut dom, &stack, text_start, i);
        let (el, self_closing, consumed) = parse_tag(&rest[1..], dom.element(*stack.last().expect("root")));
        i += 1 + consumed;
        let tag = el.tag.clone();
        let html_element = el.ns == Namespace::Html;
        let raw = html_element && (tag == "script" || tag == "style" || tag == "textarea" || tag == "title");
        let void = html_element && VOID.contains(&tag.as_str());
        if html_element {
            close_implied(&dom, &mut stack, &tag);
            // Rows directly in a table get a `<tbody>`, cells outside a row a `<tr>`.
            for (child, wrapper) in [("tr", "tbody"), ("td", "tr"), ("th", "tr")] {
                let top = *stack.last().expect("root");
                let outside = |e: &Element| match wrapper {
                    "tbody" => e.tag == "table",
                    _ => matches!(e.tag.as_str(), "tbody" | "thead" | "tfoot"),
                };
                if tag == child && dom.element(top).is_some_and(outside) {
                    let made = Element { tag: wrapper.to_owned(), attrs: Vec::new(), ns: Namespace::Html };
                    stack.push(dom.push(top, NodeData::Element(made)));
                }
            }
        }
        // The end tag of an element that is too deep still closes it.
        let parent = *stack.get(MAX_DEPTH).or(stack.last()).expect("root");
        let id = dom.push(parent, NodeData::Element(el));
        if raw {
            let closes = |at: &usize| bytes[i + at + 2..].get(..tag.len()).is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes()));
            let end = html[i..].match_indices("</").map(|(at, _)| at).find(closes).map_or(html.len(), |e| i + e);
            if end > i {
                let text = if tag == "script" || tag == "style" {
                    html[i..end].to_owned()
                } else {
                    decode_entities(&html[i..end])
                };
                dom.push(id, NodeData::Text(text));
            }
            i = html[end..].find('>').map_or(html.len(), |e| end + e + 1);
        } else if !void && !self_closing {
            stack.push(id);
        }
        text_start = i;
    }
    flush_text(&mut dom, &stack, text_start, html.len());
    dom
}

/// Elements deeper than this become children of the one at this depth, as in Chromium, whose limit
/// is 512. Layout calls itself for each level.
const MAX_DEPTH: usize = 100;

/// What comes after this many elements and texts of a document is left out.
const MAX_NODES: usize = 200_000;

/// Close the open elements whose end tag a `<tag>` start tag implies.
fn close_implied(dom: &Dom, stack: &mut Vec<usize>, tag: &str) {
    // (elements closed, elements the search does not look beyond)
    let (closes, within): (&[&str], &[&str]) = match tag {
        "li" => (&["li"], &["ul", "ol", "menu"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        "option" | "optgroup" => (&["option"], &["select", "datalist", "optgroup"]),
        "td" | "th" => (&["td", "th"], &["table", "tr"]),
        "tr" => (&["tr"], &["table", "tbody", "thead", "tfoot"]),
        "tbody" | "thead" | "tfoot" => (&["tbody", "thead", "tfoot"], &["table"]),
        "address" | "article" | "aside" | "blockquote" | "div" | "dl" | "fieldset" | "figcaption" | "figure"
        | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "main" | "menu" | "nav"
        | "ol" | "p" | "pre" | "section" | "table" | "ul" => (&["p"], &["button", "td", "th", "table", "caption"]),
        _ => return,
    };
    // Bounded, as model-written markup can nest without end.
    for (at, &n) in stack.iter().enumerate().rev().take(256) {
        let Some(e) = dom.element(n) else { return };
        if e.ns != Namespace::Html || within.contains(&e.tag.as_str()) {
            return;
        }
        if closes.contains(&e.tag.as_str()) {
            stack.truncate(at);
            return;
        }
        // A list item is not closed through a block that is not one of the plain wrappers.
        if matches!(tag, "li" | "dt" | "dd") && matches!(e.tag.as_str(), "table" | "td" | "th" | "section" | "article") {
            return;
        }
    }
}

/// Parse a start tag after `<`; returns the element, whether it was self-closing (`/>`), and
/// the bytes consumed (through `>`).
fn parse_tag(s: &str, parent: Option<&Element>) -> (Element, bool, usize) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
        i += 1;
    }
    let raw_name = &s[..i];
    let ns = Namespace::of(raw_name, parent);
    let svg = ns == Namespace::Svg;
    let tag = if svg {
        raw_name.to_owned()
    } else {
        raw_name.to_ascii_lowercase()
    };
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut self_closing = false;
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i] == b'>' {
            i += 1;
            break;
        }
        if b[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'>' && !(b[i] == b'/' && b.get(i + 1) == Some(&b'>')) {
            i += 1;
        }
        let name = if svg {
            s[start..i].to_owned()
        } else {
            s[start..i].to_ascii_lowercase()
        };
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                i += 1;
                let vs = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = decode_entities(&s[vs..i]);
                i = (i + 1).min(b.len());
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                value = decode_entities(&s[vs..i]);
            }
        }
        self_closing = false;
        if !name.is_empty() && !attrs.iter().any(|(k, _)| *k == name) {
            attrs.push((name, value));
        }
    }
    (Element { tag, attrs, ns }, self_closing && ns != Namespace::Html, i)
}

/// The HTML named character reference `&name;`.
fn named_entity(name: &str) -> Option<String> {
    use std::collections::HashMap;
    static TABLE: std::sync::LazyLock<HashMap<&str, &str>> = std::sync::LazyLock::new(|| {
        include_str!("../../../kinora-server/src/generation/html_entities.txt")
            .lines()
            .filter_map(|l| l.strip_prefix("e\t")?.split_once('\t'))
            .filter_map(|(name, code)| Some((name.strip_suffix(';')?, code)))
            .collect()
    });
    TABLE.get(name)?.split('+').map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32)).collect()
}

/// Decode character references (`&amp;`, `&#39;`, `&#x27;`, `&eacute;`).
#[must_use]
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let end = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
            .map_or(rest.len(), |e| e + 1);
        let name = &rest[1..end];
        let has_semi = rest[end..].starts_with(';');
        let decoded = if let Some(num) = name.strip_prefix('#') {
            let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                num.parse::<u32>().ok()
            };
            code.map(|c| char::from_u32(c).unwrap_or('\u{fffd}').to_string())
        } else {
            match name {
                "" => None,
                "amp" => Some("&".to_owned()),
                "lt" => Some("<".to_owned()),
                "gt" => Some(">".to_owned()),
                "quot" => Some("\"".to_owned()),
                "apos" => Some("'".to_owned()),
                "nbsp" => Some("\u{a0}".to_owned()),
                "ndash" => Some("\u{2013}".to_owned()),
                "mdash" => Some("\u{2014}".to_owned()),
                "hellip" => Some("\u{2026}".to_owned()),
                "copy" => Some("\u{a9}".to_owned()),
                "reg" => Some("\u{ae}".to_owned()),
                "trade" => Some("\u{2122}".to_owned()),
                "bull" => Some("\u{2022}".to_owned()),
                "middot" => Some("\u{b7}".to_owned()),
                "times" => Some("\u{d7}".to_owned()),
                _ if has_semi => named_entity(name),
                _ => None,
            }
        };
        if let Some(d) = decoded {
            out.push_str(&d);
            rest = &rest[end + usize::from(has_semi)..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_and_void() {
        let d = parse(
            "<div class=\"a b\" style='x:1'><img src=a.png><span>hi &amp; <b>yo</b></span><svg viewBox=\"0 0 1 1\"><path d=\"M0\"/><linearGradient id=g></linearGradient></svg></div>",
        );
        let div = d.find(|e| e.tag == "div").expect("div");
        assert!(d.element(div).expect("el").has_class("b"));
        let kids: Vec<_> = d.element_children(div).collect();
        assert_eq!(kids.len(), 3);
        let span = kids[1];
        assert_eq!(d.own_text(span), "hi & ");
        let svg = kids[2];
        let svg_kids: Vec<_> = d.element_children(svg).collect();
        assert_eq!(svg_kids.len(), 2);
        assert_eq!(d.element(svg_kids[1]).expect("g").tag, "linearGradient");
    }

    #[test]
    fn optional_tags_and_fragments() {
        let d = parse_fragment(
            "<html><body><table><tr><td>a<td>b<tr><th>c</table><ul><li>x<li>y</ul><p>one<div>&eacute;&check;</div></body></html>",
        );
        let tags = |i: usize| d.element_children(i).filter_map(|c| Some(d.element(c)?.tag.clone())).collect::<Vec<_>>();
        assert_eq!(tags(0), ["table", "ul", "p", "div"]);
        let tbody = d.find(|e| e.tag == "tbody").expect("tbody");
        assert_eq!(tags(tbody), ["tr", "tr"]);
        assert_eq!(tags(d.element_children(tbody).next().expect("tr")), ["td", "td"]);
        assert_eq!(tags(d.find(|e| e.tag == "ul").expect("ul")), ["li", "li"]);
        let div = d.find(|e| e.tag == "div").expect("div");
        assert_eq!(d.own_text(div), "\u{e9}\u{2713}");
    }

    #[test]
    fn raw_text() {
        let d = parse("<style>a<b{}</style><script>if (a<b) x()</script><p>t");
        let style = d.find(|e| e.tag == "style").expect("style");
        assert_eq!(d.own_text(style), "a<b{}");
        let p = d.find(|e| e.tag == "p").expect("p");
        assert_eq!(d.own_text(p), "t");
    }
}
