//! One browser tab, driven over its flattened CDP session.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::cdp::{Connection, Event};
use crate::{Error, Intercept, Lease, Resource, ResourceLoader};

/// Options of [`Page::settle`].
#[derive(Debug, Clone)]
pub struct SettleOptions {
    /// The DOM must have been free of mutations this long.
    pub quiet: Duration,
    /// Give up waiting (and carry on) after this long.
    pub max: Duration,
    /// A JavaScript expression that must be truthy too (e.g. a page's own
    /// "charts drawn" flag). Evaluated in the page every 50 ms.
    pub ready_when: Option<String>,
}

impl Default for SettleOptions {
    fn default() -> Self {
        Self { quiet: Duration::from_millis(200), max: Duration::from_secs(20), ready_when: None }
    }
}

/// A rectangle in CSS px of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Device pixels per CSS px.
    pub scale: f64,
}

/// Wait for load, images, fonts and a quiet DOM; resolves to the time spent (ms).
const SETTLE_JS: &str = r"(async (quietMs, maxMs, ready) => {
  const t0 = performance.now();
  const deadline = t0 + maxMs;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  if (document.readyState !== 'complete') {
    await Promise.race([new Promise((r) => addEventListener('load', r, { once: true })), sleep(maxMs)]);
  }
  let last = performance.now();
  const mo = new MutationObserver(() => { last = performance.now(); });
  mo.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  const pendingImages = () => Array.from(document.images).filter((img) => !img.complete);
  try {
    while (performance.now() < deadline) {
      let ok = pendingImages().length === 0;
      if (ok && document.fonts && document.fonts.status !== 'loaded') ok = false;
      if (ok && ready) { try { ok = !!ready(); } catch (_) { ok = false; } }
      if (ok && performance.now() - last >= quietMs) break;
      await sleep(50);
    }
  } finally { mo.disconnect(); }
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  return performance.now() - t0;
})";

pub struct Page {
    pub(crate) conn: Connection,
    pub(crate) session: String,
    pub(crate) target_id: String,
    loads: watch::Receiver<u64>,
    crashed: Arc<AtomicBool>,
    documents: Arc<Mutex<HashMap<String, Resource>>>,
    timeout: Duration,
    closed: bool,
    pump: tokio::task::JoinHandle<()>,
    _lease: Lease,
}

impl Page {
    pub(crate) async fn open(conn: Connection, loader: Arc<dyn ResourceLoader>, viewport: (u32, u32), timeout: Duration, lease: Lease) -> Result<Self, Error> {
        let target = conn.call("Target.createTarget", json!({ "url": "about:blank" }), None, timeout).await?;
        let target_id = target["targetId"].as_str().ok_or_else(|| Error::Protocol { method: "Target.createTarget".into(), message: "no targetId".into() })?.to_owned();
        let attached = conn.call("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), None, timeout).await?;
        let session = attached["sessionId"].as_str().ok_or_else(|| Error::Protocol { method: "Target.attachToTarget".into(), message: "no sessionId".into() })?.to_owned();
        let events = conn.subscribe(&session);
        let (load_tx, loads) = watch::channel(0u64);
        let crashed = Arc::new(AtomicBool::new(false));
        let documents: Arc<Mutex<HashMap<String, Resource>>> = Arc::default();
        let pump = tokio::spawn(pump(events, conn.clone(), session.clone(), loader, Arc::clone(&documents), load_tx, Arc::clone(&crashed), timeout));
        let page = Self { conn, session, target_id, loads, crashed, documents, timeout, closed: false, pump, _lease: lease };
        page.call("Page.enable", json!({})).await?;
        page.call("Runtime.enable", json!({})).await?;
        // No policy covers these connections.
        page.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": "delete window.RTCPeerConnection; delete window.webkitRTCPeerConnection;" })).await?;
        page.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] })).await?;
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": viewport.0, "height": viewport.1, "deviceScaleFactor": 1, "mobile": false }),
        )
        .await?;
        Ok(page)
    }

    /// Send a raw CDP command to this page's session.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        if self.crashed.load(Ordering::Acquire) {
            return Err(Error::Crashed);
        }
        self.conn.call(method, params, Some(&self.session), self.timeout).await
    }

    /// Navigate to `url` and wait for its `load` event.
    pub async fn goto(&mut self, url: &str) -> Result<(), Error> {
        let before = *self.loads.borrow();
        let nav = self.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(err) = nav.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            return Err(Error::Navigation(format!("{url}: {err}")));
        }
        let wait = self.loads.wait_for(|n| *n > before);
        match tokio::time::timeout(self.timeout, wait).await {
            Ok(Ok(_)) if !self.crashed.load(Ordering::Acquire) => Ok(()),
            Ok(_) => Err(Error::Crashed),
            Err(_) => Err(Error::Timeout("page load".into())),
        }
    }

    /// Load `html` as the document at `url` (an internal one-shot URL: the
    /// page's own request for it is answered with `html`; every other request
    /// goes to the page's [`ResourceLoader`]). Relative URLs in the document
    /// resolve against `url`.
    pub async fn set_content(&mut self, url: &str, html: String) -> Result<(), Error> {
        crate::lock(&self.documents).insert(
            url.to_owned(),
            Resource { status: 200, content_type: "text/html; charset=utf-8".into(), body: html.into_bytes() },
        );
        let r = self.goto(url).await;
        crate::lock(&self.documents).remove(url);
        r
    }

    /// Evaluate `expression` (awaiting a returned promise) and return its JSON value.
    pub async fn evaluate(&self, expression: &str) -> Result<Value, Error> {
        let mut r = self
            .call("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "awaitPromise": true, "userGesture": false }))
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            let text = ex.pointer("/exception/description").or_else(|| ex.get("text")).and_then(Value::as_str).unwrap_or("JavaScript exception");
            return Err(Error::Script(text.to_owned()));
        }
        Ok(r.pointer_mut("/result/value").map_or(Value::Null, Value::take))
    }

    /// [`Page::evaluate`], deserialised.
    pub async fn evaluate_as<T: DeserializeOwned>(&self, expression: &str) -> Result<T, Error> {
        let v = self.evaluate(expression).await?;
        serde_json::from_value(v).map_err(|e| Error::Script(format!("unexpected result: {e}")))
    }

    /// Wait until the document has loaded, every image settled, fonts loaded,
    /// the optional readiness expression holds and the DOM stayed unchanged
    /// for `quiet`; at most `max`. Returns the milliseconds spent.
    pub async fn settle(&self, opts: &SettleOptions) -> Result<f64, Error> {
        let ready = opts.ready_when.as_deref().map_or_else(|| "null".to_owned(), |e| format!("() => ({e})"));
        let expr = format!("{SETTLE_JS}({}, {}, {ready})", opts.quiet.as_millis(), opts.max.as_millis());
        Ok(self.evaluate(&expr).await?.as_f64().unwrap_or(0.0))
    }

    /// `Page.printToPDF` honouring the document's `@page` size, backgrounds
    /// printed, no margins (the page CSS decides), streamed back in chunks.
    pub async fn print_pdf(&self) -> Result<Vec<u8>, Error> {
        let r = self
            .call(
                "Page.printToPDF",
                json!({
                    "printBackground": true,
                    "preferCSSPageSize": true,
                    "marginTop": 0, "marginBottom": 0, "marginLeft": 0, "marginRight": 0,
                    "transferMode": "ReturnAsStream",
                }),
            )
            .await?;
        if let Some(data) = r.get("data").and_then(Value::as_str).filter(|d| !d.is_empty()) {
            return decode(data);
        }
        let handle = r["stream"].as_str().ok_or_else(|| Error::Protocol { method: "Page.printToPDF".into(), message: "no stream".into() })?.to_owned();
        let mut out = Vec::new();
        loop {
            let chunk = self.call("IO.read", json!({ "handle": handle, "size": 1 << 20 })).await?;
            let data = chunk["data"].as_str().unwrap_or("");
            if chunk["base64Encoded"].as_bool().unwrap_or(false) {
                out.extend(decode(data)?);
            } else {
                out.extend_from_slice(data.as_bytes());
            }
            if chunk["eof"].as_bool().unwrap_or(true) {
                break;
            }
        }
        let _ = self.call("IO.close", json!({ "handle": handle })).await;
        Ok(out)
    }

    /// A PNG of `clip` (beyond the viewport if needed).
    pub async fn screenshot_png(&self, clip: Clip) -> Result<Vec<u8>, Error> {
        let r = self
            .call(
                "Page.captureScreenshot",
                json!({
                    "format": "png",
                    "clip": { "x": clip.x, "y": clip.y, "width": clip.width, "height": clip.height, "scale": clip.scale },
                    "captureBeyondViewport": true,
                    "fromSurface": true,
                }),
            )
            .await?;
        decode(r["data"].as_str().unwrap_or(""))
    }

    /// Paint the page on a transparent canvas (`true`) or the default white.
    pub async fn set_transparent_background(&self, transparent: bool) -> Result<(), Error> {
        let params = if transparent { json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }) } else { json!({}) };
        self.call("Emulation.setDefaultBackgroundColorOverride", params).await.map(drop)
    }

    /// Close the tab. Dropping a page closes it too (in the background).
    pub async fn close(mut self) {
        self.closed = true;
        self.conn.unsubscribe(&self.session);
        let _ = self.conn.call("Target.closeTarget", json!({ "targetId": self.target_id }), None, Duration::from_secs(5)).await;
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.pump.abort();
        if !self.closed {
            self.conn.unsubscribe(&self.session);
            let conn = self.conn.clone();
            let target = std::mem::take(&mut self.target_id);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    let _ = conn.call("Target.closeTarget", json!({ "targetId": target }), None, Duration::from_secs(5)).await;
                });
            }
        }
    }
}

fn decode(b64: &str) -> Result<Vec<u8>, Error> {
    base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| Error::Protocol { method: "base64".into(), message: e.to_string() })
}

#[allow(clippy::too_many_arguments)]
async fn pump(
    mut events: mpsc::UnboundedReceiver<Event>,
    conn: Connection,
    session: String,
    loader: Arc<dyn ResourceLoader>,
    documents: Arc<Mutex<HashMap<String, Resource>>>,
    loads: watch::Sender<u64>,
    crashed: Arc<AtomicBool>,
    timeout: Duration,
) {
    while let Some(ev) = events.recv().await {
        match ev.method.as_str() {
            "Fetch.requestPaused" => {
                let conn = conn.clone();
                let session = session.clone();
                let loader = Arc::clone(&loader);
                let document = ev.params.pointer("/request/url").and_then(Value::as_str).and_then(|u| crate::lock(&documents).get(u).cloned());
                tokio::spawn(async move { answer(&conn, &session, &ev.params, loader.as_ref(), document, timeout).await });
            }
            "Page.loadEventFired" => loads.send_modify(|n| *n += 1),
            "Inspector.targetCrashed" | "Target.detachedFromTarget" => {
                crashed.store(true, Ordering::Release);
                loads.send_modify(|n| *n += 1);
            }
            "Runtime.exceptionThrown" => {
                let text = ev.params.pointer("/exceptionDetails/exception/description").or_else(|| ev.params.pointer("/exceptionDetails/text"));
                tracing::debug!(target: "kinora_browser::console", "exception: {}", text.and_then(serde_json::Value::as_str).unwrap_or(""));
            }
            "Runtime.consoleAPICalled" => {
                if tracing::enabled!(target: "kinora_browser::console", tracing::Level::DEBUG) {
                    let args: Vec<String> = ev.params["args"]
                        .as_array()
                        .map(|a| a.iter().map(|x| x.get("value").map_or_else(|| x["description"].as_str().unwrap_or("").to_owned(), Value::to_string)).collect())
                        .unwrap_or_default();
                    tracing::debug!(target: "kinora_browser::console", "{}: {}", ev.params["type"].as_str().unwrap_or("log"), args.join(" "));
                }
            }
            _ => {}
        }
    }
}

/// No frames, plug-ins and web sockets, and no other windows (`sandbox`): they would pass by the loader.
const DOCUMENT_POLICY: &str = "sandbox allow-scripts allow-same-origin; frame-src 'none'; object-src 'none'; connect-src http: https: data: blob:";

async fn answer(conn: &Connection, session: &str, params: &Value, loader: &dyn ResourceLoader, document: Option<Resource>, timeout: Duration) {
    let Some(id) = params["requestId"].as_str() else { return };
    let url = params.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
    let method = params.pointer("/request/method").and_then(Value::as_str).unwrap_or("GET");
    let is_document = document.is_some();
    let decision = match document {
        Some(doc) => Intercept::Fulfill(doc),
        // A page has one document: what a frame would show is not part of it.
        None if params["resourceType"] == "Document" => Intercept::Fail,
        None => loader.load(url, method).await,
    };
    let (cmd, args) = match decision {
        Intercept::Fulfill(res) => {
            let mut headers = vec![
                json!({ "name": "Content-Type", "value": res.content_type }),
                json!({ "name": "Access-Control-Allow-Origin", "value": "*" }),
                json!({ "name": "Cache-Control", "value": "no-store" }),
            ];
            if is_document {
                headers.push(json!({ "name": "Content-Security-Policy", "value": DOCUMENT_POLICY }));
            }
            let body = base64::engine::general_purpose::STANDARD.encode(&res.body);
            ("Fetch.fulfillRequest", json!({ "requestId": id, "responseCode": res.status, "responseHeaders": headers, "body": body }))
        }
        Intercept::Continue => ("Fetch.continueRequest", json!({ "requestId": id })),
        Intercept::Fail => ("Fetch.failRequest", json!({ "requestId": id, "errorReason": "BlockedByClient" })),
    };
    if let Err(e) = conn.call(cmd, args, Some(session), timeout).await {
        tracing::debug!("{cmd} for {url}: {e}");
    }
}
