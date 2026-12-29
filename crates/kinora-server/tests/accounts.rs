//! The administrator at start: from the environment, from an installation without accounts, and recovered.
#![allow(clippy::expect_used)]

use std::path::Path;

use axum::body::Body;
use axum::http::Request;
use clap::Parser as _;
use kinora_server::app_data::readable_asset;
use kinora_server::auth::principal::Owner;
use kinora_server::chat::history::{self, Resource};
use kinora_server::config::Config;
use kinora_server::presentations::{self as pres, Presentation, Slide};
use kinora_server::state::AppState;
use kinora_server::{routes, start, users};
use serde_json::{Value, json};
use tower::ServiceExt as _;

async fn started(root: &Path, env: &[(&str, &str)]) -> anyhow::Result<AppState> {
    let dir = root.to_str().expect("path");
    let args = ["kinora".to_owned(), format!("--app-data-dir={dir}/data"), format!("--temp-dir={dir}/temp")];
    let config = Config::try_parse_from(args).expect("config");
    start(config, |name| env.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())).await
}

async fn failure(root: &Path, env: &[(&str, &str)]) -> String {
    started(root, env).await.err().map(|e| format!("{e:#}")).unwrap_or_default()
}

async fn login(state: &AppState, username: &str, password: &str) -> u16 {
    let body = json!({"username": username, "password": password}).to_string();
    let request = Request::post("/api/v1/auth/login").header("content-type", "application/json").body(Body::from(body)).expect("request");
    routes::app(state.clone()).oneshot(request).await.expect("response").status().as_u16()
}

fn saved(root: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(root.join("data/userConfig.json")).expect("settings")).expect("JSON")
}

#[tokio::test]
async fn made_from_the_environment() {
    let root = tempfile::tempdir().expect("directory");
    assert!(failure(root.path(), &[("AUTH_USERNAME", "ab"), ("AUTH_PASSWORD", "first-password")]).await.contains("AUTH_USERNAME"));
    assert!(failure(root.path(), &[("AUTH_USERNAME", "admin"), ("AUTH_PASSWORD", "short")]).await.contains("8 characters"));
    let state = started(root.path(), &[("AUTH_USERNAME", "admin")]).await.expect("start");
    assert_eq!(login(&state, "admin", "first-password").await, 428, "no password, no account");
    let state = started(root.path(), &[("AUTH_USERNAME", " admin "), ("AUTH_PASSWORD", "first-password")]).await.expect("start");
    assert_eq!(login(&state, "admin", "first-password").await, 200);
    // Later the account counts, not the environment.
    let state = started(root.path(), &[("AUTH_USERNAME", "other"), ("AUTH_PASSWORD", "other-password")]).await.expect("start");
    assert_eq!(login(&state, "other", "other-password").await, 401);
    assert_eq!(login(&state, "admin", "first-password").await, 200);
    assert_eq!(users::count(&state.db).await.expect("count"), 1);
}

#[tokio::test]
async fn recovered() {
    let root = tempfile::tempdir().expect("directory");
    let state = started(root.path(), &[("AUTH_USERNAME", "admin"), ("AUTH_PASSWORD", "lost-password")]).await.expect("start");
    let admin = users::by_username(&state.db, "admin").await.expect("user").expect("user");
    let someone = users::NewUser { username: "someone", hashed_password: "x", is_superuser: false, admin_slot: None };
    users::create(&state.db, someone).await.expect("user").expect("user");
    sqlx::query("INSERT INTO api_keys (id, secret_hash, user_id, created_by_id, label, created_at, expires_at) VALUES ('k', 'x', ?, ?, '', '2026-01-01', '2030-01-01')")
        .bind(admin.id.simple().to_string())
        .bind(admin.id.simple().to_string())
        .execute(&state.db)
        .await
        .expect("key");
    let secret = saved(root.path())["AUTH_SECRET_KEY"].clone();
    for name in ["RESET_AUTH", "AUTH_OVERRIDE_FROM_ENV"] {
        assert!(failure(root.path(), &[(name, "true")]).await.contains("require AUTH_PASSWORD"));
    }
    assert!(failure(root.path(), &[("RESET_AUTH", "1"), ("AUTH_USERNAME", "someone"), ("AUTH_PASSWORD", "new-password")]).await.contains("another account"));
    assert_eq!(login(&state, "admin", "lost-password").await, 200, "what fails changes nothing");

    let state = started(root.path(), &[("RESET_AUTH", "true"), ("AUTH_USERNAME", "chief"), ("AUTH_PASSWORD", "new-password")]).await.expect("start");
    assert_eq!(login(&state, "admin", "lost-password").await, 401);
    assert_eq!(login(&state, "chief", "new-password").await, 200);
    let chief = users::get(&state.db, admin.id).await.expect("user").expect("the same account");
    assert_eq!((chief.username.as_str(), chief.auth_version, chief.is_superuser), ("chief", admin.auth_version + 1, true));
    let keys: i64 = sqlx::query_scalar("SELECT count(*) FROM api_keys").fetch_one(&state.db).await.expect("count");
    assert_eq!(keys, 0);
    assert_eq!(saved(root.path())["AUTH_USERNAME"], "chief");
    assert_ne!(saved(root.path())["AUTH_SECRET_KEY"], secret);
    // Without a name, only the password.
    let state = started(root.path(), &[("AUTH_OVERRIDE_FROM_ENV", "true"), ("AUTH_PASSWORD", "third-password")]).await.expect("start");
    assert_eq!(login(&state, "chief", "third-password").await, 200);
}

/// The login of the time before accounts keeps working, and its decks and pictures belong to it.
#[tokio::test]
async fn an_installation_without_accounts() {
    let root = tempfile::tempdir().expect("directory");
    let state = started(root.path(), &[]).await.expect("start");
    let nobody = Owner(None);
    let p = Presentation::new(nobody, "x".into(), 1, "English".into());
    pres::create(&state.db, &p, &[Slide::blank(nobody, p.id, "general")]).await.expect("deck");
    std::fs::write(root.path().join("data/images/old.png"), "picture").expect("picture");
    // "old-pass" with 1000 rounds, as `api/v1/auth/config.py` made it.
    let hash = "pbkdf2_sha256$1000$MDEyMzQ1Njc4OWFiY2RlZg$yVfq-OvnJ3OWazkYW_oJTPWhA6CduswT5O8RZ6LJQ1I";
    std::fs::write(root.path().join("data/userConfig.json"), json!({"AUTH_USERNAME": "old", "AUTH_PASSWORD_HASH": hash, "AUTH_SECRET_KEY": "s"}).to_string())
        .expect("settings");
    let state = started(root.path(), &[("AUTH_USERNAME", "ignored"), ("AUTH_PASSWORD", "ignored-password")]).await.expect("start");
    assert_eq!(login(&state, "old", "old-pass").await, 200);
    assert_eq!(saved(root.path())["AUTH_SECRET_KEY"], "s");
    let admin = users::by_username(&state.db, "old").await.expect("user").expect("user");
    let other = users::NewUser { username: "someone", hashed_password: "x", is_superuser: false, admin_slot: None };
    let other = users::create(&state.db, other).await.expect("user").expect("user");
    for (user, sees) in [(admin.id, true), (other.id, false)] {
        let owner = Owner(Some(user));
        assert_eq!(pres::get(&state.db, owner, p.id).await.expect("deck").is_some(), sees);
        assert_eq!(pres::slides(&state.db, owner, p.id).await.expect("slides").len(), usize::from(sees));
        assert_eq!(readable_asset(&state.config, owner, "/app_data/images/old.png").is_some(), sees, "in exports");
    }
    let shared: i64 = sqlx::query_scalar("SELECT count(*) FROM template_v2 WHERE is_default AND owner_id IS NOT NULL").fetch_one(&state.db).await.expect("count");
    assert_eq!(shared, 0);
}

/// The memory store knows no owners. Needs memory in the environment, as in `tools/memory/env.sh`.
#[tokio::test(flavor = "multi_thread")]
async fn chats_kept_in_memory_are_the_owners() {
    if std::env::var("MEM0_ENABLED").as_deref() != Ok("true") {
        eprintln!("MEM0_ENABLED is not true; skipping");
        return;
    }
    let root = tempfile::tempdir().expect("directory");
    let state = started(root.path(), &[("AUTH_USERNAME", "admin"), ("AUTH_PASSWORD", "first-password")]).await.expect("start");
    let admin = users::by_username(&state.db, "admin").await.expect("user").expect("user");
    let other = users::NewUser { username: "someone", hashed_password: "x", is_superuser: false, admin_slot: None };
    let other = users::create(&state.db, other).await.expect("user").expect("user");
    let p = Presentation::new(Owner(Some(admin.id)), "x".into(), 1, "English".into());
    pres::create(&state.db, &p, &[]).await.expect("deck");
    let chat = uuid::Uuid::new_v4();
    kinora_server::chat::mem0::chat_store_turn(p.id, chat, "my secret plan", "noted").await;
    let read = async |user| history::load_history(&state.db, Owner(Some(user)), &Resource::Presentation(p.id), chat).await.expect("history").len();
    assert_eq!(read(other.id).await, 0);
    assert_eq!(read(admin.id).await, 2);
}
