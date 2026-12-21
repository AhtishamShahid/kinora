//! Differential tests for `presenton_server::icons` against the upstream
//! Python `IconFinderService.search_icons` (fastembed + fastembed_vectorstore).
//!
//! `tests/fixtures/icons/python-search.json` holds, per query, the token ids
//! and the Python results for several `(k, weight)` pairs, plus raw query
//! embeddings for a few queries. The model is not in the repository: tests
//! that need it read `PRESENTON_ICON_MODEL_DIR` (a model directory or a
//! fastembed cache) and are skipped when it is absent.
//!
//! The binary vector store `data/icons/icons-vectorstore.bin` is generated
//! from upstream `assets/icons-vectorstore.json` by the ignored test
//! `icons_regenerate_vector_store` (`ICONS_VECTORSTORE_JSON` = the JSON path):
//!
//! ```sh
//! ICONS_VECTORSTORE_JSON=.../servers/fastapi/assets/icons-vectorstore.json \
//!   cargo test -p presenton-server --test icons -- --ignored icons_regenerate_vector_store
//! ```

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use presenton_server::icons::{self, IconFinder, IconIndex, VectorStore};
use serde_json::Value;

const DEFAULT_MODEL_DIR: &str = "/tmp/claude-0/s/791557286697/scratchpad/src/servers/fastapi/fastembed_cache";

fn store_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data").join(icons::VECTOR_STORE_ASSET)
}

fn model_dir() -> Option<PathBuf> {
    let dir =
        std::env::var_os("PRESENTON_ICON_MODEL_DIR").map_or_else(|| PathBuf::from(DEFAULT_MODEL_DIR), PathBuf::from);
    if icons::resolve_model_dir(&dir).is_some() {
        Some(dir)
    } else {
        eprintln!("skipping: no icon model under {} (set PRESENTON_ICON_MODEL_DIR)", dir.display());
        None
    }
}

fn fixture() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/icons/python-search.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("fixture JSON")
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_owned()).collect()
}

/// A static dir holding exactly the SVGs the expected results name, so a
/// different weight/file choice would fall back to bold and show up.
fn static_dir_for(fixture: &Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut files = BTreeSet::new();
    for query in fixture["queries"].as_array().expect("queries") {
        for case in query["cases"].as_array().expect("cases") {
            files.extend(strings(&case["result"]));
        }
    }
    for url in files {
        let path = dir.path().join(url.strip_prefix("/static/").expect("static url"));
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "").expect("write");
    }
    dir
}

fn case_k(case: &Value) -> usize {
    usize::try_from(case["k"].as_i64().expect("k").max(0)).expect("k")
}

#[test]
fn icons_store_asset_is_well_formed() {
    let store = VectorStore::load(&store_path()).expect("bundled vector store");
    assert_eq!(store.len(), 1512);
    assert_eq!(store.dim(), 384);
    assert_eq!(store.name(0), "acorn-bold");
}

#[test]
fn icons_tokenizer_and_embeddings_match_python() {
    let Some(model) = model_dir() else { return };
    let index = IconIndex::load(&store_path(), &model).expect("load");
    let fixture = fixture();
    for query in fixture["queries"].as_array().expect("queries") {
        let text = query["query"].as_str().expect("query");
        let expected: Vec<u32> = query["ids"]
            .as_array()
            .expect("ids")
            .iter()
            .map(|v| u32::try_from(v.as_u64().expect("id")).expect("id"))
            .collect();
        assert_eq!(index.token_ids(text), expected, "token ids of {text:?}");
    }
    let mut worst = 0f64;
    for (text, expected) in fixture["embeddings"].as_object().expect("embeddings") {
        let got = index.embed(text).expect("embed");
        let expected = expected.as_array().expect("embedding");
        assert_eq!(got.len(), expected.len());
        let diff =
            got.iter().zip(expected).map(|(a, b)| (f64::from(*a) - b.as_f64().expect("f")).abs()).fold(0.0, f64::max);
        eprintln!("embedding max abs diff {diff:.3e} for {:?}", text.chars().take(40).collect::<String>());
        worst = worst.max(diff);
    }
    eprintln!("worst embedding max abs diff {worst:.3e}");
    assert!(worst < 1e-5, "embeddings differ by {worst}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn icons_search_matches_python() {
    let Some(model) = model_dir() else { return };
    let fixture = fixture();
    let statics = static_dir_for(&fixture);
    let finder = IconFinder::new(store_path(), model);
    let mut checked = 0;
    for query in fixture["queries"].as_array().expect("queries") {
        let text = query["query"].as_str().expect("query");
        for case in query["cases"].as_array().expect("cases") {
            let weight = case["weight"].as_str().unwrap_or("");
            let got = finder.search(text, case_k(case), weight, statics.path()).await;
            let expected = strings(&case["result"]);
            match case["total"].as_u64() {
                Some(total) => {
                    assert_eq!(got.len() as u64, total, "{text:?} {case}");
                    assert_eq!(got[..expected.len()], expected, "{text:?} k={} weight={weight:?}", case["k"]);
                }
                None => assert_eq!(got, expected, "{text:?} k={} weight={weight:?}", case["k"]),
            }
            checked += 1;
        }
    }
    eprintln!("{checked} search cases identical to Python");
    assert_eq!(finder.load_count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn icons_loads_once_and_unloads_when_idle() {
    let Some(model) = model_dir() else { return };
    let statics = tempfile::tempdir().expect("tempdir");
    let finder = IconFinder::with_idle_unload(store_path(), model, Duration::from_millis(1500));
    let searches = (0..4).map(|_| {
        let finder = finder.clone();
        let dir = statics.path().to_path_buf();
        tokio::spawn(async move { finder.search("growth chart", 3, "bold", &dir).await })
    });
    for search in searches {
        let urls = search.await.expect("join");
        assert_eq!(
            urls,
            [
                "/static/icons/bold/chart-bar-horizontal-bold.svg",
                "/static/icons/bold/chart-pie-slice-bold.svg",
                "/static/icons/bold/chart-bar-bold.svg"
            ]
        );
    }
    assert_eq!(finder.load_count(), 1);
    assert!(finder.is_loaded().await);
    // Searches keep it loaded...
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(
            finder.search("coffee", 1, "fill", statics.path()).await,
            ["/static/icons/bold/coffee-bean-bold.svg"]
        );
    }
    assert!(finder.is_loaded().await);
    // ...and idleness drops it; the next search reloads.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!finder.is_loaded().await);
    assert_eq!(finder.search("coffee", 1, "bold", statics.path()).await.len(), 1);
    assert_eq!(finder.load_count(), 2);
    // k == 0 embeds nothing and returns nothing.
    assert!(finder.search("coffee", 0, "bold", statics.path()).await.is_empty());
}

/// Compare complete result lists against a full Python dump (`gen.py`
/// output with untruncated results): `ICONS_REF_JSON=... cargo test
/// --release --test icons -- --ignored icons_full_reference --nocapture`.
#[test]
#[ignore = "needs ICONS_REF_JSON"]
fn icons_full_reference() {
    let Some(model) = model_dir() else { return };
    let path = std::env::var("ICONS_REF_JSON").expect("ICONS_REF_JSON");
    let reference: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json");
    let index = IconIndex::load(&store_path(), &model).expect("load");
    let (mut cases, mut identical, mut first_diverging) = (0, 0, Vec::new());
    for query in reference["queries"].as_array().expect("queries") {
        let text = query["query"].as_str().expect("query");
        for case in query["cases"].as_array().expect("cases") {
            let expected: Vec<String> = strings(&case["result"])
                .iter()
                .map(|u| {
                    icons::base_icon_name(u.rsplit('/').next().unwrap_or_default().trim_end_matches(".svg")).to_owned()
                })
                .collect();
            let got: Vec<String> = index
                .search(text, case_k(case))
                .expect("search")
                .into_iter()
                .map(|(name, _)| icons::base_icon_name(name).to_owned())
                .collect();
            cases += 1;
            if got == expected {
                identical += 1;
            } else {
                let at = got.iter().zip(&expected).position(|(a, b)| a != b).unwrap_or(got.len().min(expected.len()));
                first_diverging.push((text.chars().take(30).collect::<String>(), case["k"].clone(), at));
            }
        }
    }
    eprintln!(
        "{identical}/{cases} complete result lists identical; diverging (query, k, first index): {first_diverging:?}"
    );
}

/// Converter: upstream `icons-vectorstore.json` → `data/icons/icons-vectorstore.bin`.
#[test]
#[ignore = "regenerates the bundled asset from ICONS_VECTORSTORE_JSON"]
fn icons_regenerate_vector_store() {
    let source = std::env::var("ICONS_VECTORSTORE_JSON").expect("ICONS_VECTORSTORE_JSON");
    // serde_json's preserve_order keeps the JSON (= Python dict) order.
    let json: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&source).expect("read")).expect("json");
    let rows = json.into_iter().map(|(key, row)| {
        #[allow(clippy::cast_possible_truncation)] // the values are float32 written as decimals
        let row: Vec<f32> = row.as_array().expect("row").iter().map(|x| x.as_f64().expect("number") as f32).collect();
        (key, row)
    });
    let store = VectorStore::from_rows(rows).expect("rows");
    let bytes = store.to_bytes();
    let back = VectorStore::from_bytes(&bytes).expect("round trip");
    assert_eq!(back.len(), store.len());
    let out = store_path();
    std::fs::create_dir_all(out.parent().expect("parent")).expect("mkdir");
    std::fs::write(&out, &bytes).expect("write");
    eprintln!("wrote {} ({} icons × {} dims, {} bytes)", out.display(), store.len(), store.dim(), bytes.len());
}

fn rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

/// Load time, query latency and RSS around load / unload (Linux):
/// `cargo test --release -p presenton-server --test icons -- --ignored icons_measure --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "measurement"]
async fn icons_measure() {
    let Some(model) = model_dir() else { return };
    let statics = tempfile::tempdir().expect("tempdir");
    let finder = IconFinder::with_idle_unload(store_path(), model, Duration::from_millis(500));
    let before = rss_kib();
    let started = Instant::now();
    finder.search("growth chart", 10, "bold", statics.path()).await;
    let first = started.elapsed();
    let loaded = rss_kib();
    let queries =
        ["coffee", "growth chart", "team collaboration", "renewable energy solar panels wind turbines", "数据分析", ""];
    let started = Instant::now();
    let rounds = 20u32;
    for _ in 0..rounds {
        for q in queries {
            finder.search(q, 10, "bold", statics.path()).await;
        }
    }
    let per_query = started.elapsed() / (rounds * u32::try_from(queries.len()).expect("len"));
    let mut each = Vec::new();
    for q in queries {
        let started = Instant::now();
        for _ in 0..rounds {
            finder.search(q, 10, "bold", statics.path()).await;
        }
        each.push(format!("{q:?}: {:?}", started.elapsed() / rounds));
    }
    eprintln!("per query: {}", each.join(", "));
    let index = IconIndex::load(&store_path(), &model_dir().expect("model")).expect("load");
    let started = Instant::now();
    for _ in 0..rounds {
        index.embed("growth chart").expect("embed");
    }
    let embed = started.elapsed() / rounds;
    for n in [1usize, 2, 4, 8, 16, 32, 64, 126] {
        let text = vec!["growth"; n].join(" ");
        let started = Instant::now();
        for _ in 0..30 {
            index.embed(&text).expect("embed");
        }
        eprintln!("tokens {}: {:?}", n + 2, started.elapsed() / 30);
    }
    let vector = index.embed("growth chart").expect("embed");
    let started = Instant::now();
    for _ in 0..rounds {
        let _ = index.store().search(&vector, 10);
    }
    eprintln!("IconIndex::embed(\"growth chart\") {embed:?}; vector store search {:?}", started.elapsed() / rounds);
    drop(index);
    let long = "The quarterly revenue growth exceeded expectations across all regions. ".repeat(30);
    let started = Instant::now();
    finder.search(&long, 10, "bold", statics.path()).await;
    let long_query = started.elapsed();
    let after_queries = rss_kib();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!finder.is_loaded().await);
    let unloaded = rss_kib();
    eprintln!(
        "first search (load + query) {first:?}; per query {per_query:?}; 128-token query {long_query:?}\n\
         VmRSS before {before} kB, after load {loaded} kB, after queries {after_queries} kB, after unload {unloaded} kB"
    );
}
