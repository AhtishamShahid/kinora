//! mem0 memory: the subset of the `mem0ai` OSS `Memory` (2.0.x) upstream
//! uses, behind upstream's two services
//! (`services/mem0_presentation_memory_service.py`,
//! `services/chat/chat_memory_store.py`, sharing
//! `services/mem0_oss_memory.py`'s process-wide client).
//!
//! What upstream does with mem0, and so what this module does:
//! * Every write is `add([{"role": "user", "content": text}], user_id=scope,
//!   infer=False)`: the text is stored verbatim (no LLM fact extraction or
//!   ADD/UPDATE/DELETE decision, so the configured mem0 LLM is never called).
//!   A point holds the text's dense embedding, its spaCy-lemmatised text
//!   (`text_lemmatized`) and the BM25 sparse vector of that text.
//! * Reads are `search(query, filters={"user_id": scope}, top_k)` — mem0's
//!   hybrid ranking: cosine similarity (threshold 0.1 on it), plus the
//!   sigmoid-normalised BM25 score of the lemmatised query when any point
//!   matches a query term, over the 4·top_k (min 60) best dense hits — and
//!   `get_all` for the legacy chat history.
//! * mem0's entity boost needs entities linked to memories, which only its
//!   `infer=True` / `update` paths create; upstream never takes them, so
//!   the boost is always empty and is not ported.
//! * Nothing upstream deletes or resets memories.
//!
//! Scopes (`user_id`): `{prefix}:{presentation_id}` for a deck,
//! `{prefix}:{presentation_id}:conversation:{conversation_id}` for a chat
//! thread.
//!
//! Configuration (upstream's environment): `MEM0_ENABLED` (default true),
//! `MEM0_TOP_K` (8), `MEM0_MAX_CONTEXT_CHARS` (6000),
//! `MEM0_PRESENTATION_NAMESPACE_PREFIX` / `MEM0_CHAT_NAMESPACE_PREFIX`
//! (`presentation`), `CHAT_MAX_STORED_TURNS` (20), `MEM0_DIR`
//! (`$APP_DATA_DIRECTORY/mem0`), `MEM0_QDRANT_PATH` (`$MEM0_DIR/qdrant`;
//! the store is `memories.sqlite` in it), `MEM0_COLLECTION_NAME`
//! (`presenton_memories`), `MEM0_EMBEDDER_PROVIDER` (`fastembed`, the only
//! one supported), `MEM0_EMBEDDER_MODEL` (`BAAI/bge-small-en-v1.5`),
//! `MEM0_EMBEDDING_DIMS` (384), `FASTEMBED_CACHE_PATH` (`$TMPDIR/fastembed_cache`;
//! the embedding model and `Qdrant/bm25`), `MEM0_REQUIRE_SPACY_MODEL` (true),
//! `MEM0_SPACY_MODEL` (`en_core_web_sm`, a package name or a pipeline
//! directory). Rust only: `PRESENTON_SPACY_MODEL_DIR`, where pipelines are
//! looked up by name (default `$APP_DATA_DIRECTORY/spacy`): the pipeline
//! directory itself, `<dir>/<name>`, or an installed package
//! `<dir>/<name>/<name>-<version>`.
//!
//! As upstream, memory turns itself off for the process (every read `""`,
//! every write a no-op) when it is disabled, the spaCy pipeline is required
//! but missing, or the embedding model cannot be loaded. A missing BM25
//! model only disables keyword scoring. The models load on first use and
//! are dropped again after [`IDLE_UNLOAD`] without memory operations.
//! mem0's anonymous telemetry (PostHog) is not reproduced.

pub mod bm25;
pub mod embedder;
pub mod spacy;
pub mod store;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use self::bm25::Bm25;
use self::embedder::TextEmbedder;
use self::spacy::Pipeline;
use self::store::Store;
use crate::chat::py::{squash_ws, strip};

/// How long the models stay loaded after the last memory operation.
pub const IDLE_UNLOAD: Duration = Duration::from_mins(10);

// ------------------------------------------------------------------ config

/// `_to_bool`.
fn env_bool(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// `_to_int`: `max(1, int(value))`, the default when unset or invalid.
fn env_int(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.trim().replace('_', "").parse::<i64>().ok()).map_or(default, |v| {
        usize::try_from(v.max(1)).unwrap_or(default)
    })
}

/// `(os.getenv(name) or default).strip() or default`.
fn env_str(name: &str, default: &str) -> String {
    let v = std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_owned());
    let v = strip(&v);
    if v.is_empty() { default.to_owned() } else { v.to_owned() }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub top_k: usize,
    pub max_context_chars: usize,
    pub presentation_prefix: String,
    pub chat_prefix: String,
    pub max_stored_turns: usize,
    pub store_path: PathBuf,
    pub collection: String,
    pub embedder_provider: String,
    pub embedder_model: String,
    pub dims: usize,
    pub fastembed_cache: PathBuf,
    pub require_spacy: bool,
    pub spacy_model: String,
    pub spacy_dir: PathBuf,
}

impl Config {
    #[must_use]
    pub fn from_env() -> Self {
        let app_data = env_str("APP_DATA_DIRECTORY", "/tmp/presenton");
        let mem0_dir = PathBuf::from(env_str("MEM0_DIR", &Path::new(&app_data).join("mem0").display().to_string()));
        let qdrant = PathBuf::from(env_str("MEM0_QDRANT_PATH", &mem0_dir.join("qdrant").display().to_string()));
        let presentation_prefix = env_str("MEM0_PRESENTATION_NAMESPACE_PREFIX", "presentation");
        let chat_prefix = std::env::var("MEM0_CHAT_NAMESPACE_PREFIX")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("MEM0_PRESENTATION_NAMESPACE_PREFIX").ok().filter(|v| !v.is_empty()))
            .map_or_else(|| "presentation".to_owned(), |v| strip(&v).to_owned());
        let chat_prefix = if chat_prefix.is_empty() { "presentation".to_owned() } else { chat_prefix };
        let fastembed_cache = std::env::var("FASTEMBED_CACHE_PATH").ok().filter(|v| !v.is_empty()).map_or_else(
            || std::env::temp_dir().join("fastembed_cache"),
            PathBuf::from,
        );
        Self {
            enabled: env_bool("MEM0_ENABLED", true),
            top_k: env_int("MEM0_TOP_K", 8),
            max_context_chars: env_int("MEM0_MAX_CONTEXT_CHARS", 6000),
            presentation_prefix,
            chat_prefix,
            max_stored_turns: env_int("CHAT_MAX_STORED_TURNS", 20),
            store_path: qdrant.join("memories.sqlite"),
            collection: env_str("MEM0_COLLECTION_NAME", "presenton_memories"),
            embedder_provider: env_str("MEM0_EMBEDDER_PROVIDER", "fastembed"),
            embedder_model: env_str("MEM0_EMBEDDER_MODEL", "BAAI/bge-small-en-v1.5"),
            dims: env_int("MEM0_EMBEDDING_DIMS", 384),
            fastembed_cache,
            require_spacy: env_bool("MEM0_REQUIRE_SPACY_MODEL", true),
            spacy_model: env_str("MEM0_SPACY_MODEL", "en_core_web_sm"),
            spacy_dir: PathBuf::from(env_str(
                "PRESENTON_SPACY_MODEL_DIR",
                &Path::new(&app_data).join("spacy").display().to_string(),
            )),
        }
    }

    /// The spaCy pipeline directory for `MEM0_SPACY_MODEL`.
    #[must_use]
    pub fn spacy_pipeline_dir(&self) -> Option<PathBuf> {
        let is_pipeline = |d: &Path| d.join("config.cfg").is_file();
        let named = Path::new(&self.spacy_model);
        if is_pipeline(named) {
            return Some(named.to_path_buf());
        }
        if is_pipeline(&self.spacy_dir) {
            return Some(self.spacy_dir.clone());
        }
        let package = self.spacy_dir.join(&self.spacy_model);
        if is_pipeline(&package) {
            return Some(package);
        }
        let mut versions: Vec<PathBuf> = std::fs::read_dir(&package)
            .ok()?
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| {
                p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{}-", self.spacy_model)))
                    && is_pipeline(p)
            })
            .collect();
        versions.sort();
        versions.pop()
    }
}

// ------------------------------------------------------------------ engine

struct Models {
    embedder: TextEmbedder,
    nlp: Option<Pipeline>,
}

impl Models {
    fn load(cfg: &Config) -> Result<Self> {
        let nlp = match cfg.spacy_pipeline_dir().map(|d| Pipeline::load(&d)) {
            Some(Ok(nlp)) => Some(nlp),
            Some(Err(e)) if cfg.require_spacy => return Err(e.context("loading the spaCy pipeline")),
            None if cfg.require_spacy => bail!(
                "spaCy model '{}' is unavailable (looked in {}); set MEM0_REQUIRE_SPACY_MODEL=false to run without lemmatization",
                cfg.spacy_model,
                cfg.spacy_dir.display()
            ),
            Some(Err(e)) => {
                tracing::warn!("mem0: spaCy pipeline unavailable, BM25 uses raw text: {e:#}");
                None
            }
            None => None,
        };
        if cfg.embedder_provider != "fastembed" {
            bail!("embedder provider {} is not supported", cfg.embedder_provider);
        }
        let embedder = TextEmbedder::load(&cfg.fastembed_cache, &cfg.embedder_model)?;
        if embedder.dim() != cfg.dims {
            bail!("embedding model has {} dimensions, MEM0_EMBEDDING_DIMS is {}", embedder.dim(), cfg.dims);
        }
        Ok(Self { embedder, nlp })
    }

    /// `lemmatize_for_bm25` (the text itself without spaCy).
    fn lemmatize(&self, text: &str) -> String {
        self.nlp.as_ref().map_or_else(|| text.to_owned(), |nlp| nlp.lemmatize_for_bm25(text))
    }
}

enum Phase {
    Uninit,
    Ready,
    Disabled,
}

enum Bm25State {
    Unloaded,
    Loaded(Arc<Bm25>),
    Failed,
}

struct State {
    phase: Phase,
    store: Option<Store>,
    models: Option<Arc<Models>>,
    bm25: Bm25State,
    generation: u64,
}

/// The process-wide memory client (`get_shared_mem0_client` plus the two
/// services' enabled flags).
pub struct Memory {
    cfg: Config,
    state: tokio::sync::Mutex<State>,
    last_used: StdMutex<Instant>,
    idle_unload: Duration,
}

static GLOBAL: OnceLock<Arc<Memory>> = OnceLock::new();

/// The memory client configured from the environment (read once).
pub fn global() -> &'static Arc<Memory> {
    GLOBAL.get_or_init(|| Arc::new(Memory::new(Config::from_env())))
}

/// One retrieved memory (the fields upstream reads).
#[derive(Debug, Clone)]
pub struct Hit {
    pub id: String,
    pub memory: String,
    pub score: f64,
    pub payload: Value,
}

fn validate_entity_id(v: &str) -> Result<String> {
    let t = strip(v);
    if t.is_empty() || t.chars().any(crate::chat::py::is_space) {
        bail!("Invalid user_id: {v:?}");
    }
    Ok(t.to_owned())
}

/// `datetime.now(timezone.utc).isoformat()`.
fn now_iso() -> String {
    format!("{}+00:00", crate::time::isoformat(chrono::Utc::now().naive_utc()))
}

/// `get_bm25_params`.
fn bm25_params(lemmatized: &str) -> (f64, f64) {
    let terms = if lemmatized.is_empty() { 1 } else { lemmatized.split(crate::chat::py::is_space).filter(|t| !t.is_empty()).count() };
    match terms {
        0..=3 => (5.0, 0.7),
        4..=6 => (7.0, 0.6),
        7..=9 => (9.0, 0.5),
        10..=15 => (10.0, 0.5),
        _ => (12.0, 0.5),
    }
}

impl Memory {
    #[must_use]
    pub fn new(cfg: Config) -> Self {
        Self::with_idle_unload(cfg, IDLE_UNLOAD)
    }

    #[must_use]
    pub fn with_idle_unload(cfg: Config, idle_unload: Duration) -> Self {
        Self {
            cfg,
            state: tokio::sync::Mutex::new(State {
                phase: Phase::Uninit,
                store: None,
                models: None,
                bm25: Bm25State::Unloaded,
                generation: 0,
            }),
            last_used: StdMutex::new(Instant::now()),
            idle_unload,
        }
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Whether memory is configured on (it may still turn off at first use).
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// Initialise on first use; afterwards make sure the models are loaded.
    /// `None` when memory is off for this process.
    async fn ready<'a>(self: &Arc<Self>, state: &'a mut State) -> Option<(Arc<Models>, &'a Store)> {
        self.touch();
        match state.phase {
            Phase::Disabled => return None,
            Phase::Uninit if !self.cfg.enabled => {
                state.phase = Phase::Disabled;
                return None;
            }
            Phase::Uninit | Phase::Ready => {}
        }
        if state.models.is_none() {
            let cfg = self.cfg.clone();
            let started = Instant::now();
            let loaded = tokio::task::spawn_blocking(move || Models::load(&cfg)).await;
            match loaded {
                Ok(Ok(models)) => {
                    tracing::info!("mem0 models loaded in {:?}", started.elapsed());
                    state.models = Some(Arc::new(models));
                    state.generation += 1;
                    tokio::spawn(unload_when_idle(Arc::downgrade(self), state.generation));
                }
                Ok(Err(e)) if matches!(state.phase, Phase::Uninit) => {
                    tracing::warn!("mem0 memory disabled for this process: {e:#}");
                    state.phase = Phase::Disabled;
                    return None;
                }
                Ok(Err(e)) => {
                    tracing::warn!("mem0 models failed to reload: {e:#}");
                    return None;
                }
                Err(e) => {
                    tracing::warn!("mem0 model loader failed: {e}");
                    return None;
                }
            }
        }
        if state.store.is_none() {
            match Store::open(&self.cfg.store_path, &self.cfg.collection).await {
                Ok(store) => state.store = Some(store),
                Err(e) => {
                    tracing::warn!("mem0 memory disabled for this process: opening the store: {e:#}");
                    state.phase = Phase::Disabled;
                    state.models = None;
                    return None;
                }
            }
        }
        state.phase = Phase::Ready;
        let models = Arc::clone(state.models.as_ref()?);
        Some((models, state.store.as_ref()?))
    }

    /// The BM25 encoder, loaded on first use (`None` for good if it cannot be).
    fn bm25(&self, state: &mut State) -> Option<Arc<Bm25>> {
        if matches!(state.phase, Phase::Disabled) || !self.cfg.enabled {
            return None;
        }
        if matches!(state.bm25, Bm25State::Unloaded) {
            state.bm25 = match bm25::model_dir(&self.cfg.fastembed_cache)
                .context("Qdrant/bm25 is not in the fastembed cache")
                .and_then(|d| Bm25::load(&d))
            {
                Ok(b) => Bm25State::Loaded(Arc::new(b)),
                Err(e) => {
                    tracing::warn!("mem0: BM25 keyword search disabled: {e:#}");
                    Bm25State::Failed
                }
            };
        }
        match &state.bm25 {
            Bm25State::Loaded(b) => Some(Arc::clone(b)),
            _ => None,
        }
    }

    /// `Memory.add([{"role": "user", "content": content}], user_id=…, infer=False)`.
    pub async fn add(self: &Arc<Self>, user_id: &str, content: &str) -> Result<Option<String>> {
        let mut state = self.state.lock().await;
        let bm25 = self.bm25(&mut state);
        let Some((models, store)) = self.ready(&mut state).await else { return Ok(None) };
        let user_id = validate_entity_id(user_id)?;
        let text = content.to_owned();
        let (vector, lemmatized, sparse) = tokio::task::spawn_blocking(move || -> Result<_> {
            let vector = models.embedder.embed(&text)?;
            let lemmatized = models.lemmatize(&text);
            let sparse = bm25.map(|b| b.embed(if lemmatized.is_empty() { &text } else { &lemmatized }));
            Ok((vector, lemmatized, sparse))
        })
        .await??;
        let id = uuid::Uuid::new_v4().to_string();
        let created_at = now_iso();
        let payload = json!({
            "user_id": user_id,
            "role": "user",
            "data": content,
            "hash": md5_hex(content),
            "created_at": created_at,
            "updated_at": created_at,
            "text_lemmatized": lemmatized,
        });
        store.insert(&id, &user_id, &payload, &vector, sparse.as_ref()).await?;
        drop(state);
        self.touch();
        Ok(Some(id))
    }

    /// `Memory.search(query, filters={"user_id": …}, top_k=…)` (threshold 0.1).
    pub async fn search(self: &Arc<Self>, user_id: &str, query: &str, top_k: usize) -> Result<Option<Vec<Hit>>> {
        const THRESHOLD: f64 = 0.1;
        let mut state = self.state.lock().await;
        let bm25 = self.bm25(&mut state);
        let Some((models, store)) = self.ready(&mut state).await else { return Ok(None) };
        let query = strip(query);
        if query.is_empty() {
            bail!("Invalid query: cannot be empty or whitespace-only.");
        }
        let user_id = validate_entity_id(user_id)?;
        let text = query.to_owned();
        let (embedding, lemmatized, sparse) = tokio::task::spawn_blocking(move || -> Result<_> {
            let lemmatized = models.lemmatize(&text);
            let embedding = models.embedder.embed(&text)?;
            let sparse = bm25.map(|b| b.embed(&lemmatized));
            Ok((embedding, lemmatized, sparse))
        })
        .await??;
        let internal = (top_k * 4).max(60);
        let semantic = store.search(&user_id, &embedding, internal).await?;
        let mut bm25_scores = std::collections::HashMap::new();
        if let Some(sparse) = sparse {
            let (midpoint, steepness) = bm25_params(&lemmatized);
            for p in store.keyword_search(&user_id, &sparse, internal).await? {
                let raw = f64::from(p.score);
                if raw > 0.0 {
                    bm25_scores.insert(p.id, 1.0 / (1.0 + (-steepness * (raw - midpoint)).exp()));
                }
            }
        }
        let max_possible = if bm25_scores.is_empty() { 1.0 } else { 2.0 };
        let mut scored: Vec<Hit> = Vec::new();
        for p in semantic {
            let semantic_score = f64::from(p.score);
            if semantic_score < THRESHOLD {
                continue;
            }
            let combined = ((semantic_score + bm25_scores.get(&p.id).copied().unwrap_or(0.0)) / max_possible).min(1.0);
            let memory = p.payload.get("data").and_then(Value::as_str).unwrap_or_default().to_owned();
            scored.push(Hit { id: p.id, memory, score: combined, payload: p.payload });
        }
        // Python's stable sort(reverse=True).
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        scored.truncate(top_k);
        scored.retain(|h| !h.memory.is_empty());
        drop(state);
        self.touch();
        Ok(Some(scored))
    }

    /// `Memory.get_all(filters={"user_id": …})` (`top_k` 20): the first 20
    /// points of the scope in id order.
    pub async fn get_all(self: &Arc<Self>, user_id: &str) -> Result<Option<Vec<Hit>>> {
        let mut state = self.state.lock().await;
        let Some((_, store)) = self.ready(&mut state).await else { return Ok(None) };
        let user_id = validate_entity_id(user_id)?;
        let points = store.list(&user_id, 20).await?;
        drop(state);
        self.touch();
        Ok(Some(
            points
                .into_iter()
                .map(|p| Hit {
                    id: p.id,
                    memory: p.payload.get("data").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    score: 0.0,
                    payload: p.payload,
                })
                .collect(),
        ))
    }

    /// Drop the models now (they reload on the next operation).
    pub async fn unload(&self) {
        let mut state = self.state.lock().await;
        state.models = None;
    }

    /// Whether the models are loaded.
    pub async fn is_loaded(&self) -> bool {
        self.state.lock().await.models.is_some()
    }

    // -------------------------------------------------- presentation service

    fn presentation_scope(&self, presentation_id: uuid::Uuid) -> String {
        format!("{}:{}", self.cfg.presentation_prefix, presentation_id.hyphenated())
    }

    /// `Mem0PresentationMemoryService._add_message`.
    async fn add_presentation_message(self: &Arc<Self>, presentation_id: uuid::Uuid, message: &str) {
        if !self.cfg.enabled || strip(message).is_empty() {
            return;
        }
        if let Err(e) = self.add(&self.presentation_scope(presentation_id), &truncate(message, 20_000)).await {
            tracing::warn!("Failed to add mem0 memory for presentation_id={presentation_id}: {e:#}");
        }
    }

    /// `store_generation_context`.
    pub async fn store_generation_context(
        self: &Arc<Self>,
        presentation_id: uuid::Uuid,
        system_prompt: Option<&str>,
        user_prompt: Option<&str>,
        extracted_document_text: Option<&str>,
        source_content: Option<&str>,
        instructions: Option<&str>,
    ) {
        let parts = [
            ("[presentation_source_prompt]\n", source_content),
            ("[presentation_generation_instructions]\n", instructions),
            ("[outline_system_prompt]\n", system_prompt),
            ("[outline_user_prompt]\n", user_prompt),
            ("[document_extracted_text]\n", extracted_document_text),
        ];
        for (tag, text) in parts {
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                self.add_presentation_message(presentation_id, &format!("{tag}{text}")).await;
            }
        }
    }

    /// `store_generated_outlines` (`None` stands for Python `None`).
    pub async fn store_generated_outlines(self: &Arc<Self>, presentation_id: uuid::Uuid, outlines: Option<&Value>) {
        let Some(outlines) = outlines else { return };
        let text = match outlines {
            Value::String(s) => s.clone(),
            v => presenton_llm::pyjson::dumps_unicode(v),
        };
        self.add_presentation_message(presentation_id, &format!("[generated_outlines]\n{text}")).await;
    }

    /// `store_slide_edit`.
    pub async fn store_slide_edit(
        self: &Arc<Self>,
        presentation_id: uuid::Uuid,
        slide_index: Option<i64>,
        edit_prompt: &str,
        edited_slide_content: &Value,
    ) {
        let edited = match edited_slide_content {
            Value::String(s) => s.clone(),
            v => presenton_llm::pyjson::dumps_unicode(v),
        };
        let index = slide_index.map_or_else(|| "unknown".to_owned(), |i| i.to_string());
        let message =
            format!("[slide_edit]\nslide_index={index}\nuser_edit_prompt={edit_prompt}\nedited_slide_content={edited}");
        self.add_presentation_message(presentation_id, &message).await;
    }

    /// `retrieve_context(presentation_id, query)`.
    pub async fn retrieve_context(self: &Arc<Self>, presentation_id: uuid::Uuid, query: &str) -> String {
        if !self.cfg.enabled {
            return String::new();
        }
        match self.search(&self.presentation_scope(presentation_id), query, self.cfg.top_k).await {
            Ok(Some(hits)) => self.join_context(&hits),
            Ok(None) => String::new(),
            Err(e) => {
                tracing::warn!("Failed to search mem0 context for presentation_id={presentation_id}: {e:#}");
                String::new()
            }
        }
    }

    /// Deduplicated memories joined by blank lines, truncated to `MEM0_MAX_CONTEXT_CHARS`.
    fn join_context(&self, hits: &[Hit]) -> String {
        let mut seen = std::collections::HashSet::new();
        let memories: Vec<&str> =
            hits.iter().map(|h| strip(&h.memory)).filter(|m| !m.is_empty() && seen.insert(*m)).collect();
        if memories.is_empty() {
            return String::new();
        }
        truncate(&memories.join("\n\n"), self.cfg.max_context_chars)
    }

    // -------------------------------------------------- chat memory store

    fn chat_scope(&self, presentation_id: uuid::Uuid, conversation_id: uuid::Uuid) -> String {
        format!("{}:{}:conversation:{}", self.cfg.chat_prefix, presentation_id.hyphenated(), conversation_id.hyphenated())
    }

    /// `ChatMemoryStore.store_chat_turn`.
    pub async fn store_chat_turn(
        self: &Arc<Self>,
        presentation_id: uuid::Uuid,
        conversation_id: uuid::Uuid,
        user_message: &str,
        assistant_message: &str,
    ) {
        if !self.cfg.enabled {
            return;
        }
        let user = squash_ws(user_message);
        let assistant = squash_ws(assistant_message);
        if user.is_empty() && assistant.is_empty() {
            return;
        }
        let mut lines = vec![CHAT_TURN_TAG.to_owned(), format!("turn_created_at={}", now_iso())];
        if !user.is_empty() {
            lines.push(format!("user={user}"));
        }
        if !assistant.is_empty() {
            lines.push(format!("assistant={assistant}"));
        }
        let payload = truncate(&lines.join("\n"), 20_000);
        if let Err(e) = self.add(&self.chat_scope(presentation_id, conversation_id), &payload).await {
            tracing::warn!(
                "Failed to add chat mem0 memory (presentation_id={presentation_id}, conversation_id={conversation_id}): {e:#}"
            );
        }
    }

    /// `ChatMemoryStore.retrieve_context`.
    pub async fn retrieve_chat_context(
        self: &Arc<Self>,
        presentation_id: uuid::Uuid,
        conversation_id: uuid::Uuid,
        query: &str,
    ) -> String {
        if !self.cfg.enabled || strip(query).is_empty() {
            return String::new();
        }
        match self.search(&self.chat_scope(presentation_id, conversation_id), strip(query), self.cfg.top_k).await {
            Ok(Some(hits)) => self.join_context(&hits),
            Ok(None) => String::new(),
            Err(e) => {
                tracing::warn!(
                    "Failed to search chat mem0 memory (presentation_id={presentation_id}, conversation_id={conversation_id}): {e:#}"
                );
                String::new()
            }
        }
    }

    /// `ChatMemoryStore.load_history`: `(role, content)` turns, oldest first.
    pub async fn load_chat_history(
        self: &Arc<Self>,
        presentation_id: uuid::Uuid,
        conversation_id: uuid::Uuid,
    ) -> Vec<(String, String)> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        let hits = match self.get_all(&self.chat_scope(presentation_id, conversation_id)).await {
            Ok(Some(hits)) => hits,
            Ok(None) => return Vec::new(),
            Err(e) => {
                tracing::warn!(
                    "Failed to load chat mem0 history (presentation_id={presentation_id}, conversation_id={conversation_id}): {e:#}"
                );
                return Vec::new();
            }
        };
        history_from_hits(&hits, self.cfg.max_stored_turns)
    }
}

const CHAT_TURN_TAG: &str = "[chat_turn]";

/// The `(role, content)` turns of `[chat_turn]` memories, oldest first
/// (the last `max_turns`), as `ChatMemoryStore.load_history` builds them.
fn history_from_hits(hits: &[Hit], max_turns: usize) -> Vec<(String, String)> {
    let mut turns: Vec<(chrono::DateTime<chrono::FixedOffset>, String, String)> = Vec::new();
    for (index, hit) in hits.iter().enumerate() {
        let text = strip(&hit.memory);
        if text.is_empty() || !text.contains(CHAT_TURN_TAG) {
            continue;
        }
        let (mut user, mut assistant, mut created) = (None, None, None);
        for line in py_splitlines(text) {
            if let Some(v) = line.strip_prefix("user=") {
                user = Some(strip(v).to_owned());
            } else if let Some(v) = line.strip_prefix("assistant=") {
                assistant = Some(strip(v).to_owned());
            } else if let Some(v) = line.strip_prefix("turn_created_at=") {
                created = parse_datetime(strip(v));
            }
        }
        if user.as_deref().unwrap_or_default().is_empty() && assistant.as_deref().unwrap_or_default().is_empty() {
            continue;
        }
        let field = |k: &str| hit.payload.get(k).and_then(Value::as_str).and_then(parse_datetime);
        let timestamp = created.or_else(|| field("created_at")).or_else(|| field("updated_at")).or_else(|| field("event_at"));
        let timestamp = timestamp.unwrap_or_else(|| {
            chrono::DateTime::from_timestamp(i64::try_from(index).unwrap_or(0), 0).unwrap_or_default().fixed_offset()
        });
        turns.push((timestamp, user.unwrap_or_default(), assistant.unwrap_or_default()));
    }
    turns.sort_by_key(|t| t.0);
    let skip = turns.len().saturating_sub(max_turns);
    let mut history = Vec::new();
    for (_, user, assistant) in turns.into_iter().skip(skip) {
        if !user.is_empty() {
            history.push(("user".to_owned(), user));
        }
        if !assistant.is_empty() {
            history.push(("assistant".to_owned(), assistant));
        }
    }
    history
}

/// `_safe_parse_datetime` (naive values are UTC).
fn parse_datetime(s: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let s = strip(s);
    if s.is_empty() {
        return None;
    }
    let s = s.replace('Z', "+00:00");
    chrono::DateTime::parse_from_rfc3339(&s)
        .ok()
        .or_else(|| crate::time::from_db(&s).map(|n| n.and_utc().fixed_offset()))
}

/// `str.splitlines()` for the line breaks a stored turn can contain.
fn py_splitlines(s: &str) -> impl Iterator<Item = &str> {
    s.split(['\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}'])
}

/// `hashlib.md5(text.encode()).hexdigest()`.
fn md5_hex(text: &str) -> String {
    use std::fmt::Write as _;
    <md5::Md5 as md5::Digest>::digest(text.as_bytes()).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `_truncate(text, limit)`: the first `limit` characters plus a marker.
#[must_use]
pub fn truncate(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        None => text.to_owned(),
        Some((i, _)) => format!("{}\n\n[TRUNCATED]", &text[..i]),
    }
}

/// Drop the models of `generation` once nothing used memory for `idle_unload`.
async fn unload_when_idle(memory: std::sync::Weak<Memory>, generation: u64) {
    loop {
        let deadline = {
            let Some(m) = memory.upgrade() else { return };
            let last = *m.last_used.lock().unwrap_or_else(PoisonError::into_inner);
            last + m.idle_unload
        };
        tokio::time::sleep_until(deadline.into()).await;
        let Some(m) = memory.upgrade() else { return };
        let mut state = m.state.lock().await;
        if state.generation != generation || state.models.is_none() {
            return;
        }
        let last = *m.last_used.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() >= m.idle_unload {
            state.models = None;
            drop(state);
            tracing::info!("mem0 models unloaded after {:?} idle", m.idle_unload);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(memory: &str, created_at: &str) -> Hit {
        Hit { id: String::new(), memory: memory.to_owned(), score: 0.0, payload: json!({"created_at": created_at}) }
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abcd", 3), "abc\n\n[TRUNCATED]");
        assert_eq!(truncate("ééé", 2), "éé\n\n[TRUNCATED]");
    }

    #[test]
    fn bm25_sigmoid_parameters() {
        assert_eq!(bm25_params(""), (5.0, 0.7));
        assert_eq!(bm25_params("a b c d"), (7.0, 0.6));
        assert_eq!(bm25_params(&"w ".repeat(16)), (12.0, 0.5));
    }

    #[test]
    fn chat_history_orders_turns_by_their_timestamps() {
        let hits = [
            hit("[chat_turn]\nturn_created_at=2026-01-02T00:00:00+00:00\nuser=second\nassistant=b", ""),
            hit("[chat_turn]\nturn_created_at=2026-01-01T00:00:00+00:00\nuser=first", ""),
            hit("not a turn", "2025-01-01T00:00:00"),
            hit("[chat_turn]\nassistant=undated", "2025-06-01T00:00:00+00:00"),
        ];
        let h = history_from_hits(&hits, 20);
        let roles: Vec<_> = h.iter().map(|(r, c)| format!("{r}:{c}")).collect();
        assert_eq!(roles, ["assistant:undated", "user:first", "user:second", "assistant:b"]);
        assert_eq!(history_from_hits(&hits, 1), [("user".to_owned(), "second".to_owned()), ("assistant".to_owned(), "b".to_owned())]);
    }

    #[test]
    fn md5_like_hashlib() {
        assert_eq!(md5_hex("hello"), "5d41402abc4b2a76b9719d911017c592");
    }

    #[test]
    fn entity_ids() {
        assert_eq!(validate_entity_id(" presentation:x ").expect("ok"), "presentation:x");
        assert!(validate_entity_id("a b").is_err());
        assert!(validate_entity_id("  ").is_err());
    }

    #[tokio::test]
    async fn disabled_memory_is_inert() {
        let mut cfg = Config::from_env();
        cfg.enabled = false;
        let m = Arc::new(Memory::new(cfg));
        let id = uuid::Uuid::nil();
        m.store_slide_edit(id, Some(0), "p", &json!({})).await;
        assert_eq!(m.retrieve_context(id, "q").await, "");
        assert!(m.add("presentation:x", "text").await.expect("ok").is_none());
        assert!(!m.is_loaded().await);
    }

    #[tokio::test]
    async fn store_ranks_like_qdrant() {
        let dir = tempfile::tempdir().expect("ok");
        let store = Store::open(&dir.path().join("m.sqlite"), "c").await.expect("ok");
        store.insert("a", "u", &json!({"data": "a"}), &[1.0, 0.0], Some(&vec![(1, 0.5)])).await.expect("ok");
        store.insert("b", "u", &json!({"data": "b"}), &[2.0, 0.0], Some(&vec![(1, 0.5), (2, 1.0)])).await.expect("ok");
        store.insert("c", "u", &json!({"data": "c"}), &[0.0, 1.0], None).await.expect("ok");
        store.insert("d", "other", &json!({"data": "d"}), &[1.0, 0.0], Some(&vec![(2, 1.0)])).await.expect("ok");
        // Equal scores: the later point first.
        let ids: Vec<_> = store.search("u", &[3.0, 0.0], 10).await.expect("ok").into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["b", "a", "c"]);
        // IDF over the whole collection (4 points; token 2 in two of them).
        let hits = store.keyword_search("u", &vec![(2, 1.0)], 10).await.expect("ok");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "b");
        let idf = ((4.0f64 - 2.0 + 0.5) / 2.5 + 1.0).ln();
        assert!((f64::from(hits[0].score) - idf).abs() < 1e-6);
        let listed: Vec<_> = store.list("u", 2).await.expect("ok").into_iter().map(|p| p.id).collect();
        assert_eq!(listed, ["a", "b"]);
    }
}
