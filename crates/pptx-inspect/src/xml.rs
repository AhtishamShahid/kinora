//! A tiny owned XML element tree, good enough for reading OOXML parts.

use anyhow::Result;
use quick_xml::{Reader, escape::unescape, events::Event};

#[derive(Debug, Default, Clone)]
pub struct El {
    /// Qualified name as written, e.g. `a:prstGeom`.
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<El>,
    pub text: String,
}

impl El {
    #[must_use]
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// Local name without the namespace prefix.
    #[must_use]
    pub fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    #[must_use]
    pub fn child(&self, local: &str) -> Option<&El> {
        self.children.iter().find(|c| c.local() == local)
    }

    pub fn children_named<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a El> + 'a {
        self.children.iter().filter(move |c| c.local() == local)
    }

    /// Follow a path of local names.
    #[must_use]
    pub fn path(&self, locals: &[&str]) -> Option<&El> {
        locals.iter().try_fold(self, |el, l| el.child(l))
    }

    /// Depth-first search for the first descendant with this local name.
    #[must_use]
    pub fn find(&self, local: &str) -> Option<&El> {
        self.children
            .iter()
            .find_map(|c| if c.local() == local { Some(c) } else { c.find(local) })
    }

    pub fn find_all<'a>(&'a self, local: &str, out: &mut Vec<&'a El>) {
        for c in &self.children {
            if c.local() == local {
                out.push(c);
            }
            c.find_all(local, out);
        }
    }
}

pub fn parse(xml: &str) -> Result<El> {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<El> = vec![El::default()];
    loop {
        match reader.read_event()? {
            Event::Start(e) => stack.push(element(&e)?),
            Event::Empty(e) => {
                let el = element(&e)?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(el);
                }
            }
            Event::End(_) => {
                if stack.len() > 1
                    && let Some(el) = stack.pop()
                    && let Some(parent) = stack.last_mut()
                {
                    parent.children.push(el);
                }
            }
            Event::Text(t) => {
                if let Some(el) = stack.last_mut() {
                    el.text.push_str(&t);
                }
            }
            Event::GeneralRef(r) => {
                if let Some(el) = stack.last_mut() {
                    el.text.push_str(&unescape(&format!("&{};", &*r))?);
                }
            }
            Event::CData(t) => {
                if let Some(el) = stack.last_mut() {
                    el.text.push_str(&t);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let root = stack.into_iter().next().unwrap_or_default();
    Ok(root.children.into_iter().next().unwrap_or_default())
}

fn element(e: &quick_xml::events::BytesStart<'_>) -> Result<El> {
    let mut el = El { name: e.name().as_ref().to_owned(), ..El::default() };
    for a in e.attributes() {
        let a = a?;
        el.attrs.push((
            a.key.as_ref().to_owned(),
            unescape(&a.value)?.into_owned(),
        ));
    }
    Ok(el)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references() {
        let el = parse("<a t=\"R&amp;D\">caf&#233; &lt;b&gt;</a>").expect("xml");
        assert_eq!((el.attr("t"), el.text.as_str()), (Some("R&D"), "caf\u{e9} <b>"));
    }
}
