//! OPC package access: parts by name, relationships, target resolution.

use std::collections::HashMap;
use std::io::{Read, Seek};

use super::xml::{self, Node};

/// Total inflated size accepted for one package.
const MAX_INFLATED: u64 = 1 << 30;

pub struct Package {
    parts: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names)]
pub struct Rel {
    pub id: String,
    pub rel_type: String,
    /// Absolute part name without the leading slash (or the raw target when external).
    pub target: String,
    pub external: bool,
}

impl Package {
    pub fn open<R: Read + Seek>(reader: R) -> Result<Self, super::Error> {
        let mut zip = zip::ZipArchive::new(reader)?;
        let mut parts = HashMap::new();
        // Bound the inflated size (zip bombs); real decks are far below this.
        let mut budget = MAX_INFLATED;
        for i in 0..zip.len() {
            let f = zip.by_index(i)?;
            if f.is_dir() {
                continue;
            }
            let name = f.name().trim_start_matches('/').to_owned();
            let mut data = Vec::new();
            f.take(budget + 1).read_to_end(&mut data)?;
            budget = budget.checked_sub(data.len() as u64).ok_or_else(|| super::Error::Invalid("package too large".into()))?;
            parts.insert(name, data);
        }
        Ok(Self { parts })
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(name.trim_start_matches('/')).map(Vec::as_slice).or_else(|| {
            let lower = name.trim_start_matches('/').to_ascii_lowercase();
            self.parts.iter().find(|(k, _)| k.to_ascii_lowercase() == lower).map(|(_, v)| v.as_slice())
        })
    }

    #[must_use]
    pub fn xml(&self, name: &str) -> Option<Node> {
        self.get(name).and_then(xml::parse)
    }

    /// Relationships of a part (`ppt/slides/slide1.xml` -> `ppt/slides/_rels/slide1.xml.rels`).
    #[must_use]
    pub fn rels(&self, part: &str) -> Vec<Rel> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels_name = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
        let Some(root) = self.xml(&rels_name) else { return Vec::new() };
        root.children
            .iter()
            .filter(|c| c.local() == "Relationship")
            .map(|c| {
                let external = c.attr("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External"));
                let raw = c.attr("Target").unwrap_or_default();
                let target = if external { raw.to_owned() } else { resolve_target(dir, raw) };
                Rel {
                    id: c.attr("Id").unwrap_or_default().to_owned(),
                    rel_type: c.attr("Type").unwrap_or_default().rsplit('/').next().unwrap_or_default().to_owned(),
                    target,
                    external,
                }
            })
            .collect()
    }
}

/// Resolve a relationship target against the source part's directory.
#[must_use]
pub fn resolve_target(dir: &str, target: &str) -> String {
    let target = percent_decode(target);
    let mut stack: Vec<&str> = if target.starts_with('/') { Vec::new() } else { dir.split('/').filter(|s| !s.is_empty()).collect() };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    stack.join("/")
}

fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_owned();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
