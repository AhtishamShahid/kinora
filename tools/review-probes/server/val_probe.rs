//! Validation probes (findings 40, 38).
#![allow(clippy::expect_used)]
use kinora_server::auth::principal::Owner;
use kinora_server::chat::history::{self, Resource};
use kinora_server::presentations as pres;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn append_turn_under_contention() {
    let dir = tempfile::tempdir().expect("dir");
    let db = kinora_server::db::connect(&format!("sqlite://{}/a.db", dir.path().display())).await.expect("db");
    let p = pres::Presentation::new(Owner(None), "x".into(), 1, "en".into());
    pres::insert(&db, &p).await.expect("insert");
    let mut busy = 0;
    let mut hs = Vec::new();
    for _ in 0..8 {
        let (db, id) = (db.clone(), p.id);
        hs.push(tokio::spawn(async move {
            let mut errs = Vec::new();
            for _ in 0..25 {
                let t = std::time::Instant::now();
                if let Err(e) = history::append_turn(&db, Owner(None), &Resource::Presentation(id), uuid::Uuid::new_v4(), "q", "a", &[]).await {
                    errs.push((e.to_string(), t.elapsed().as_millis()));
                }
            }
            errs
        }));
    }
    let mut sample = None;
    for h in hs {
        let e = h.await.expect("join");
        busy += e.len();
        sample = sample.or(e.into_iter().next());
    }
    println!("PROBE40 parallel 8x25 appends: failed={busy} first={sample:?}");
    // One other writer (a slide save) against a chat turn.
    let (db2, mut p2) = (db.clone(), p.clone());
    let w = tokio::spawn(async move { for _ in 0..100 { let _ = pres::save(&db2, &mut p2).await; } });
    let mut failed = 0;
    for _ in 0..50 {
        if history::append_turn(&db, Owner(None), &Resource::Presentation(p.id), uuid::Uuid::new_v4(), "q", "a", &[]).await.is_err() { failed += 1; }
    }
    w.await.expect("join");
    println!("PROBE40 50 turns beside one other writer: failed={failed}");
}
