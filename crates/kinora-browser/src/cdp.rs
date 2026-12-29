//! A Chrome DevTools Protocol connection: numbered requests, responses routed
//! back to their callers, and events delivered per flattened target session.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::Error;
use crate::transport::{Incoming, Reader, Writer};

/// A protocol event of one session.
#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub params: Value,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, Error>>>;

struct Inner {
    writer: tokio::sync::Mutex<Writer>,
    next_id: AtomicU64,
    pending: Mutex<Pending>,
    sessions: Mutex<HashMap<String, mpsc::UnboundedSender<Event>>>,
    closed: AtomicBool,
}

/// Cheap to clone; all clones share the socket.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Connection {
    /// Connect to a `ws://` DevTools endpoint.
    pub async fn connect(url: &str) -> Result<Self, Error> {
        let (reader, writer) = crate::ws::connect(url).await?;
        Ok(Self::over(Reader::Ws(reader), Writer::Ws(writer)))
    }

    /// Speak CDP over an established transport.
    pub fn over(reader: Reader, writer: Writer) -> Self {
        let inner = Arc::new(Inner {
            writer: tokio::sync::Mutex::new(writer),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });
        tokio::spawn(read_loop(reader, Arc::clone(&inner)));
        Self { inner }
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Send `method` (to `session`, or to the browser target) and wait for its
    /// result, at most `timeout`.
    pub async fn call(&self, method: &str, params: Value, session: Option<&str>, timeout: Duration) -> Result<Value, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = Value::String(s.to_owned());
        }
        let (tx, rx) = oneshot::channel();
        lock(&self.inner.pending).insert(id, tx);
        let text = msg.to_string();
        drop(msg);
        let sent = self.inner.writer.lock().await.send(&text).await;
        drop(text);
        if let Err(e) = sent {
            lock(&self.inner.pending).remove(&id);
            return Err(e.into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r.map_err(|e| match e {
                Error::Protocol { message, .. } => Error::Protocol { method: method.to_owned(), message },
                e => e,
            }),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => {
                lock(&self.inner.pending).remove(&id);
                Err(Error::Timeout(method.to_owned()))
            }
        }
    }

    /// Events of `session` from now on. One subscriber per session.
    pub fn subscribe(&self, session: &str) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.inner.sessions).insert(session.to_owned(), tx);
        rx
    }

    pub fn unsubscribe(&self, session: &str) {
        lock(&self.inner.sessions).remove(session);
    }

    /// Close the socket (the read loop then fails every pending call).
    pub async fn close(&self) {
        let _ = self.inner.writer.lock().await.close().await;
    }
}

async fn read_loop(mut reader: Reader, inner: Arc<Inner>) {
    loop {
        let msg = match reader.next().await {
            Ok(Some(Incoming::Text(t))) => t,
            Ok(Some(Incoming::Ping(p))) => {
                let _ = inner.writer.lock().await.pong(&p).await;
                continue;
            }
            Ok(None) => break,
            Err(e) => {
                tracing::debug!("devtools socket: {e}");
                break;
            }
        };
        let Ok(mut v) = serde_json::from_str::<Value>(&msg) else { continue };
        drop(msg);
        if let Some(id) = v.get("id").and_then(Value::as_u64) {
            let Some(tx) = lock(&inner.pending).remove(&id) else { continue };
            let result = if let Some(err) = v.get("error") {
                let message = err.get("message").and_then(Value::as_str).unwrap_or("protocol error").to_owned();
                let data = err.get("data").and_then(Value::as_str).map(|d| format!(" ({d})")).unwrap_or_default();
                Err(Error::Protocol { method: String::new(), message: message + &data })
            } else {
                Ok(v.get_mut("result").map_or(Value::Null, Value::take))
            };
            let _ = tx.send(result);
        } else if let Some(method) = v.get("method").and_then(Value::as_str) {
            let method = method.to_owned();
            let session = v.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
            let event = Event { method, params: v.get_mut("params").map_or(Value::Null, Value::take) };
            let sessions = lock(&inner.sessions);
            if let Some(tx) = sessions.get(&session) {
                let _ = tx.send(event);
            } else if event.method == "Target.detachedFromTarget" || event.method == "Inspector.targetCrashed" {
                // A page session ended: forward to it so a waiting caller wakes up.
                if let Some(s) = event.params.get("sessionId").and_then(Value::as_str)
                    && let Some(tx) = sessions.get(s)
                {
                    let _ = tx.send(event);
                }
            }
        }
    }
    inner.closed.store(true, Ordering::Release);
    for (_, tx) in lock(&inner.pending).drain() {
        let _ = tx.send(Err(Error::Closed));
    }
    lock(&inner.sessions).clear();
}
