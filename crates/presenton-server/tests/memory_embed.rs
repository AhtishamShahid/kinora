//! mem0's fastembed embedder against reference vectors from
//! `tools/memory/embed_fixtures.py` (cosine distance ≤ 1e-5). Needs
//! `PRESENTON_TEST_MEM0_EMBED_FIXTURE` (the generated file) and
//! `PRESENTON_TEST_FASTEMBED_CACHE` (the cache it was generated from);
//! skipped when unset.

use std::io::Read;
use std::path::Path;

use presenton_server::memory::embedder::TextEmbedder;

#[test]
fn embeddings_match_fastembed() {
    let (Ok(fixture), Ok(cache)) =
        (std::env::var("PRESENTON_TEST_MEM0_EMBED_FIXTURE"), std::env::var("PRESENTON_TEST_FASTEMBED_CACHE"))
    else {
        eprintln!("PRESENTON_TEST_MEM0_EMBED_FIXTURE / PRESENTON_TEST_FASTEMBED_CACHE unset; skipping");
        return;
    };
    let mut s = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(&fixture).expect("fixture")).read_to_string(&mut s).expect("gzip");
    let mut embedder: Option<(String, TextEmbedder)> = None;
    let mut worst = 0.0f64;
    let mut count = 0;
    for line in s.lines() {
        let case: serde_json::Value = serde_json::from_str(line).expect("json");
        let model = case["model"].as_str().expect("model");
        if embedder.as_ref().is_none_or(|(m, _)| m != model) {
            embedder = Some((model.to_owned(), TextEmbedder::load(Path::new(&cache), model).expect("load")));
        }
        let (_, e) = embedder.as_ref().expect("embedder");
        let got = e.embed(case["text"].as_str().expect("text")).expect("embed");
        let want: Vec<f64> = case["embedding"].as_array().expect("embedding").iter().map(|v| v.as_f64().expect("f64")).collect();
        assert_eq!(got.len(), want.len());
        let dot: f64 = got.iter().zip(&want).map(|(a, b)| f64::from(*a) * b).sum();
        let na: f64 = got.iter().map(|a| f64::from(*a).powi(2)).sum::<f64>().sqrt();
        let nb: f64 = want.iter().map(|b| b * b).sum::<f64>().sqrt();
        let distance = 1.0 - dot / (na * nb);
        worst = worst.max(distance);
        assert!(distance <= 1e-5, "cosine distance {distance} for {:?}", case["text"].as_str().map(|t| t.chars().take(60).collect::<String>()));
        count += 1;
    }
    eprintln!("{count} embeddings, worst cosine distance {worst:e}");
}
