//! mem0's `FastEmbedEmbedding`: fastembed `TextEmbedding(model_name)` on
//! `text.replace("\n", " ")`, computed by the BERT forward pass of the
//! icon search ([`crate::icons::embedder`]).
//!
//! Supported fastembed models (others leave mem0 disabled, as a fastembed
//! load failure does upstream):
//! * `BAAI/bge-small-en-v1.5` (upstream default): `Qdrant/bge-small-en-v1.5-onnx-Q`,
//!   `model_optimized.onnx`, CLS pooling. That file is a quantised,
//!   graph-optimised export; it loads only if its MatMul weights are plain
//!   float initializers (see the module docs of [`crate::memory`]).
//! * `sentence-transformers/all-MiniLM-L6-v2`: `Qdrant/all-MiniLM-L6-v2-onnx`,
//!   `model.onnx`, mean pooling (the icon model).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::icons::embedder::Embedder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    Cls,
    Mean,
}

/// `(model name, Hugging Face repo, ONNX file, pooling, dimensions)`.
const MODELS: &[(&str, &str, &str, Pooling, usize)] = &[
    ("BAAI/bge-small-en-v1.5", "Qdrant/bge-small-en-v1.5-onnx-Q", "model_optimized.onnx", Pooling::Cls, 384),
    ("sentence-transformers/all-MiniLM-L6-v2", "Qdrant/all-MiniLM-L6-v2-onnx", "model.onnx", Pooling::Mean, 384),
];

/// The snapshot directory of Hugging Face repo `repo` in cache `cache`
/// (`models--<org>--<name>/snapshots/<rev>`), the `refs/main` revision
/// first, else the first snapshot (by name) holding `required`.
#[must_use]
pub fn hf_snapshot(cache: &Path, repo: &str, required: &str) -> Option<PathBuf> {
    let entry = cache.join(format!("models--{}", repo.replace('/', "--")));
    if let Ok(rev) = std::fs::read_to_string(entry.join("refs/main")) {
        let dir = entry.join("snapshots").join(rev.trim());
        if dir.join(required).is_file() {
            return Some(dir);
        }
    }
    let mut snapshots: Vec<PathBuf> =
        std::fs::read_dir(entry.join("snapshots")).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
    snapshots.sort();
    snapshots.into_iter().find(|s| s.join(required).is_file())
}

pub struct TextEmbedder {
    embedder: Embedder,
    pooling: Pooling,
}

impl TextEmbedder {
    /// Load fastembed model `model` from fastembed cache `cache`.
    pub fn load(cache: &Path, model: &str) -> Result<Self> {
        let Some(&(_, repo, file, pooling, _)) = MODELS.iter().find(|m| m.0.eq_ignore_ascii_case(model)) else {
            bail!("embedding model {model} is not supported by this build");
        };
        let dir = hf_snapshot(cache, repo, file)
            .with_context(|| format!("model {model} ({repo}/{file}) is not in the fastembed cache {}", cache.display()))?;
        let embedder = Embedder::load_file(&dir, file).with_context(|| format!("loading {}", dir.join(file).display()))?;
        Ok(Self { embedder, pooling })
    }

    #[must_use]
    pub fn dim(&self) -> usize {
        self.embedder.dim()
    }

    /// `FastEmbedEmbedding.embed(text)`.
    pub fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let text = text.replace('\n', " ");
        match self.pooling {
            Pooling::Cls => self.embedder.embed_cls(&text),
            Pooling::Mean => self.embedder.embed(&text),
        }
    }
}
