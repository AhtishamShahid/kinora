//! The local OAuth redirect listener on port 1455 (`OAuthCallbackServer`):
//! captures `?code=` from `GET /auth/callback`, then stops.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub const CALLBACK_PORT: u16 = 1455;
const SUCCESS_HTML: &str = include_str!("success.html");
const STATE_MISMATCH_HTML: &str = include_str!("state_mismatch.html");

/// A running callback listener. Dropping it does not stop it; call [`close`].
///
/// [`close`]: CallbackServer::close
#[derive(Clone)]
pub struct CallbackServer {
    code: Arc<Mutex<Option<String>>>,
    cancel: watch::Sender<bool>,
}

impl CallbackServer {
    /// Bind port 1455 of `address` and serve until a code arrives or [`close`] is
    /// called. `None` when the port cannot be bound.
    ///
    /// [`close`]: CallbackServer::close
    pub async fn start(address: Ipv4Addr, expected_state: String) -> Option<Self> {
        let listener = TcpListener::bind((address, CALLBACK_PORT)).await.ok()?;
        let code = Arc::new(Mutex::new(None));
        let (cancel, mut cancelled) = watch::channel(false);
        let server = Self { code: code.clone(), cancel };
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancelled.changed() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        if let Some(c) = handle(stream, &expected_state).await
                            && let Ok(mut slot) = code.lock()
                        {
                            *slot = Some(c);
                            break;
                        }
                    }
                }
            }
        });
        Some(server)
    }

    /// The captured code, if any (non-blocking).
    #[must_use]
    pub fn code_nowait(&self) -> Option<String> {
        self.code.lock().ok().and_then(|c| c.clone())
    }

    /// Stop listening and free the port.
    pub fn close(&self) {
        let _ = self.cancel.send(true);
    }
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split(['&', ';']).find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
        (dec(k) == key && !v.is_empty()).then(|| dec(v))
    })
}

async fn respond(stream: &mut TcpStream, status: &str, content_type: Option<&str>, body: &str) {
    let mut head = format!("HTTP/1.0 {status}\r\nServer: Presenton\r\n");
    if let Some(ct) = content_type {
        head = head + "Content-Type: " + ct + "\r\n";
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// One request; the captured code when it was the callback.
async fn handle(mut stream: TcpStream, expected_state: &str) -> Option<String> {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    let read = async {
        while len < buf.len() {
            match stream.read(&mut buf[len..]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => len += n,
            }
            if buf[..len].windows(2).any(|w| w == b"\r\n") {
                break;
            }
        }
    };
    if tokio::time::timeout(std::time::Duration::from_secs(5), read).await.is_err() {
        return None;
    }
    let head = String::from_utf8_lossy(&buf[..len]).into_owned();
    let line = head.lines().next().unwrap_or("");
    let mut words = line.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    if method != "GET" {
        respond(&mut stream, "501 Unsupported method", None, "").await;
        return None;
    }
    let target = target.split('#').next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/auth/callback" {
        respond(&mut stream, "404 Not Found", None, "Not found").await;
        return None;
    }
    let Some(code) = query_value(query, "code") else {
        respond(&mut stream, "400 Bad Request", None, "Missing authorization code").await;
        return None;
    };
    // A mismatched state is a soft warning upstream (stale callback windows).
    let mismatch = query_value(query, "state").is_some_and(|s| s != expected_state);
    if mismatch {
        tracing::warn!("[Codex OAuth] State mismatch in callback handler");
    }
    let page = if mismatch { STATE_MISMATCH_HTML } else { SUCCESS_HTML };
    respond(&mut stream, "200 OK", Some("text/html; charset=utf-8"), page).await;
    Some(code)
}
