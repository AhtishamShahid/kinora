//! Icon semantic search, ported from upstream
//! `services/icon_finder_service.py` + `utils/icon_weights.py` and the
//! `fastembed_vectorstore` / fastembed pipeline they use
//! (`sentence-transformers/all-MiniLM-L6-v2`, mean pooling, L2 norm, cosine).
//!
//! * [`IconFinder`] is the service: it loads the [`IconIndex`] (vector
//!   store + ONNX model) on the first search, on a blocking thread, and drops
//!   it again after [`DEFAULT_IDLE_UNLOAD`] without searches.
//! * [`IconIndex`] is the loaded state, usable directly (tests, tools).
//! * [`normalize_icon_weight`] / [`icon_url_for_weight`] map results to
//!   `/static/icons/<weight>/<file>.svg` like `_icon_url_for_weight`.
//!
//! The vector store is the compact binary [`VectorStore`] asset
//! (`data/icons/icons-vectorstore.bin`, see [`store`] for the format and
//! `tests/icons.rs::icons_regenerate_vector_store` for the converter). The model
//! stays an external directory (`model.onnx`, `tokenizer.json`,
//! `tokenizer_config.json`), either given directly or as a fastembed /
//! Hugging Face cache (see [`resolve_model_dir`]).

pub(crate) mod bundled;
pub(crate) mod embedder;
mod onnx;
pub mod repaint;
pub mod store;
mod tokenizer;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use self::embedder::Embedder;
pub use self::store::VectorStore;

pub const DEFAULT_ICON_WEIGHT: &str = "bold";
pub const ALLOWED_ICON_WEIGHTS: [&str; 6] = ["bold", "duotone", "fill", "light", "regular", "thin"];

/// How long the model stays loaded after the last search.
pub const DEFAULT_IDLE_UNLOAD: Duration = Duration::from_mins(10);

/// Bundled vector store path relative to the crate's `data/` directory.
pub const VECTOR_STORE_ASSET: &str = "icons/icons-vectorstore.bin";

/// Lower-cased substring of the Hugging Face cache entry that holds the model
/// (`ICON_MODEL_CACHE_MARKER`).
const MODEL_CACHE_MARKER: &str = "all-minilm-l6-v2";

/// `normalize_icon_weight`: trimmed, lower-cased, `_` → `-`, else `bold`.
/// `None` stands for a non-string value.
#[must_use]
pub fn normalize_icon_weight(value: Option<&str>) -> &'static str {
    let Some(value) = value else { return DEFAULT_ICON_WEIGHT };
    let normalized = value.trim_matches(is_python_space).to_lowercase().replace('_', "-");
    ALLOWED_ICON_WEIGHTS.into_iter().find(|w| *w == normalized).unwrap_or(DEFAULT_ICON_WEIGHT)
}

/// Python's `str.isspace` (`str.strip()` with no argument): Unicode
/// whitespace plus the ASCII separators U+001C–U+001F.
fn is_python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `_base_icon_name`: the part before `||`, minus the first matching `-<weight>` suffix.
#[must_use]
pub fn base_icon_name(icon_name: &str) -> &str {
    let name = icon_name.split("||").next().unwrap_or_default();
    ALLOWED_ICON_WEIGHTS
        .into_iter()
        .find_map(|weight| name.strip_suffix(weight).and_then(|n| n.strip_suffix('-')))
        .unwrap_or(name)
}

/// `_icon_filename_for_weight`.
fn icon_filename(base: &str, weight: &str) -> String {
    if weight == "regular" { format!("{base}.svg") } else { format!("{base}-{weight}.svg") }
}

/// `_icon_url_for_weight` without `absolute_fastapi_asset_url`: the
/// `/static/icons/<weight>/<file>.svg` path, falling back to the bold file
/// when `static_dir/icons/<weight>/<file>` does not exist.
#[must_use]
pub fn icon_url_for_weight(icon_name: &str, weight: &str, static_dir: &Path) -> String {
    let mut weight = normalize_icon_weight(Some(weight));
    let base = base_icon_name(icon_name);
    let mut filename = icon_filename(base, weight);
    if !static_dir.join("icons").join(weight).join(&filename).is_file() {
        weight = DEFAULT_ICON_WEIGHT;
        filename = icon_filename(base, weight);
    }
    format!("/static/icons/{weight}/{filename}")
}

/// The directory holding `model.onnx`: `dir` itself, or the first snapshot
/// of a `models--*all-minilm-l6-v2*` entry in a fastembed / Hugging Face
/// cache directory (as `_has_icon_model` looks for it; snapshots in name
/// order).
#[must_use]
pub fn resolve_model_dir(dir: &Path) -> Option<PathBuf> {
    if dir.join("model.onnx").is_file() {
        return Some(dir.to_path_buf());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| {
            let e = e.ok()?;
            let name = e.file_name().to_string_lossy().to_lowercase();
            (name.starts_with("models--") && name.contains(MODEL_CACHE_MARKER)).then(|| e.path())
        })
        .collect();
    entries.sort();
    entries.into_iter().find_map(|entry| {
        let mut snapshots: Vec<PathBuf> =
            std::fs::read_dir(entry.join("snapshots")).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
        snapshots.sort();
        snapshots.into_iter().find(|s| s.join("model.onnx").is_file())
    })
}

/// The vector store and the embedding model, loaded.
pub struct IconIndex {
    store: VectorStore,
    embedder: Embedder,
}

impl IconIndex {
    /// Load the binary vector store at `store` and the model from `model_dir`
    /// (a model directory or a cache directory, see [`resolve_model_dir`]).
    pub fn load(store: &Path, model_dir: &Path) -> Result<Self> {
        let store = VectorStore::load(store)?;
        let dir =
            resolve_model_dir(model_dir).with_context(|| format!("no icon model under {}", model_dir.display()))?;
        let embedder = Embedder::load(&dir)?;
        anyhow::ensure!(
            store.is_empty() || store.dim() == embedder.dim(),
            "vector store dimension {} differs from the model's {}",
            store.dim(),
            embedder.dim()
        );
        Ok(Self { store, embedder })
    }

    #[must_use]
    pub fn store(&self) -> &VectorStore {
        &self.store
    }

    /// Token ids the model sees for `text` (`[CLS]` … `[SEP]`).
    #[must_use]
    pub fn token_ids(&self, text: &str) -> Vec<u32> {
        self.embedder.token_ids(text)
    }

    /// The query embedding fastembed would produce (unit length, `f32`).
    pub fn embed(&self, text: &str) -> Result<Vec<f32>> {
        self.embedder.embed(text)
    }

    /// `FastembedVectorstore.search`: the `k` best `(name, cosine)` pairs.
    /// `k == 0` or an empty store returns nothing without embedding.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<(&str, f32)>> {
        if k == 0 || self.store.is_empty() {
            return Ok(Vec::new());
        }
        let embedding = self.embed(query)?;
        Ok(self.store.search(&embedding, k).into_iter().map(|(i, score)| (self.store.name(i), score)).collect())
    }
}

/// The icon search service (`IconFinderService`).
///
/// Cheap to clone; clones share the loaded model.
#[derive(Clone)]
pub struct IconFinder {
    shared: Arc<Shared>,
}

struct Shared {
    store_path: PathBuf,
    model_dir: PathBuf,
    idle_unload: Duration,
    slot: tokio::sync::Mutex<Slot>,
    last_used: Mutex<Instant>,
    loads: AtomicU64,
}

enum Slot {
    Unloaded {
        generation: u64,
    },
    Loaded {
        index: Arc<IconIndex>,
        generation: u64,
    },
    /// Loading failed once; like upstream, never retried.
    Failed,
}

impl IconFinder {
    /// `store_path`: the binary vector store; `model_dir`: the model or a
    /// fastembed cache directory. Nothing is read until the first search.
    pub fn new(store_path: impl Into<PathBuf>, model_dir: impl Into<PathBuf>) -> Self {
        Self::with_idle_unload(store_path, model_dir, DEFAULT_IDLE_UNLOAD)
    }

    pub fn with_idle_unload(
        store_path: impl Into<PathBuf>,
        model_dir: impl Into<PathBuf>,
        idle_unload: Duration,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                store_path: store_path.into(),
                model_dir: model_dir.into(),
                idle_unload,
                slot: tokio::sync::Mutex::new(Slot::Unloaded { generation: 0 }),
                last_used: Mutex::new(Instant::now()),
                loads: AtomicU64::new(0),
            }),
        }
    }

    /// `search_icons`: icon URLs (`/static/icons/<weight>/<file>.svg`) for
    /// the `k` best matches; empty when the assets are missing, loading
    /// failed or the search errors. `weight` is normalised
    /// ([`normalize_icon_weight`]); `static_dir` is the directory holding
    /// `icons/<weight>/`. Callers map a negative `limit` to 0.
    pub async fn search(&self, query: &str, k: usize, weight: &str, static_dir: &Path) -> Vec<String> {
        let Some(index) = self.index().await else { return Vec::new() };
        let weight = normalize_icon_weight(Some(weight));
        let query = query.to_owned();
        let static_dir = static_dir.to_path_buf();
        let task = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
            let hits = index.search(&query, k)?;
            Ok(hits.into_iter().map(|(name, _)| icon_url_for_weight(name, weight, &static_dir)).collect())
        });
        let result = task.await;
        self.touch();
        match result {
            Ok(Ok(urls)) => urls,
            Ok(Err(e)) => {
                tracing::warn!("icon search error: {e:#}");
                Vec::new()
            }
            Err(e) => {
                tracing::warn!("icon search task failed: {e}");
                Vec::new()
            }
        }
    }

    /// Whether the model is currently loaded.
    pub async fn is_loaded(&self) -> bool {
        matches!(*self.shared.slot.lock().await, Slot::Loaded { .. })
    }

    /// How many times the model has been loaded (successfully or not).
    #[must_use]
    pub fn load_count(&self) -> u64 {
        self.shared.loads.load(Ordering::Relaxed)
    }

    /// Drop the loaded model now (it reloads on the next search).
    pub async fn unload(&self) {
        let mut slot = self.shared.slot.lock().await;
        if let Slot::Loaded { generation, .. } = *slot {
            *slot = Slot::Unloaded { generation: generation + 1 };
        }
    }

    fn touch(&self) {
        self.shared.touch();
    }

    /// The loaded index, loading it first if needed. Concurrent callers
    /// wait on the slot lock, so the model loads once; the load runs in its
    /// own task, so a cancelled search does not throw a finished load away.
    async fn index(&self) -> Option<Arc<IconIndex>> {
        let shared = Arc::clone(&self.shared);
        tokio::spawn(shared.get_or_load()).await.ok().flatten()
    }
}

impl Shared {
    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    async fn get_or_load(self: Arc<Self>) -> Option<Arc<IconIndex>> {
        let mut slot = self.slot.lock().await;
        self.touch();
        let generation = match &*slot {
            Slot::Loaded { index, .. } => return Some(Arc::clone(index)),
            Slot::Failed => return None,
            Slot::Unloaded { generation } => generation + 1,
        };
        let (store, model) = (self.store_path.clone(), self.model_dir.clone());
        let started = Instant::now();
        self.loads.fetch_add(1, Ordering::Relaxed);
        let loaded = tokio::task::spawn_blocking(move || IconIndex::load(&store, &model)).await;
        match loaded {
            Ok(Ok(index)) => {
                tracing::info!("icon search model loaded in {:?}", started.elapsed());
                let index = Arc::new(index);
                *slot = Slot::Loaded { index: Arc::clone(&index), generation };
                drop(slot);
                self.touch();
                tokio::spawn(unload_when_idle(Arc::downgrade(&self), generation));
                Some(index)
            }
            Ok(Err(e)) => {
                tracing::warn!("icon search disabled: {e:#}");
                *slot = Slot::Failed;
                None
            }
            Err(e) => {
                tracing::warn!("icon search disabled: loader task failed: {e}");
                *slot = Slot::Failed;
                None
            }
        }
    }
}

/// Drop the index of `generation` once nothing searched for `idle_unload`.
/// Searches still running keep their own `Arc` until they finish.
async fn unload_when_idle(shared: std::sync::Weak<Shared>, generation: u64) {
    loop {
        let deadline = {
            let Some(shared) = shared.upgrade() else { return };
            let last = *shared.last_used.lock().unwrap_or_else(PoisonError::into_inner);
            last + shared.idle_unload
        };
        tokio::time::sleep_until(deadline.into()).await;
        let Some(shared) = shared.upgrade() else { return };
        let mut slot = shared.slot.lock().await;
        match &*slot {
            Slot::Loaded { generation: current, .. } if *current == generation => {}
            _ => return,
        }
        let last = *shared.last_used.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() >= shared.idle_unload {
            let old = std::mem::replace(&mut *slot, Slot::Unloaded { generation });
            drop(slot);
            drop(old);
            tracing::info!("icon search model unloaded after {:?} idle", shared.idle_unload);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights() {
        assert_eq!(normalize_icon_weight(None), "bold");
        assert_eq!(normalize_icon_weight(Some(" Thin\n")), "thin");
        assert_eq!(normalize_icon_weight(Some("\u{1c}FILL\u{a0}")), "fill");
        assert_eq!(normalize_icon_weight(Some("duo_tone")), "bold");
        assert_eq!(normalize_icon_weight(Some("")), "bold");
        assert_eq!(normalize_icon_weight(Some("\u{212a}")), "bold");
    }

    #[test]
    fn base_names() {
        assert_eq!(base_icon_name("chart-bar-bold||chart,graph"), "chart-bar");
        assert_eq!(base_icon_name("chart-bar"), "chart-bar");
        assert_eq!(base_icon_name("bold"), "bold");
        assert_eq!(base_icon_name("x-thin-bold"), "x-thin");
        assert_eq!(base_icon_name("-light"), "");
    }

    #[test]
    fn urls_fall_back_to_bold() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("icons/thin")).expect("mkdir");
        std::fs::write(dir.path().join("icons/thin/acorn-thin.svg"), "").expect("write");
        std::fs::create_dir_all(dir.path().join("icons/regular")).expect("mkdir");
        std::fs::write(dir.path().join("icons/regular/acorn.svg"), "").expect("write");
        let url = |weight| icon_url_for_weight("acorn-bold", weight, dir.path());
        assert_eq!(url("thin"), "/static/icons/thin/acorn-thin.svg");
        assert_eq!(url("Regular"), "/static/icons/regular/acorn.svg");
        assert_eq!(url("fill"), "/static/icons/bold/acorn-bold.svg");
        assert_eq!(url("nope"), "/static/icons/bold/acorn-bold.svg");
    }

    #[test]
    fn model_dir_resolution() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(resolve_model_dir(dir.path()), None);
        let snap = dir.path().join("models--Qdrant--all-MiniLM-L6-v2-onnx/snapshots/abc");
        std::fs::create_dir_all(&snap).expect("mkdir");
        assert_eq!(resolve_model_dir(dir.path()), None);
        std::fs::write(snap.join("model.onnx"), "").expect("write");
        assert_eq!(resolve_model_dir(dir.path()), Some(snap.clone()));
        assert_eq!(resolve_model_dir(&snap), Some(snap));
    }

    #[tokio::test]
    async fn missing_assets_give_no_results() {
        let dir = tempfile::tempdir().expect("tempdir");
        let finder = IconFinder::new(dir.path().join("missing.bin"), dir.path());
        assert!(finder.search("chart", 3, "bold", dir.path()).await.is_empty());
        assert!(!finder.is_loaded().await);
        assert!(finder.search("chart", 3, "bold", dir.path()).await.is_empty());
    }
}
