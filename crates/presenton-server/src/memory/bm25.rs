//! fastembed's `Qdrant/bm25` sparse encoder (`fastembed/sparse/bm25.py`,
//! `embed`, i.e. document term weights) and the IDF rescoring Qdrant's
//! local mode applies to a query on a sparse vector with `Modifier.IDF`.
//!
//! Encoding: `\W`-free lower-cased words (`[^\w\s]` → space, then
//! `[^\w]` → space, split), minus punctuation tokens, stopwords and tokens
//! longer than 40 characters, Snowball-stemmed (English), each distinct
//! stem hashed to `abs(mmh3(stem))` with weight
//! `tf·(k+1) / (tf + k·(1 − b + b·len/avg_len))` (k 1.2, b 0.75, avg_len 256).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rust_stemmers::{Algorithm, Stemmer};
use unicode_categories::UnicodeCategories;

use super::spacy::hash::mmh3_32;

const K: f64 = 1.2;
const B: f64 = 0.75;
const AVG_LEN: f64 = 256.0;
const TOKEN_MAX_LENGTH: usize = 40;

/// A sparse vector: sorted, distinct indices with their weights.
pub type Sparse = Vec<(u32, f64)>;

pub struct Bm25 {
    stopwords: HashSet<String>,
    stemmer: Stemmer,
}

/// The model directory of `Qdrant/bm25` in a fastembed cache (Hugging Face
/// layout `models--Qdrant--bm25/snapshots/<rev>`, `refs/main` first).
#[must_use]
pub fn model_dir(cache: &Path) -> Option<PathBuf> {
    super::embedder::hf_snapshot(cache, "Qdrant/bm25", "config.json")
}

impl Bm25 {
    /// Load the English stopword list from the model directory
    /// (`english.txt`; a missing file means no stopwords, like fastembed).
    pub fn load(model_dir: &Path) -> Result<Self> {
        let path = model_dir.join("english.txt");
        let stopwords = if path.is_file() {
            std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?
                .lines()
                .map(str::to_owned)
                .collect()
        } else {
            HashSet::new()
        };
        Ok(Self { stopwords, stemmer: Stemmer::create(Algorithm::English) })
    }

    fn stems(&self, text: &str) -> Vec<String> {
        // remove_non_alphanumeric: [^\w\s] -> " "; SimpleTokenizer: lower, [^\w] -> " ", split.
        let mut out = Vec::new();
        for token in text.to_lowercase().split(|c: char| !is_word(c)).filter(|t| !t.is_empty()) {
            // Tokens are made of word characters, so never a punctuation character.
            if token.chars().count() == 1 && token.chars().all(UnicodeCategories::is_punctuation) {
                continue;
            }
            if self.stopwords.contains(token) || token.chars().count() > TOKEN_MAX_LENGTH {
                continue;
            }
            let stem = self.stemmer.stem(token);
            if !stem.is_empty() {
                out.push(stem.into_owned());
            }
        }
        out
    }

    /// `Bm25.embed([text])`: document term weights, sorted by index.
    #[must_use]
    pub fn embed(&self, text: &str) -> Sparse {
        let stems = self.stems(text);
        let mut counts: Vec<(String, usize)> = Vec::new();
        let mut position: HashMap<&str, usize> = HashMap::new();
        for s in &stems {
            if let Some(&i) = position.get(s.as_str()) {
                counts[i].1 += 1;
            } else {
                position.insert(s, counts.len());
                counts.push((s.clone(), 1));
            }
        }
        #[allow(clippy::cast_precision_loss)] // token counts
        let doc_len = stems.len() as f64;
        let mut weights: HashMap<u32, f64> = HashMap::new();
        for (stem, n) in counts {
            let id = mmh3_32(stem.as_bytes(), 0).unsigned_abs();
            #[allow(clippy::cast_precision_loss)]
            let n = n as f64;
            // Later stems with a colliding id overwrite earlier ones (dict assignment).
            weights.insert(id, n * (K + 1.0) / (n + K * (1.0 - B + B * doc_len / AVG_LEN)));
        }
        let mut sparse: Sparse = weights.into_iter().collect();
        sparse.sort_unstable_by_key(|e| e.0);
        sparse
    }
}

#[allow(clippy::cast_possible_truncation)] // Qdrant's float32 score array
fn as_f32(x: f64) -> f32 {
    x as f32
}

/// Python's `\w` (`str` patterns): alphanumeric characters and `_`.
fn is_word(c: char) -> bool {
    c == '_' || super::spacy::text::py_isalnum_char(c)
}

/// Qdrant's IDF: `ln((n − df + 0.5) / (df + 0.5) + 1)`.
#[must_use]
pub fn idf(df: u64, n: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let (df, n) = (df as f64, n as f64);
    ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
}

/// Qdrant's sparse dot product (`None` without a common index), summed in
/// `f64` in index order, returned as `f32` like Qdrant's score array.
#[must_use]
pub fn dot(query: &[(u32, f64)], doc: &[(u32, f64)]) -> Option<f32> {
    let (mut i, mut j) = (0, 0);
    let mut sum = 0.0f64;
    let mut overlap = false;
    while i < query.len() && j < doc.len() {
        match query[i].0.cmp(&doc[j].0) {
            std::cmp::Ordering::Equal => {
                overlap = true;
                sum += query[i].1 * doc[j].1;
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    overlap.then(|| as_f32(sum))
}
