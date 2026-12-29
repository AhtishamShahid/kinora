//! A minimal namespace-aware element tree with the `xml.etree.ElementTree`
//! semantics the font scanner relies on (`find`, `findall`, `.//tag`,
//! `.text`), built with quick-xml.

use kinora_pptx::reader::{MAX_DEPTH, MAX_ELEMENTS, attribute, reference};
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

pub(crate) const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
pub(crate) const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(crate) const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// Namespaces the scanner matches on; everything else is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    None,
    A,
    P,
    R,
    Rel,
    Other,
}

impl Ns {
    fn from_uri(uri: &str) -> Self {
        match uri {
            NS_A => Self::A,
            NS_P => Self::P,
            NS_R => Self::R,
            NS_REL => Self::Rel,
            _ => Self::Other,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Element {
    pub ns: Ns,
    pub local: Box<str>,
    attrs: Vec<(Ns, Box<str>, Box<str>)>,
    pub children: Vec<Element>,
    /// ElementTree's `.text` is non-empty (text before the first child).
    pub has_text: bool,
}

impl Element {
    pub fn is(&self, ns: Ns, local: &str) -> bool {
        self.ns == ns && &*self.local == local
    }

    /// `elem.get(name)` for an attribute without namespace.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.get_ns(Ns::None, name)
    }

    pub fn get_ns(&self, ns: Ns, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, l, _)| *n == ns && &**l == name).map(|(_, _, v)| &**v)
    }

    /// `elem.find(tag)`: first direct child.
    pub fn find(&self, ns: Ns, local: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.is(ns, local))
    }

    /// `elem.findall(tag)`: direct children.
    pub fn findall<'a>(&'a self, ns: Ns, local: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.is(ns, local))
    }

    /// `elem.findall(".//tag")`: descendants (not `self`) in document order.
    pub fn descendants<'a>(&'a self, ns: Ns, local: &str, out: &mut Vec<&'a Element>) {
        for child in &self.children {
            if child.is(ns, local) {
                out.push(child);
            }
            child.descendants(ns, local, out);
        }
    }

    /// `elem.find(".//tag")`.
    pub fn find_descendant(&self, ns: Ns, local: &str) -> Option<&Element> {
        self.children.iter().find_map(|c| if c.is(ns, local) { Some(c) } else { c.find_descendant(ns, local) })
    }
}

/// `ET.fromstring(data)`; `None` where expat would raise.
pub(crate) fn parse(data: &[u8]) -> Option<Element> {
    let mut reader = NsReader::from_str(std::str::from_utf8(data).ok()?);
    let config = reader.config_mut();
    config.check_end_names = true;
    config.expand_empty_elements = false;
    config.trim_text(false);
    // Open elements; each tracks whether it has seen a child yet.
    let mut stack: Vec<(Element, bool)> = Vec::new();
    let mut root: Option<Element> = None;
    let mut elements = 0;
    loop {
        let (resolved, event) = reader.read_resolved_event().ok()?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                elements += 1;
                if root.is_some() || stack.len() >= MAX_DEPTH || elements > MAX_ELEMENTS {
                    return None; // junk after document element
                }
                let ns = match resolved {
                    ResolveResult::Unbound => Ns::None,
                    ResolveResult::Bound(uri) => Ns::from_uri(uri.into_inner()),
                    ResolveResult::Unknown(_) => return None,
                };
                let local = start.local_name().into_inner().into();
                let mut attrs = Vec::new();
                for attr in start.attributes() {
                    let attr = attr.ok()?;
                    elements += 1;
                    if elements > MAX_ELEMENTS {
                        return None;
                    }
                    let key = attr.key.into_inner();
                    if key == "xmlns" || key.starts_with("xmlns:") {
                        continue;
                    }
                    let (attr_ns, attr_local) = reader.resolver().resolve_attribute(attr.key);
                    let attr_ns = match attr_ns {
                        ResolveResult::Unbound => Ns::None,
                        ResolveResult::Bound(uri) => Ns::from_uri(uri.into_inner()),
                        ResolveResult::Unknown(_) => return None,
                    };
                    let name: Box<str> = attr_local.into_inner().into();
                    let value: Box<str> = attribute(&attr)?.into();
                    attrs.push((attr_ns, name, value));
                }
                if let Some((_, seen_child)) = stack.last_mut() {
                    *seen_child = true;
                }
                let element = Element { ns, local, attrs, children: Vec::new(), has_text: false };
                if matches!(event, Event::Start(_)) {
                    stack.push((element, false));
                } else if let Some((parent, _)) = stack.last_mut() {
                    parent.children.push(element);
                } else {
                    root = Some(element);
                }
            }
            Event::End(_) => {
                let (element, _) = stack.pop()?;
                if let Some((parent, _)) = stack.last_mut() {
                    parent.children.push(element);
                } else {
                    root = Some(element);
                }
            }
            Event::Text(_) | Event::GeneralRef(_) => {
                let unescaped = match event {
                    Event::GeneralRef(r) => reference(&r)?,
                    Event::Text(t) => t.into_inner().into_owned(),
                    _ => String::new(),
                };
                match stack.last_mut() {
                    Some((element, seen_child)) => {
                        if !*seen_child && !unescaped.is_empty() {
                            element.has_text = true;
                        }
                    }
                    None => {
                        if !unescaped.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')) {
                            return None;
                        }
                    }
                }
            }
            Event::CData(data) => match stack.last_mut() {
                Some((element, seen_child)) => {
                    if !*seen_child && !data.is_empty() {
                        element.has_text = true;
                    }
                }
                None => return None,
            },
            Event::Eof => break,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_text() {
        assert!(parse(b"<a>&#233;</a>").expect("xml").has_text);
        assert!(!parse(b"<a><b/>&amp;</a>").expect("xml").has_text);
        assert_eq!(&*parse(b"<a t=\"R&amp;D\"/>").expect("xml").attrs[0].2, "R&D");
        for bad in [&b"<a/>&amp;"[..], b"<a>&other;</a>", b"<a>a & b</a>"] {
            assert!(parse(bad).is_none());
        }
    }

    #[test]
    fn parses_namespaces_and_text() {
        let xml = br#"<?xml version="1.0"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><a:r><a:rPr b="1"/><a:t>hi</a:t><a:t></a:t></a:r><p:x r:id="rId1"/></p:sld>"#;
        let root = parse(xml).expect("parses");
        assert!(root.is(Ns::P, "sld"));
        let run = root.find(Ns::A, "r").expect("run");
        assert_eq!(run.find(Ns::A, "rPr").and_then(|r| r.get("b")), Some("1"));
        let texts: Vec<bool> = run.findall(Ns::A, "t").map(|t| t.has_text).collect();
        assert_eq!(texts, [true, false]);
        assert_eq!(root.find(Ns::P, "x").and_then(|x| x.get_ns(Ns::R, "id")), Some("rId1"));
        assert!(parse(b"<a><b></a>").is_none());
        assert!(parse(b"<x:a/>").is_none());
        assert!(parse(b"<a/><b/>").is_none());
        assert!(parse(b"").is_none());
    }
}
