//! spaCy's `AttributeRuler` (token patterns → POS / MORPH / LEMMA / TAG)
//! and the English rule-based `Lemmatizer` (`mode = "rule"`).
//!
//! Without a parser every `DEP` is empty, so `DEP` conditions are
//! evaluated against `""` (spaCy's matcher runs with `allow_missing`).

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use fancy_regex::Regex;

use super::hash::hash_string;
use super::msgpack::Value;
use super::text::{py_isalpha, py_isspace_str};

/// One token's annotations, as the ruler and lemmatizer see them.
#[derive(Debug, Clone, Default)]
pub struct Annotated {
    /// Token text (already lower-cased by mem0).
    pub text: String,
    pub tag: String,
    pub pos: String,
    pub morph: Vec<(String, String)>,
    pub lemma: Option<String>,
}

enum Cond {
    Eq(String),
    In(Vec<String>),
    NotIn(Vec<String>),
    Regex(Regex),
    Bool(bool),
}

impl Cond {
    fn parse(v: &Value) -> Result<Self> {
        Ok(match v {
            Value::Str(s) => Self::Eq(s.clone()),
            Value::Bool(b) => Self::Bool(*b),
            Value::Map(m) if m.len() == 1 => {
                let (op, arg) = &m[0];
                let list = || -> Result<Vec<String>> {
                    arg.as_list()
                        .context("pattern list")?
                        .iter()
                        .map(|s| s.as_str().map(str::to_owned).context("pattern list item"))
                        .collect()
                };
                match op.as_str() {
                    Some("IN") => Self::In(list()?),
                    Some("NOT_IN") => Self::NotIn(list()?),
                    Some("REGEX") => Self::Regex(Regex::new(arg.as_str().context("regex")?)?),
                    other => bail!("unsupported pattern operator {other:?}"),
                }
            }
            _ => bail!("unsupported pattern value"),
        })
    }

    fn test_str(&self, s: &str) -> bool {
        match self {
            Self::Eq(v) => v == s,
            Self::In(l) => l.iter().any(|v| v == s),
            Self::NotIn(l) => !l.iter().any(|v| v == s),
            Self::Regex(r) => r.is_match(s).unwrap_or(false),
            Self::Bool(_) => false,
        }
    }
}

enum Attr {
    Tag,
    Lower,
    Dep,
    IsSpace,
}

struct TokenSpec(Vec<(Attr, Cond)>);

impl TokenSpec {
    fn matches(&self, t: &Annotated) -> bool {
        self.0.iter().all(|(attr, cond)| match attr {
            Attr::Tag => cond.test_str(&t.tag),
            Attr::Lower => cond.test_str(&t.text.to_lowercase()),
            Attr::Dep => cond.test_str(""),
            Attr::IsSpace => matches!(cond, Cond::Bool(b) if *b == py_isspace_str(&t.text)),
        })
    }
}

struct Rule {
    patterns: Vec<Vec<TokenSpec>>,
    index: isize,
    pos: Option<String>,
    tag: Option<String>,
    morph: Option<Vec<(String, String)>>,
    lemma: Option<String>,
}

pub struct AttributeRuler {
    rules: Vec<Rule>,
}

fn parse_morph(s: &str) -> Vec<(String, String)> {
    if s == "_" || s.is_empty() {
        return Vec::new();
    }
    s.split('|').filter_map(|f| f.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

impl AttributeRuler {
    pub fn from_msgpack(v: &Value) -> Result<Self> {
        let mut rules = Vec::new();
        for p in v.as_list().context("attribute ruler patterns")? {
            let mut patterns = Vec::new();
            for seq in p.get("patterns").and_then(Value::as_list).context("patterns")? {
                let mut specs = Vec::new();
                for tok in seq.as_list().context("token pattern")? {
                    let mut conds = Vec::new();
                    for (k, c) in tok.as_map().context("token spec")? {
                        let attr = match k.as_str() {
                            Some("TAG") => Attr::Tag,
                            Some("LOWER") => Attr::Lower,
                            Some("DEP") => Attr::Dep,
                            Some("IS_SPACE") => Attr::IsSpace,
                            other => bail!("unsupported pattern attribute {other:?}"),
                        };
                        conds.push((attr, Cond::parse(c)?));
                    }
                    specs.push(TokenSpec(conds));
                }
                patterns.push(specs);
            }
            let attrs = p.get("attrs").context("attrs")?;
            let s = |k: &str| attrs.get(k).and_then(Value::as_str).map(str::to_owned);
            for (k, _) in attrs.as_map().context("attrs map")? {
                if !matches!(k.as_str(), Some("POS" | "TAG" | "MORPH" | "LEMMA" | "DEP")) {
                    bail!("unsupported attribute ruler attr {:?}", k.as_str());
                }
            }
            rules.push(Rule {
                patterns,
                index: isize::try_from(p.get("index").and_then(Value::as_int).unwrap_or(0))?,
                pos: s("POS"),
                tag: s("TAG"),
                morph: s("MORPH").map(|m| parse_morph(&m)),
                lemma: s("LEMMA"),
            });
        }
        Ok(Self { rules })
    }

    /// Apply every rule's matches, rule by rule (later rules win), each
    /// rule's matches by start then end.
    pub fn apply(&self, tokens: &mut [Annotated]) {
        for rule in &self.rules {
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for specs in &rule.patterns {
                if specs.is_empty() {
                    continue;
                }
                for start in 0..tokens.len() {
                    let end = start + specs.len();
                    if end <= tokens.len() && specs.iter().zip(&tokens[start..end]).all(|(s, t)| s.matches(t)) {
                        spans.push((start, end));
                    }
                }
            }
            spans.sort_unstable();
            spans.dedup();
            for (start, end) in spans {
                let len = end - start;
                let i = if rule.index < 0 { len.checked_sub(rule.index.unsigned_abs()) } else { Some(rule.index.unsigned_abs()) };
                let Some(i) = i.filter(|&i| i < len) else { continue };
                let t = &mut tokens[start + i];
                if let Some(tag) = &rule.tag {
                    t.tag.clone_from(tag);
                }
                if let Some(pos) = &rule.pos {
                    t.pos.clone_from(pos);
                }
                if let Some(morph) = &rule.morph {
                    t.morph.clone_from(morph);
                }
                if let Some(lemma) = &rule.lemma {
                    t.lemma = Some(lemma.clone());
                }
            }
        }
    }
}

/// The lemma tables for one part of speech.
#[derive(Default)]
struct PosTables {
    index: HashSet<String>,
    exceptions: HashMap<String, Vec<String>>,
    rules: Vec<(String, String)>,
    present: bool,
}

pub struct Lemmatizer {
    tables: HashMap<u64, PosTables>,
}

impl Lemmatizer {
    pub fn from_msgpack(v: &Value) -> Result<Self> {
        let mut tables: HashMap<u64, PosTables> = HashMap::new();
        let table = |name: &str| v.get(name).and_then(Value::as_map).with_context(|| format!("lemmatizer table {name}"));
        for (k, list) in table("lemma_index")? {
            let t = tables.entry(k.as_u64().context("index key")?).or_default();
            t.present |= !list.as_list().unwrap_or_default().is_empty();
            t.index.extend(list.as_list().unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned));
        }
        for (k, map) in table("lemma_exc")? {
            let t = tables.entry(k.as_u64().context("exc key")?).or_default();
            let map = map.as_map().unwrap_or_default();
            t.present |= !map.is_empty();
            for (word, forms) in map {
                let forms = forms.as_list().unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned);
                t.exceptions.insert(word.as_str().context("exc word")?.to_owned(), forms.collect());
            }
        }
        for (k, list) in table("lemma_rules")? {
            let t = tables.entry(k.as_u64().context("rules key")?).or_default();
            let list = list.as_list().unwrap_or_default();
            t.present |= !list.is_empty();
            for pair in list {
                let pair = pair.as_list().context("rule pair")?;
                let (Some(old), Some(new)) = (pair.first().and_then(Value::as_str), pair.get(1).and_then(Value::as_str))
                else {
                    bail!("bad lemma rule")
                };
                t.rules.push((old.to_owned(), new.to_owned()));
            }
        }
        Ok(Self { tables })
    }

    /// `EnglishLemmatizer.rule_lemmatize(token)[0]` (the lemma spaCy assigns).
    pub fn lemmatize(&self, t: &Annotated) -> String {
        let string = &t.text;
        let univ_pos = t.pos.to_lowercase();
        if matches!(univ_pos.as_str(), "" | "eol" | "space") || is_base_form(&univ_pos, &t.morph) {
            return string.to_lowercase();
        }
        let Some(tables) = self.tables.get(&hash_string(&univ_pos)).filter(|t| t.present) else {
            return if univ_pos == "propn" { string.clone() } else { string.to_lowercase() };
        };
        let lower = string.to_lowercase();
        let mut forms: Vec<String> = Vec::new();
        let mut oov_forms: Vec<String> = Vec::new();
        for (old, new) in &tables.rules {
            if let Some(stem) = lower.strip_suffix(old.as_str()) {
                let form = format!("{stem}{new}");
                if form.is_empty() {
                } else if tables.index.contains(&form) {
                    forms.insert(0, form);
                } else if !py_isalpha(&form) {
                    forms.push(form);
                } else {
                    oov_forms.push(form);
                }
            }
        }
        let mut seen = HashSet::new();
        forms.retain(|f| seen.insert(f.clone()));
        for form in tables.exceptions.get(&lower).into_iter().flatten() {
            if !forms.contains(form) {
                forms.insert(0, form.clone());
            }
        }
        forms.into_iter().next().or_else(|| oov_forms.into_iter().next()).unwrap_or_else(|| string.clone())
    }
}

/// `EnglishLemmatizer.is_base_form`.
fn is_base_form(univ_pos: &str, morph: &[(String, String)]) -> bool {
    let get = |k: &str| morph.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str());
    (univ_pos == "noun" && get("Number") == Some("Sing"))
        || (univ_pos == "verb" && get("VerbForm") == Some("Inf"))
        || (univ_pos == "verb" && get("VerbForm") == Some("Fin") && get("Tense") == Some("Pres") && get("Number").is_none())
        || (univ_pos == "adj" && get("Degree") == Some("Pos"))
        || get("VerbForm") == Some("Inf")
        || get("VerbForm") == Some("None")
        || get("Degree") == Some("Pos")
}
