//! A small read-only XML tree for OOXML parts.
//!
//! Element names are stored with a canonical prefix (`a:`, `p:`, `r:`, `c:`,
//! ...) derived from the namespace URI, whatever prefix the file used, so the
//! reader can match `a:off` regardless of how the producer declared it.

use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesRef, BytesStart, Event};

use super::unpack::MAX_ELEMENTS;

/// Deepest nesting read from an Office file. Everything that walks such a tree calls itself for each
/// level, so a file could end the program otherwise. Real files stay far below.
pub const MAX_DEPTH: usize = 256;

#[derive(Debug, Default, Clone)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// Concatenated character data directly inside this element.
    pub text: String,
}

const KNOWN: &[(&str, &str)] = &[
    ("http://schemas.openxmlformats.org/drawingml/2006/main", "a"),
    ("http://schemas.openxmlformats.org/presentationml/2006/main", "p"),
    ("http://schemas.openxmlformats.org/officeDocument/2006/relationships", "r"),
    ("http://schemas.openxmlformats.org/drawingml/2006/chart", "c"),
    ("http://schemas.openxmlformats.org/package/2006/relationships", "rel"),
    ("http://schemas.openxmlformats.org/drawingml/2006/picture", "pic"),
    ("http://schemas.openxmlformats.org/markup-compatibility/2006", "mc"),
    ("http://schemas.microsoft.com/office/drawing/2010/main", "a14"),
    ("http://schemas.openxmlformats.org/drawingml/2006/diagram", "dgm"),
    ("http://schemas.microsoft.com/office/powerpoint/2010/main", "p14"),
    ("http://schemas.openxmlformats.org/spreadsheetml/2006/main", "x"),
];

impl Node {
    #[must_use]
    pub fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[must_use]
    pub fn attr_f64(&self, name: &str) -> Option<f64> {
        self.attr(name).and_then(|v| v.trim().parse::<f64>().ok())
    }

    pub fn attr_i64(&self, name: &str) -> Option<i64> {
        self.attr(name).and_then(|v| v.trim().parse::<i64>().ok())
    }

    /// `true`/`1` attribute values.
    #[must_use]
    pub fn attr_bool(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }

    #[must_use]
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Follow a path of child names.
    #[must_use]
    pub fn at(&self, path: &[&str]) -> Option<&Node> {
        let mut cur = self;
        for p in path {
            cur = cur.child(p)?;
        }
        Some(cur)
    }

    /// First descendant (depth first, document order) with the name.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&Node> {
        for c in &self.children {
            if c.name == name {
                return Some(c);
            }
            if let Some(f) = c.find(name) {
                return Some(f);
            }
        }
        None
    }

    /// All descendants with the name, in document order.
    pub fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.find_all(name, out);
        }
    }

    /// No attributes and no children (an "empty" element such as `<a:rPr/>`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.attrs.is_empty() && self.children.is_empty() && self.text.is_empty()
    }
}

fn canonical(uri: &str) -> Option<&'static str> {
    KNOWN.iter().find(|(u, _)| *u == uri).map(|(_, p)| *p)
}

struct Scope {
    /// prefix -> canonical prefix (or the original prefix when unknown)
    map: Vec<(String, String)>,
}

fn resolve(scopes: &[Scope], prefix: &str) -> Option<String> {
    for s in scopes.iter().rev() {
        if let Some((_, c)) = s.map.iter().find(|(p, _)| p == prefix) {
            return Some(c.clone());
        }
    }
    None
}

fn qualify(scopes: &[Scope], raw: &str, is_attr: bool) -> String {
    match raw.split_once(':') {
        Some((pre, local)) => {
            let p = resolve(scopes, pre).unwrap_or_else(|| pre.to_owned());
            if p.is_empty() { local.to_owned() } else { format!("{p}:{local}") }
        }
        None if is_attr => raw.to_owned(),
        None => match resolve(scopes, "") {
            Some(p) if !p.is_empty() => format!("{p}:{raw}"),
            _ => raw.to_owned(),
        },
    }
}

fn open(e: &BytesStart<'_>, scopes: &mut Vec<Scope>) -> Node {
    let mut map = Vec::new();
    let mut raw_attrs = Vec::new();
    for a in e.attributes().with_checks(false).flatten() {
        let key = a.key.as_ref().to_owned();
        let value = attribute(&a).unwrap_or_else(|| a.value.clone().into_owned());
        if key == "xmlns" {
            map.push((String::new(), canonical(&value).map_or_else(String::new, str::to_owned)));
        } else if let Some(p) = key.strip_prefix("xmlns:") {
            map.push((p.to_owned(), canonical(&value).map_or_else(|| p.to_owned(), str::to_owned)));
        } else {
            raw_attrs.push((key, value));
        }
    }
    scopes.push(Scope { map });
    let name = qualify(scopes, e.name().as_ref(), false);
    let attrs = raw_attrs.into_iter().map(|(k, v)| (qualify(scopes, &k, true), v)).collect();
    Node { name, attrs, children: Vec::new(), text: String::new() }
}

/// The text that a reference in it (`&amp;`, `&#233;`) stands for: these come separately from the text around them.
#[must_use]
pub fn reference(r: &BytesRef<'_>) -> Option<String> {
    unescape(&format!("&{};", &**r)).ok().map(std::borrow::Cow::into_owned)
}

/// The value of an attribute, with its spaces and line breaks as they are.
#[must_use]
pub fn attribute(a: &Attribute<'_>) -> Option<String> {
    unescape(&a.value).ok().map(std::borrow::Cow::into_owned)
}

/// Parse a document; returns the root element (an empty node on failure).
#[must_use]
pub fn parse(data: &[u8]) -> Option<Node> {
    let data = String::from_utf8_lossy(data);
    let mut reader = Reader::from_str(&data);
    reader.config_mut().allow_dangling_amp = true;
    let mut stack: Vec<Node> = Vec::new();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut root = None;
    let mut elements = 0;
    loop {
        let event = reader.read_event();
        if let Ok(Event::Start(e) | Event::Empty(e)) = &event {
            elements += 1 + e.attributes().with_checks(false).count();
            if elements > MAX_ELEMENTS {
                return None;
            }
        }
        match event {
            Ok(Event::Start(e)) => {
                if stack.len() >= MAX_DEPTH {
                    return None;
                }
                let n = open(&e, &mut scopes);
                stack.push(n);
            }
            Ok(Event::Empty(e)) => {
                let n = open(&e, &mut scopes);
                scopes.pop();
                match stack.last_mut() {
                    Some(parent) => parent.children.push(n),
                    None => root = Some(n),
                }
            }
            Ok(Event::End(_)) => {
                scopes.pop();
                let n = stack.pop()?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(n),
                    None => root = Some(n),
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&reference(&r).unwrap_or_else(|| format!("&{};", &*r)));
                }
            }
            Ok(Event::CData(t)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return root.or_else(|| stack.into_iter().next()),
            Ok(_) => {}
        }
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_in_text_and_attributes() {
        let node = parse(b"<a t=\"&lt;R&amp;D&#233;&gt;\"> R&amp;D &#x20AC;&#233;<b/>&lt;x&gt; </a>").expect("root");
        assert_eq!(node.attrs, [("t".to_owned(), "<R&D\u{e9}>".to_owned())]);
        assert_eq!(node.text, " R&D \u{20ac}\u{e9}<x> ");
        // What is not XML stays as it is.
        assert_eq!(parse(b"<a>a & b &other; c&amp;d</a>").expect("root").text, "a & b &other; c&d");
        assert_eq!(parse(b"\xef\xbb\xbf<a>caf\xe9</a>").expect("root").text, "caf\u{fffd}");
    }
}
