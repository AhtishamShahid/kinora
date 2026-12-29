//! The web UI's files, and the parts of its own API that no contract scenario covers.
#![allow(clippy::expect_used)]

use std::path::Path;

use axum::body::Body;
use axum::http::{Request, Response};
use clap::Parser as _;
use kinora_server::auth::principal::Owner;
use kinora_server::config::Config;
use kinora_server::export::native::NativeResources;
use kinora_server::state::AppState;
use kinora_server::{build_state, routes};
use tower::ServiceExt as _;

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, text).expect("file");
    }
}

async fn state(root: &Path, disable_auth: bool) -> AppState {
    write(
        root,
        &[
            ("ui/index.html", "<p>page</p>"),
            ("ui/assets/app-1.js", "script"),
            ("ui/assets/app-1.js.br", "brotli"),
            ("public/logo.svg", "<svg/>"),
            ("public/vendor/fonts/a.ttf", "font"),
            ("static/icons/bold/a.svg", "<svg><path fill=\"#000000\"/></svg>"),
            ("secret.txt", "secret"),
        ],
    );
    let dir = |name: &str| root.join(name).to_str().expect("path").to_owned();
    let args = [
        "kinora".to_owned(),
        format!("--app-data-dir={}", dir("data")),
        format!("--temp-dir={}", dir("temp")),
        format!("--static-dir={}", dir("static")),
        format!("--public-dir={}", dir("public")),
        format!("--ui-dir={}", dir("ui")),
    ];
    let args = args.into_iter().chain(disable_auth.then(|| "--disable-auth".to_owned()));
    build_state(Config::try_parse_from(args).expect("config")).await.expect("state")
}

async fn get(state: &AppState, path: &str, headers: &[(&str, &str)]) -> (u16, String, Response<()>) {
    let mut request = Request::get(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = routes::app(state.clone()).oneshot(request.body(Body::empty()).expect("request")).await.expect("response");
    let (parts, body) = response.into_parts();
    let body = axum::body::to_bytes(body, 1 << 20).await.expect("body");
    (parts.status.as_u16(), String::from_utf8_lossy(&body).into_owned(), Response::from_parts(parts, ()))
}

fn header<'a>(response: &'a Response<()>, name: &str) -> &'a str {
    response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
}

#[tokio::test]
async fn pages_and_files() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path(), false).await;
    for path in ["/", "/dashboard", "/presentation?id=1&stream=true", "/settings/"] {
        let (status, body, response) = get(&state, path, &[]).await;
        assert_eq!((status, body.as_str()), (200, "<p>page</p>"), "{path}");
        assert_eq!(header(&response, "cache-control"), "no-cache");
        assert_eq!(header(&response, "content-type"), "text/html");
    }
    let (status, body, _) = get(&state, "/no-such-page", &[("if-modified-since", "Fri, 01 Jan 2100 00:00:00 GMT")]).await;
    assert_eq!((status, body.as_str()), (404, "<p>page</p>"));

    let (status, body, response) = get(&state, "/assets/app-1.js", &[("accept-encoding", "gzip, br")]).await;
    assert_eq!((status, body.as_str(), header(&response, "content-encoding")), (200, "brotli", "br"));
    assert_eq!(header(&response, "content-type"), "application/javascript");
    assert!(header(&response, "cache-control").contains("immutable"));
    let (_, body, response) = get(&state, "/assets/app-1.js", &[]).await;
    assert_eq!((body.as_str(), header(&response, "content-encoding")), ("script", ""));

    assert_eq!(get(&state, "/logo.svg", &[]).await.0, 200);
    let (status, _, response) = get(&state, "/vendor/fonts/a.ttf", &[("origin", "null")]).await;
    assert_eq!((status, header(&response, "access-control-allow-origin")), (200, "*"));
    for path in ["/none.js", "/assets/none.js", "/../secret.txt", "/%2e%2e/secret.txt", "/assets/..%2f..%2fsecret.txt", "/api/none"] {
        let (status, body, _) = get(&state, path, &[]).await;
        assert_eq!((status, body.as_str()), (404, ""), "{path}");
    }
}

#[tokio::test]
async fn the_environment_says_whether_there_is_a_login() {
    for (value, expected) in [(true, "\"DISABLE_AUTH\":\"true\""), (false, "\"DISABLE_AUTH\":\"false\"")] {
        let root = tempfile::tempdir().expect("directory");
        let state = state(root.path(), value).await;
        let (status, script, response) = get(&state, "/ui-env.js", &[]).await;
        assert!(status == 200 && script.contains(expected), "{script}");
        assert_eq!(header(&response, "cache-control"), "no-store");
    }
}

#[tokio::test]
async fn the_ui_api_takes_no_api_keys() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path(), false).await;
    let key = [("authorization", "Bearer sk-kinora-abc")];
    for path in ["/api/user-config", "/api/runtime-config", "/api/has-required-key"] {
        let (status, body, _) = get(&state, path, &key).await;
        assert_eq!(status, 403, "{path}");
        assert_eq!(body, "{\"detail\":\"API keys are only accepted by the Kinora API\"}");
    }
    assert_eq!(get(&state, "/api/update-svg?url=/static/icons/bold/a.svg", &key).await.0, 200);
}

/// In the editor and in exported decks.
#[tokio::test]
async fn icons_take_the_theme_colour() {
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path(), false).await;
    let url = "/api/update-svg?url=%2Fstatic%2Ficons%2Fbold%2Fa.svg&color=%23ff0000";
    let expected = "<svg color=\"#ff0000\" fill=\"#ff0000\"><path fill=\"#ff0000\"/></svg>";
    let (status, body, response) = get(&state, url, &[]).await;
    assert_eq!((status, body.as_str()), (200, expected));
    assert_eq!(header(&response, "content-type"), "image/svg+xml; charset=utf-8");
    assert_eq!(get(&state, "/api/update-svg", &[]).await.1, "{\"error\":\"url is required\"}");

    let resources = NativeResources::new(&state, Owner(None));
    let exported = tokio::task::spawn_blocking(move || resources.get(url)).await.expect("task").expect("icon");
    assert_eq!(String::from_utf8_lossy(&exported), expected);
}

/// The address of an icon as the bundled templates give it.
const ICON: &str = "https://presenton-public-eu.s3.eu-central-1.amazonaws.com/users/1/images/Freeform_11-94f6da36e5b5.svg";

#[tokio::test]
async fn icons_of_the_templates_are_ours() {
    let dir = tempfile::tempdir().expect("directory");
    let slide = format!(r#"{{"components":[{{"data":"{ICON}"}}]}}"#);
    let template = serde_json::json!({ "id": "one", "layouts": [{ "id": "a", "description": "A slide", "components": [{
        "id": "icon", "description": "An icon", "position": { "x": 0, "y": 0 }, "elements": [{
            "type": "image", "position": { "x": 0, "y": 0 }, "size": { "width": 24, "height": 24 }, "data": ICON, "is_icon": true, "decorative": false, "name": "icon"
        }]
    }] }] })
    .to_string();
    write(dir.path(), &[("templates/one/template.json", &template)]);
    let arg = |name: &str, value: &str| format!("--{name}={}", dir.path().join(value).display());
    let args = || ["kinora".to_owned(), arg("app-data-dir", "data"), arg("templates-dir", "templates"), "--disable-auth".to_owned()];
    let open = || async { build_state(Config::try_parse_from(args()).expect("config")).await.expect("state") };

    // A deck from before, and a server that starts with it.
    let before = open().await;
    sqlx::query("INSERT INTO slides (id, presentation, layout_group, layout, \"index\", content, ui) VALUES ('a', NULL, 'c', 'd', 0, '{}', ?)")
        .bind(&slide)
        .execute(&before.db)
        .await
        .expect("slide");
    sqlx::query("DELETE FROM keyvaluesqlmodel").execute(&before.db).await.expect("import record");
    before.db.close().await;
    let state = open().await;
    let ui: String = sqlx::query_scalar("SELECT ui FROM slides").fetch_one(&state.db).await.expect("slide");
    assert_eq!(ui, r#"{"components":[{"data":"/static/icons/template/Freeform_11-94f6da36e5b5.svg"}]}"#);
    let stored: String = sqlx::query_scalar("SELECT layouts FROM template_v2").fetch_one(&state.db).await.expect("template");
    assert!(stored.contains("/static/icons/template/") && !stored.contains("amazonaws"), "{stored}");

    let (status, svg, _) = get(&state, "/static/icons/template/Freeform_11-94f6da36e5b5.svg", &[]).await;
    assert!(status == 200 && svg.contains("<svg"), "{status} {svg}");
    for source in ["/static/icons/template/Freeform_11-94f6da36e5b5.svg", ICON] {
        let (status, svg, _) = get(&state, &format!("/api/update-svg?url={source}&stroke=%23ff0000"), &[]).await;
        assert!(status == 200 && svg.contains("#ff0000"), "{status} {svg}");
    }
}

#[tokio::test]
async fn presentons_cloud_is_no_provider() {
    let dir = tempfile::tempdir().expect("directory");
    write(dir.path(), &[("data/userConfig.json", r#"{"LLM": "presenton", "OPENAI_API_KEY": "kept"}"#)]);
    let state = state(dir.path(), true).await;
    let (status, body, _) = get(&state, "/api/user-config", &[]).await;
    let config: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!((status, &config["LLM"], &config["OPENAI_API_KEY"]), (200, &serde_json::Value::Null, &"kept".into()));
    let (_, body, _) = get(&state, "/api/runtime-config", &[]).await;
    assert!(body.contains(r#""configured":false"#), "{body}");
}

async fn post(state: &AppState, path: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> (u16, String) {
    let mut request = Request::post(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = routes::app(state.clone()).oneshot(request.body(body.into()).expect("request")).await.expect("response");
    let status = response.status().as_u16();
    (status, String::from_utf8_lossy(&axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("body")).into_owned())
}

/// A body that must not be read.
fn unread() -> Body {
    Body::from_stream(futures::stream::poll_fn(|_| -> std::task::Poll<Option<Result<Vec<u8>, std::io::Error>>> { panic!("the body was read") }))
}

#[tokio::test]
async fn bodies_are_limited() {
    const JSON: (&str, &str) = ("content-type", "application/json");
    let root = tempfile::tempdir().expect("directory");
    let state = state(root.path(), false).await;
    let long = |n: usize| format!("{{\"username\":\"{}\"}}", "a".repeat(n));
    for path in ["/api/v1/auth/login", "/api/v1/auth/setup"] {
        assert_eq!(post(&state, path, &[JSON], long(20_000)).await.0, 413, "{path}");
        assert_eq!(post(&state, path, &[JSON], long(10_000)).await.0, 422, "{path}");
        assert_eq!(post(&state, path, &[], long(10)).await.0, 422, "{path}");
    }
    // No account needed to try: refused by the headers alone.
    for path in ["/api/user-config", "/api/upload-image", "/api/export-presentation", "/api/read-file"] {
        assert_eq!(post(&state, path, &[JSON], unread()).await, (401, r#"{"detail":"Unauthorized"}"#.to_owned()), "{path}");
    }
    assert_eq!(post(&state, "/api/v1/ppt/files/upload", &[], unread()).await.0, 428);

    let root = tempfile::tempdir().expect("directory");
    let state = self::state(root.path(), true).await;
    let create = "/api/v1/ppt/presentation/create";
    assert_eq!(post(&state, create, &[JSON], long(17 << 20)).await, (413, r#"{"detail":"Request body too large"}"#.to_owned()));
    assert_eq!(post(&state, create, &[JSON], long(15 << 20)).await.0, 422);
    assert_eq!(post(&state, "/api/user-config", &[JSON], long(2 << 20)).await.0, 413);
}

#[tokio::test]
async fn other_web_sites_are_refused() {
    const HERE: (&str, &str) = ("host", "localhost:5050");
    let root = tempfile::tempdir().expect("directory");
    let open = state(root.path(), true).await;
    let (status, body, _) = get(&open, "/api/user-config", &[("host", "rebound.example:5050")]).await;
    assert_eq!(status, 403);
    assert!(body.contains("KINORA_ALLOWED_HOSTS"), "{body}");
    assert_eq!(get(&open, "/mcp", &[("host", "rebound.example")]).await.0, 403);
    assert_eq!(get(&open, "/api/user-config", &[HERE]).await.0, 200);
    let root = tempfile::tempdir().expect("directory");
    let login = state(root.path(), false).await;
    // With login the name does not matter: cookies belong to the right one.
    assert_eq!(get(&login, "/api/v1/auth/status", &[("host", "kinora.example")]).await.0, 200);
    for state in [&open, &login] {
        let (status, body) = post(state, "/api/v1/auth/logout", &[HERE, ("origin", "https://evil.example")], unread()).await;
        assert_eq!((status, body.as_str()), (403, r#"{"detail":"Forbidden Origin"}"#));
        assert_eq!(post(state, "/api/v1/auth/logout", &[HERE, ("origin", "http://localhost:5050")], "").await.0, 200);
        assert_eq!(post(state, "/api/v1/auth/logout", &[HERE], "").await.0, 200);
    }
}
