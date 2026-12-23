//! mem0 BM25 text processing against upstream (spaCy en_core_web_sm +
//! fastembed Bm25), fixtures from `tools/memory/lemma_fixtures.py`.
//! Needs the spaCy pipeline directory: `PRESENTON_TEST_SPACY_DIR`
//! (skipped when unset). `PRESENTON_TEST_LEMMA_FIXTURE` overrides the
//! fixture (e.g. a `--debug` one with per-token annotations).

use std::io::Read;
use std::path::PathBuf;

use presenton_server::memory::spacy::Pipeline;

fn fixture() -> Vec<serde_json::Value> {
    let path = std::env::var("PRESENTON_TEST_LEMMA_FIXTURE").map_or_else(
        |_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/memory/lemma.jsonl.gz"),
        PathBuf::from,
    );
    let mut s = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(&path).expect("fixture")).read_to_string(&mut s).expect("gzip");
    s.lines().map(|l| serde_json::from_str(l).expect("json")).collect()
}

#[test]
fn lemmatize_for_bm25_matches_spacy() {
    let Ok(dir) = std::env::var("PRESENTON_TEST_SPACY_DIR") else {
        eprintln!("PRESENTON_TEST_SPACY_DIR unset; skipping");
        return;
    };
    let nlp = Pipeline::load(std::path::Path::new(&dir)).expect("load pipeline");
    let mut failures = 0;
    let cases = fixture();
    for case in &cases {
        let text = case["text"].as_str().expect("text");
        if let Some(tokens) = case.get("tokens").and_then(|t| t.as_array()) {
            let got = nlp.annotate(&text.to_lowercase());
            let got: Vec<_> = got.iter().map(|t| (t.text.clone(), t.tag.clone(), t.lemma.clone().unwrap_or_default())).collect();
            let want: Vec<_> = tokens
                .iter()
                .map(|t| (t[0].as_str().expect("text").to_owned(), t[1].as_str().expect("tag").to_owned(), t[4].as_str().expect("lemma").to_owned()))
                .collect();
            if got != want {
                let first = got.iter().zip(&want).position(|(a, b)| a != b).unwrap_or(got.len().min(want.len()));
                eprintln!(
                    "annotation differs for {:?} at token {first}: got {:?} want {:?} (lens {} {})",
                    text.chars().take(60).collect::<String>(),
                    got.get(first),
                    want.get(first),
                    got.len(),
                    want.len()
                );
            }
        }
        let got = nlp.lemmatize_for_bm25(text);
        if got != case["lemmatized"].as_str().expect("lemmatized") {
            failures += 1;
            eprintln!("lemmatized differs for {:?}", text.chars().take(80).collect::<String>());
        }
    }
    assert_eq!(failures, 0, "{failures} of {} texts differ", cases.len());
}

/// fastembed `Bm25.embed` of the lemmatised texts (stopwords of the test
/// cache, `tools/memory/make-test-cache.sh`).
#[test]
fn bm25_matches_fastembed() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/memory/bm25-english.txt"),
        dir.path().join("english.txt"),
    )
    .expect("stopwords");
    let bm25 = presenton_server::memory::bm25::Bm25::load(dir.path()).expect("bm25");
    let cases = fixture();
    let mut checked = 0;
    for case in &cases {
        let text = case["text"].as_str().expect("text");
        let lemmatized = case["lemmatized"].as_str().expect("lemmatized");
        let got = bm25.embed(if lemmatized.is_empty() { text } else { lemmatized });
        let mut want: Vec<(u32, f64)> = case["bm25"]
            .as_array()
            .expect("bm25")
            .iter()
            .map(|e| (u32::try_from(e[0].as_u64().expect("index")).expect("u32"), e[1].as_f64().expect("value")))
            .collect();
        want.sort_by_key(|e| e.0);
        assert_eq!(got.len(), want.len(), "term count for {:?}", text.chars().take(60).collect::<String>());
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g.0, w.0);
            assert!((g.1 - w.1).abs() <= 1e-12, "weight {} vs {}", g.1, w.1);
        }
        checked += 1;
    }
    assert!(checked > 50);
}
