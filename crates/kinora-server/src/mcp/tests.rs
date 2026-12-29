//! Differential tests against the upstream MCP server's recorded behaviour
//! (`tests/fixtures/mcp/`, made by `tools/mcp/capture.py` and
//! `tools/mcp/gen_validation.py` with the old stack's fastmcp).

use std::collections::HashMap;
use std::path::Path;

use axum::body::Body;
use axum::http::Request;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::jsonrpc::{self, Message};
use super::server::instructions;
use super::tools::{self, Caller, Mode};
use crate::py::py_repr;
use crate::pyjson::{dumps_compact, pydantic_json};

fn fixture(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mcp")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(p).expect("fixture")).expect("fixture json")
}

#[test]
fn python_renderings() {
    for v in fixture("jsonrpc.json")["values"]
        .as_array()
        .expect("values")
    {
        let parsed: Value = serde_json::from_str(v["json"].as_str().expect("json")).expect("value");
        assert_eq!(
            pydantic_json(&parsed),
            v["pydantic"].as_str().expect("pydantic"),
            "{v}"
        );
        assert_eq!(py_repr(&parsed), v["repr"].as_str().expect("repr"), "{v}");
    }
    assert_eq!(
        dumps_compact(&json!({"s": "caf\u{e9}\u{7f}", "f": 1e-5})),
        r#"{"s":"caf\u00e9\u007f","f":1e-05}"#
    );
}

#[test]
fn envelope_parse_and_validation_errors() {
    for case in fixture("jsonrpc.json")["bodies"]
        .as_array()
        .expect("bodies")
    {
        let body = case["body"].as_str().expect("body");
        match jsonrpc::parse(body.as_bytes()) {
            Ok(m) => {
                let kind = match m {
                    Message::Request { .. } => "request",
                    Message::Notification => "notification",
                    Message::Response => "response",
                    Message::Error => "error",
                };
                assert_eq!(Some(kind), case["kind"].as_str(), "{body}");
            }
            Err(e) => {
                let want = case["parse_error"]
                    .as_str()
                    .or_else(|| case["validation_error"].as_str());
                assert_eq!(Some(e.message.as_str()), want, "{body}");
            }
        }
    }
}

#[test]
fn instructions_per_mode() {
    for (mode, name) in [
        (Mode::Both, "both"),
        (Mode::Standard, "standard"),
        (Mode::Smart, "smart"),
    ] {
        let f = fixture(&format!("protocol_{name}.json"));
        assert_eq!(
            instructions(mode),
            f["instructions"].as_str().expect("instructions"),
            "{name}"
        );
        let want: Vec<&str> = f["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for modern in [false, true] {
            let defs = tools::definitions(mode, modern);
            let got: Vec<&str> = defs.iter().filter_map(|t| t["name"].as_str()).collect();
            assert_eq!(got, want, "{name}");
            // Same content as fastmcp's model dump (key order aside).
            for (d, t) in defs.iter().zip(f["tools"].as_array().expect("tools")) {
                assert_eq!(d, t);
            }
        }
    }
}

fn wire_cases() -> Vec<Value> {
    fixture("wire_cases.json")
        .as_array()
        .expect("cases")
        .clone()
}

/// The REST request each recorded tool call made.
#[test]
fn tool_requests_match_fastmcp() {
    let mut checked = 0;
    for case in wire_cases() {
        let Some(call) = case["api_calls"].as_array().and_then(|a| a.first()) else {
            continue;
        };
        let body: Value = serde_json::from_str(case["body"].as_str().expect("body")).expect("rpc");
        let params = &body["params"];
        let name = params["name"].as_str().expect("name");
        let args = params["arguments"].as_object().cloned().unwrap_or_default();
        let mut incoming = axum::http::HeaderMap::new();
        for (k, v) in case["headers"].as_object().expect("headers") {
            incoming.insert(
                axum::http::HeaderName::from_bytes(k.to_lowercase().as_bytes()).expect("name"),
                v.as_str().expect("value").parse().expect("value"),
            );
        }
        let tool = super::tools::find_for_test(name);
        let req = tools::build_request(
            tool,
            &args,
            &incoming,
            &Caller::Session("jwt-user-1".into()),
        )
        .expect("request");
        let url = call["url"]
            .as_str()
            .expect("url")
            .trim_start_matches("http://127.0.0.1:8000");
        assert_eq!(
            req.method().as_str(),
            call["method"].as_str().expect("method"),
            "{}",
            case["name"]
        );
        assert_eq!(req.uri().to_string(), url, "{}", case["name"]);
        let want_headers = call["headers"].as_object().expect("headers");
        for key in [
            "x-forwarded-host",
            "x-forwarded-proto",
            "x-kinora-mcp-request",
            "cookie",
            "x-custom",
            "mcp-protocol-version",
            "content-type",
        ] {
            assert_eq!(
                req.headers().get(key).and_then(|v| v.to_str().ok()),
                want_headers.get(key).and_then(Value::as_str),
                "{} {key}",
                case["name"]
            );
        }
        let got_body =
            futures::executor::block_on(axum::body::to_bytes(req.into_body(), usize::MAX))
                .expect("body");
        let want_body = call["body"].as_str().unwrap_or("");
        let got_body = String::from_utf8_lossy(&got_body);
        assert_eq!(
            got_body.replace(' ', ""),
            want_body.replace(' ', ""),
            "{}",
            case["name"]
        );
        checked += 1;
    }
    assert!(checked > 20);
}

/// Mock API responses `capture.py` served, by filename / task id.
fn mock_response(case: &Value) -> Option<(u16, Vec<u8>)> {
    let name = case["name"].as_str()?;
    let r = |s: u16, b: &str| Some((s, b.as_bytes().to_vec()));
    match name {
        "uf_text" | "m_call_text" => r(200, "plain text body"),
        "uf_list" | "m_call_list" => r(200, r#"["a",1,null,true,1.5]"#),
        "uf_500" => r(500, "Internal Server Error"),
        "uf_500_empty" => r(500, ""),
        "uf_unicode" | "m_call_unicode" => r(
            200,
            r#"{"s":"caf\u00e9 \u2603 \"q\" \\ /","f":1.0,"g":1e20,"n":-0.5,"nested":{"z":null}}"#,
        ),
        "gjs_missing" | "m_call_missing" => r(
            404,
            r#"{"detail":"No async task found","code":"not_found","status_code":404,"retryable":false,"source":"server"}"#,
        ),
        "m_call_rich" => r(
            200,
            r#"{"id":"rich","status":"pending","error":null,"data":{"path":"/x","n":null,"u":"caf\u00e9","f":1e-5}}"#,
        ),
        _ => None,
    }
}

#[test]
fn tool_results_match_fastmcp() {
    let mut checked = 0;
    for case in wire_cases() {
        let Some((status, body)) = mock_response(&case) else {
            continue;
        };
        let req: Value = serde_json::from_str(case["body"].as_str().expect("body")).expect("rpc");
        let name = req["params"]["name"].as_str().expect("name");
        let result = tools::from_response(name, status, &body).to_value();
        let resp = case["resp_body"].as_str().expect("resp");
        if case["name"].as_str().is_some_and(|n| n.starts_with("m_")) {
            let mut v = result;
            let structured = v
                .as_object_mut()
                .and_then(|m| m.shift_remove("structuredContent"));
            v["resultType"] = json!("complete");
            if let Some(s) = structured {
                v["structuredContent"] = s;
            }
            v["_meta"] = json!({"io.modelcontextprotocol/serverInfo": {"name": "Kinora API (OpenAPI)", "version": "4.1.2"}});
            let env = json!({"jsonrpc": "2.0", "id": req["id"], "result": v});
            assert_eq!(dumps_compact(&env), resp, "{}", case["name"]);
        } else {
            let env = json!({"jsonrpc": "2.0", "id": req["id"], "result": result});
            assert_eq!(
                format!("event: message\r\ndata: {}\r\n\r\n", pydantic_json(&env)),
                resp,
                "{}",
                case["name"]
            );
        }
        checked += 1;
    }
    assert!(checked >= 9);
}

// ------------------------------------------------------------------ transport replay

const PY_VALID: &str = "sk-kinora-valid0000000000000000";
const PY_OTHER: &str = "sk-kinora-other0000000000000000";

/// Cases whose answer depends on the REST API (replayed above instead).
fn needs_api(case: &Value) -> bool {
    if case["api_calls"].as_array().is_some_and(|a| !a.is_empty()) {
        return true;
    }
    mock_response(case).is_some()
}

#[tokio::test]
async fn transport_matches_fastmcp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path().display().to_string();
    let config = <crate::config::Config as clap::Parser>::parse_from([
        "kinora",
        "--app-data-dir",
        &d,
        "--temp-dir",
        &d,
        "--templates-dir",
        &format!("{d}/none"),
    ]);
    let state = crate::build_state(config).await.expect("state");
    let mut tokens = HashMap::new();
    for (name, py) in [("mcp-a", PY_VALID), ("mcp-b", PY_OTHER)] {
        let user = crate::users::create(
            &state.db,
            crate::users::NewUser {
                username: name,
                hashed_password: "x",
                is_superuser: false,
                admin_slot: None,
            },
        )
        .await
        .expect("user")
        .expect("created");
        let (_, token) = crate::auth::api_keys::issue(
            &state.db,
            &state.auth_secret,
            user.id,
            user.id,
            "mcp",
            30,
        )
        .await
        .expect("key");
        tokens.insert(py.to_owned(), token);
    }
    let app = crate::routes::app(state.clone());
    // Python session id -> ours.
    let mut sids: HashMap<String, String> = HashMap::new();
    let mut checked = 0;
    for case in wire_cases() {
        let name = case["name"].as_str().expect("name").to_owned();
        if needs_api(&case) {
            continue;
        }
        let mut builder = Request::builder()
            .method(case["method"].as_str().expect("method"))
            .uri(case["path"].as_str().expect("path"));
        for (k, v) in case["headers"].as_object().expect("headers") {
            let mut v = v.as_str().expect("value").to_owned();
            for (py, rs) in &tokens {
                v = v.replace(py, rs);
            }
            if k.eq_ignore_ascii_case("mcp-session-id") {
                v = sids.get(&v).cloned().unwrap_or(v);
            }
            builder = builder.header(k.as_str(), v);
        }
        // httpx's default.
        if !case["headers"]
            .as_object()
            .expect("headers")
            .keys()
            .any(|k| k.eq_ignore_ascii_case("accept"))
        {
            builder = builder.header("accept", "*/*");
        }
        let body = case["body"].as_str().map(str::to_owned).unwrap_or_default();
        let resp = app
            .clone()
            .oneshot(builder.body(Body::from(body)).expect("request"))
            .await
            .expect("response");
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("body");
        let mut got = String::from_utf8_lossy(&bytes).into_owned();
        let want_headers = case["resp_headers"].as_object().expect("resp headers");
        if let (Some(py), Some(rs)) = (
            want_headers.get("mcp-session-id").and_then(Value::as_str),
            headers.get("mcp-session-id").and_then(|v| v.to_str().ok()),
        ) {
            sids.entry(py.to_owned()).or_insert_with(|| rs.to_owned());
            got = got.replace(rs, py);
        }
        assert_eq!(
            status,
            case["status"]
                .as_u64()
                .and_then(|s| u16::try_from(s).ok())
                .expect("status"),
            "{name}: {got}"
        );
        let want = case["resp_body"].as_str().expect("resp body");
        // HEAD responses carry no body on the wire.
        if case["method"] != "HEAD" {
            assert_eq!(got, want, "{name}");
        }
        for key in [
            "content-type",
            "www-authenticate",
            "allow",
            "cache-control",
            "x-accel-buffering",
            "location",
        ] {
            let w = want_headers.get(key).and_then(Value::as_str);
            let g = headers.get(key).and_then(|v| v.to_str().ok());
            if key == "allow" && w.is_some() {
                assert!(g.is_some(), "{name} {key}");
                continue;
            }
            if key == "location" {
                assert_eq!(
                    g.map(|l| l.ends_with("/mcp")),
                    w.map(|_| true),
                    "{name} {key}"
                );
                continue;
            }
            assert_eq!(g, w, "{name} {key}");
        }
        assert_eq!(
            headers.contains_key("mcp-session-id"),
            want_headers.contains_key("mcp-session-id"),
            "{name} session header"
        );
        checked += 1;
    }
    assert!(checked > 60, "{checked}");
}

#[tokio::test]
async fn keys_of_before_the_new_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path().display().to_string();
    let config = <crate::config::Config as clap::Parser>::parse_from(["kinora", "--app-data-dir", &d, "--temp-dir", &d]);
    let state = crate::build_state(config).await.expect("state");
    let new = crate::users::NewUser { username: "somebody", hashed_password: "x", is_superuser: false, admin_slot: None };
    let user = crate::users::create(&state.db, new).await.expect("user").expect("created");
    let (_, token) = crate::auth::api_keys::issue(&state.db, &state.auth_secret, user.id, user.id, "mcp", 30).await.expect("key");
    let older = token.replace(crate::auth::api_keys::PREFIX, crate::upstream::API_KEY_PREFIX);
    for (key, known) in [(token, true), (older.clone(), true), (older.replace("sk-", "pk-"), false)] {
        let headers = axum::http::HeaderMap::from_iter([(axum::http::header::AUTHORIZATION, axum::http::HeaderValue::from_str(&format!("Bearer {key}")).expect("header"))]);
        assert_eq!(matches!(crate::mcp::authenticate(&state, &headers).await, crate::mcp::Auth::Ok(_)), known);
    }
}
