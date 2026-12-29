//! Decks and settings while several things happen at once, or fail halfway.
#![allow(clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use axum::response::IntoResponse as _;
use clap::Parser as _;
use kinora_server::auth::principal::Owner;
use kinora_server::chat::history::{Resource, append_turn};
use kinora_server::config::Config;
use kinora_server::presentations::{self as pres, Presentation, Slide};
use kinora_server::state::AppState;
use kinora_server::{build_state, routes};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt as _;

const NOBODY: Owner = Owner(None);

async fn state(root: &Path) -> AppState {
    let dir = root.to_str().expect("path");
    let args = ["kinora", "--disable-auth", &format!("--app-data-dir={dir}/data"), &format!("--temp-dir={dir}/temp")].map(str::to_owned);
    build_state(Config::try_parse_from(args).expect("config")).await.expect("state")
}

async fn call(state: &AppState, method: &str, path: &str, body: Value) -> (u16, Value) {
    let request = Request::builder().method(method).uri(path).header("content-type", "application/json").body(Body::from(body.to_string())).expect("request");
    let response = routes::app(state.clone()).oneshot(request).await.expect("response");
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), 1 << 22).await.expect("body");
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// A deck with the slides `0`, `1`, `2`.
async fn deck(state: &AppState) -> (Presentation, Vec<Slide>) {
    let p = Presentation::new(NOBODY, "x".into(), 3, "English".into());
    let slides: Vec<Slide> = (0..3)
        .map(|i| {
            let mut s = Slide::blank(NOBODY, p.id, "general");
            s.index = i;
            s.speaker_note = Some(i.to_string());
            s
        })
        .collect();
    pres::create(&state.db, &p, &slides).await.expect("deck");
    (p, slides)
}

async fn notes(state: &AppState, p: &Presentation) -> Vec<(i64, String)> {
    pres::slides(&state.db, NOBODY, p.id).await.expect("slides").into_iter().map(|s| (s.index, s.speaker_note.unwrap_or_default())).collect()
}

fn numbered(notes: &[&str]) -> Vec<(i64, String)> {
    (0..).zip(notes).map(|(i, n)| (i, (*n).to_owned())).collect()
}

#[tokio::test]
async fn slides_are_added_and_removed() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (p, slides) = deck(&state).await;
    let (other, _) = deck(&state).await;
    let mut new = Slide::blank(NOBODY, p.id, "general");
    new.index = 1;
    new.speaker_note = Some("new".into());
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    assert_eq!(change.insert(NOBODY, &mut new).await.expect("insert"), 2);
    change.commit().await.expect("commit");
    assert_eq!(notes(&state, &p).await, numbered(&["0", "new", "1", "2"]));
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    assert_eq!(change.remove(NOBODY, &slides[0]).await.expect("remove"), 3);
    change.commit().await.expect("commit");
    assert_eq!(notes(&state, &p).await, numbered(&["new", "1", "2"]));
    assert_eq!(notes(&state, &other).await, numbered(&["0", "1", "2"]));
}

/// Two that both read the deck before either changed it.
#[tokio::test]
async fn indexes_and_counts_follow_the_deck() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (p, slides) = deck(&state).await;
    let mut late = Slide::blank(NOBODY, p.id, "general");
    late.index = 3;
    late.speaker_note = Some("late".into());
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    change.remove(NOBODY, &slides[0]).await.expect("remove");
    // Read at index 2, and at 1 now.
    change.remove(NOBODY, &slides[2]).await.expect("remove");
    change.insert(NOBODY, &mut late).await.expect("insert");
    change.count(p.id).await.expect("count");
    change.commit().await.expect("commit");
    assert_eq!(late.index, 1);
    assert_eq!(notes(&state, &p).await, numbered(&["1", "late"]));
    assert_eq!(pres::get(&state.db, NOBODY, p.id).await.expect("deck").expect("deck").n_slides, 2);
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    assert!(change.remove(NOBODY, &slides[0]).await.is_err(), "it is gone already");
    drop(change);
    assert_eq!(notes(&state, &p).await, numbered(&["1", "late"]));
}

/// A request that is given up while it begins to write must not keep the database locked.
#[tokio::test(flavor = "multi_thread")]
async fn given_up_while_beginning() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    for i in 0..400 {
        let _ = tokio::time::timeout(Duration::from_micros(i), kinora_server::db::begin_write(&state.db)).await;
    }
    for _ in 0..20 {
        kinora_server::db::begin_write(&state.db).await.expect("begin").commit().await.expect("commit");
    }
}

#[tokio::test]
async fn a_failure_halfway_changes_nothing() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (p, slides) = deck(&state).await;
    sqlx::query("CREATE TRIGGER full BEFORE INSERT ON slides BEGIN SELECT RAISE(ABORT, 'disk full'); END").execute(&state.db).await.expect("trigger");
    let edit = json!({"presentation_id": p.id.to_string(), "slides": [{"index": 0, "content": {"title": "new"}}], "export_as": "pptx"});
    assert_eq!(call(&state, "POST", "/api/v1/ppt/presentation/edit", edit).await.0, 500);
    assert_eq!(notes(&state, &p).await, numbered(&["0", "1", "2"]));
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    change.clear(NOBODY, p.id).await.expect("clear");
    assert!(change.add(&slides).await.is_err());
    drop(change);
    let mut change = pres::Change::begin(&state.db).await.expect("begin");
    assert!(change.insert(NOBODY, &mut slides[0].clone()).await.is_err());
    drop(change);
    assert_eq!(notes(&state, &p).await, numbered(&["0", "1", "2"]));
}

/// A model that says when it was asked, and answers `answer` when it may.
async fn model(state: &AppState, answer: &'static str) -> (Arc<Notify>, Arc<Notify>) {
    let (asked, may) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (tell, wait) = (Arc::clone(&asked), Arc::clone(&may));
    let app = axum::Router::new().fallback(move |axum::Json(request): axum::Json<Value>| {
        let (tell, wait) = (Arc::clone(&tell), Arc::clone(&wait));
        async move {
            tell.notify_one();
            wait.notified().await;
            let answer = json!({"role": "assistant", "content": answer});
            if request["stream"] != true {
                let choice = json!({"index": 0, "finish_reason": "stop", "message": answer});
                let usage = json!({"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2});
                return axum::Json(json!({"id": "x", "object": "chat.completion", "created": 1, "model": "m", "choices": [choice], "usage": usage})).into_response();
            }
            let choices = [json!({"index": 0, "delta": answer, "finish_reason": null}), json!({"index": 0, "delta": {}, "finish_reason": "stop"})];
            let events = choices.map(|c| format!("data: {}\n\n", json!({"id": "x", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": [c]})));
            ([("content-type", "text/event-stream")], events.concat() + "data: [DONE]\n\n").into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let url = format!("http://{}/v1", listener.local_addr().expect("address"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    let settings = json!({"LLM": "custom", "CUSTOM_LLM_URL": url, "CUSTOM_LLM_API_KEY": "k", "CUSTOM_MODEL": "m"});
    assert_eq!(call(state, "PUT", "/api/v1/admin/provider-settings", settings).await.0, 200);
    (asked, may)
}

#[tokio::test]
async fn what_the_user_writes_while_the_model_works_stays() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (_, slides) = deck(&state).await;
    pres::change_slide(&state.db, slides[1].id, |s| s.html_content = Some("<p>old</p>".into())).await.expect("slide");
    let (asked, may) = model(&state, "<section>by the model</section>").await;
    let (id, worker) = (slides[1].id.to_string(), state.clone());
    let edit = tokio::spawn(async move { call(&worker, "POST", "/api/v1/ppt/slide/edit-html", json!({"id": id, "prompt": "change"})).await });
    asked.notified().await;
    let mut mine = slides[1].model();
    mine["speaker_note"] = json!("typed meanwhile");
    mine["html_content"] = json!("<p>old</p>");
    assert_eq!(call(&state, "PATCH", "/api/v1/ppt/presentation/slide_update", json!({"slide": mine})).await.0, 200);
    may.notify_one();
    let (status, slide) = edit.await.expect("edit");
    assert_eq!(status, 200, "{slide}");
    assert!(slide["html_content"].as_str().is_some_and(|h| h.contains("by the model")), "{slide}");
    assert_eq!(slide["speaker_note"], "typed meanwhile");
    assert_ne!(slide["id"], slides[1].id.to_string());
}

#[tokio::test]
async fn what_the_user_moves_while_the_model_works_stays() {
    const ANSWER: &str = r#"{"index": 0, "title": "by the model", "__speaker_note__": "A note that is long enough for the limit of one hundred characters, which every note of a slide has to reach here."}"#;
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (p, slides) = deck(&state).await;
    let schema = json!({"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]});
    let layout = json!({"name": "general", "ordered": false, "slides": [{"id": "one", "name": "One", "description": "one", "json_schema": schema}]});
    pres::change(&state.db, p.id, |p| p.layout = layout).await.expect("layout");
    let ui = |x: i64| json!({"components": [{"id": "a", "position": {"x": x, "y": 0}, "elements": []}]});
    pres::change_slide(&state.db, slides[1].id, |s| {
        s.layout = "one".into();
        s.content = json!({"title": "old"});
        s.ui = ui(1);
    })
    .await
    .expect("slide");
    let (asked, may) = model(&state, ANSWER).await;
    let (id, worker) = (slides[1].id.to_string(), state.clone());
    let mut edit = tokio::spawn(async move { call(&worker, "POST", "/api/v1/ppt/slide/edit", json!({"id": id, "prompt": "change"})).await });
    asked.notified().await;
    pres::change_slide(&state.db, slides[1].id, |s| s.ui = ui(500)).await.expect("move");
    may.notify_one();
    let (status, slide) = loop {
        tokio::select! {
            done = &mut edit => break done.expect("edit"),
            () = asked.notified() => may.notify_one(),
        }
    };
    assert_eq!(status, 200, "{slide}");
    assert_eq!((&slide["content"]["title"], &slide["ui"]), (&json!("by the model"), &ui(500)));
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_saved_at_once() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let keys = ["PEXELS_API_KEY", "PIXABAY_API_KEY", "TAVILY_API_KEY", "EXA_API_KEY", "SERPER_API_KEY", "OPENAI_API_KEY"];
    for round in 0..8 {
        let requests = keys.map(|key| {
            let state = state.clone();
            tokio::spawn(async move { (key, call(&state, "PUT", "/api/v1/admin/provider-settings", json!({key: round.to_string()})).await.0) })
        });
        let answers = futures::future::join_all(requests).await;
        let saved = kinora_server::provider_settings::raw(&state.db).await.expect("settings");
        let mut done = 0;
        for answer in answers {
            let (key, status) = answer.expect("save");
            assert!(matches!(status, 200 | 409), "{key}: {status}");
            if status == 200 {
                done += 1;
                assert_eq!(saved.get(key), Some(&json!(round.to_string())), "{key}: answered as saved");
            }
        }
        assert!(done > 0, "one is always the first");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_of_a_chat_at_once() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path()).await;
    let (p, _) = deck(&state).await;
    let chat = uuid::Uuid::new_v4();
    let turns = (0..24).map(|i| {
        let state = state.clone();
        tokio::spawn(async move { append_turn(&state.db, NOBODY, &Resource::Presentation(p.id), chat, &format!("question {i}"), "answer", &[]).await })
    });
    for turn in futures::future::join_all(turns).await {
        turn.expect("task").expect("saved");
    }
    let positions: Vec<i64> = sqlx::query_scalar("SELECT position FROM chat_history_messages ORDER BY position").fetch_all(&state.db).await.expect("rows");
    assert_eq!(positions, (1..=48).collect::<Vec<_>>());
}
