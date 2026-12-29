//! The part of spaCy mem0 uses: `en_core_web_sm` with the parser and NER
//! disabled (tokenizer, tok2vec, tagger, attribute ruler, rule lemmatizer),
//! read from the installed pipeline directory (the one holding
//! `config.cfg`), and mem0's `lemmatize_for_bm25` on top.

mod data;
pub mod hash;
mod msgpack;
mod ruler;
mod tagger;
pub mod text;
mod tokenizer;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use self::hash::hash_string;
use self::msgpack::Value;
use self::ruler::{Annotated, AttributeRuler, Lemmatizer};
use self::tagger::Tagger;
use self::text::{first_chars, is_punct, last_chars, py_isalnum, py_isspace_str, word_shape};
use self::tokenizer::Tokenizer;

pub struct Pipeline {
    tokenizer: Tokenizer,
    /// `lexeme_norm` lookups (hash of the word → norm).
    lexeme_norm: HashMap<u64, String>,
    base_norms: HashMap<&'static str, &'static str>,
    stop_words: HashSet<&'static str>,
    tagger: Tagger,
    ruler: AttributeRuler,
    lemmatizer: Lemmatizer,
}

fn read_msgpack(dir: &Path, name: &str) -> Result<Value> {
    let path = dir.join(name);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    msgpack::decode(&bytes).with_context(|| format!("decoding {}", path.display()))
}

impl Pipeline {
    /// Load the pipeline in `dir` (e.g. `.../site-packages/en_core_web_sm/en_core_web_sm-3.8.0`).
    pub fn load(dir: &Path) -> Result<Self> {
        let config = std::fs::read_to_string(dir.join("config.cfg")).context("reading config.cfg")?;
        ensure!(config.contains("lang = \"en\""), "not an English pipeline");
        ensure!(config.contains("mode = \"rule\""), "lemmatizer is not rule-based");
        let tokenizer = Tokenizer::from_msgpack(&read_msgpack(dir, "tokenizer")?)?;
        let lookups = read_msgpack(dir, "vocab/lookups.bin")?;
        let mut lexeme_norm = HashMap::new();
        if let Some(table) = lookups.get("lexeme_norm").and_then(Value::as_map) {
            for (k, v) in table {
                if let (Some(k), Some(v)) = (k.as_u64(), v.as_str()) {
                    lexeme_norm.insert(k, v.to_owned());
                }
            }
        }
        let labels: Vec<String> = {
            let cfg: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join("tagger/cfg")).context("reading tagger/cfg")?)?;
            cfg["labels"]
                .as_array()
                .context("tagger labels")?
                .iter()
                .map(|l| l.as_str().unwrap_or_default().to_owned())
                .collect()
        };
        let tagger = Tagger::load(&read_msgpack(dir, "tok2vec/model")?, &read_msgpack(dir, "tagger/model")?, labels)?;
        let ruler = AttributeRuler::from_msgpack(&read_msgpack(dir, "attribute_ruler/patterns")?)?;
        let lemmatizer = Lemmatizer::from_msgpack(&read_msgpack(dir, "lemmatizer/lookups/lookups.bin")?)?;
        Ok(Self {
            tokenizer,
            lexeme_norm,
            base_norms: data::BASE_NORMS.iter().copied().collect(),
            stop_words: data::STOP_WORDS.iter().copied().collect(),
            tagger,
            ruler,
            lemmatizer,
        })
    }

    /// The lexeme `NORM`: `lexeme_norm` table, then `BASE_NORMS`, then lower case.
    fn lex_norm(&self, text: &str) -> String {
        if let Some(n) = self.lexeme_norm.get(&hash_string(text)) {
            return n.clone();
        }
        if let Some(n) = self.base_norms.get(text) {
            return (*n).to_owned();
        }
        text.to_lowercase()
    }

    /// `nlp(text)` up to the lemmatizer: tokens with tag, POS, morph and lemma.
    #[must_use]
    pub fn annotate(&self, text: &str) -> Vec<Annotated> {
        let tokens = self.tokenizer.tokenize(text);
        let features: Vec<[u64; 6]> = tokens
            .iter()
            .map(|t| {
                let norm = t.norm.clone().unwrap_or_else(|| self.lex_norm(&t.text));
                [
                    hash_string(&norm),
                    hash_string(first_chars(&t.text, 1)),
                    hash_string(last_chars(&t.text, 3)),
                    hash_string(&word_shape(&t.text)),
                    u64::from(t.spacy),
                    u64::from(py_isspace_str(&t.text)),
                ]
            })
            .collect();
        let tags = self.tagger.tag(&features);
        let mut annotated: Vec<Annotated> = tokens
            .into_iter()
            .zip(tags)
            .map(|(t, tag)| Annotated { text: t.text, tag: self.tagger.labels[tag].clone(), ..Annotated::default() })
            .collect();
        self.ruler.apply(&mut annotated);
        for t in &mut annotated {
            if t.lemma.is_none() {
                t.lemma = Some(self.lemmatizer.lemmatize(t));
            }
        }
        annotated
    }

    fn is_stop(&self, text: &str) -> bool {
        self.stop_words.contains(text.to_lowercase().as_str())
    }

    /// mem0 `lemmatize_for_bm25`: lemmas of the lower-cased text, without
    /// punctuation and stop words, keeping alphanumeric lemmas, plus the
    /// original `-ing` form when it differs from its lemma.
    #[must_use]
    pub fn lemmatize_for_bm25(&self, text: &str) -> String {
        let mut out: Vec<String> = Vec::new();
        for t in self.annotate(&text.to_lowercase()) {
            if is_punct(&t.text) || self.is_stop(&t.text) {
                continue;
            }
            let lemma = t.lemma.unwrap_or_default();
            if py_isalnum(&lemma) {
                out.push(lemma.clone());
            }
            if t.text.ends_with("ing") && t.text != lemma && py_isalnum(&t.text) {
                out.push(t.text);
            }
        }
        out.join(" ")
    }
}
