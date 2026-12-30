//! Drives a real Chromium when one is available (skipped otherwise):
//! `PUPPETEER_EXECUTABLE_PATH=/path/to/chrome-headless-shell cargo test -p kinora-browser`.

use std::sync::Arc;
use std::time::Duration;

use kinora_browser::{Browser, BrowserConfig, Clip, Intercept, Resource, ResourceLoader, SettleOptions};

struct Assets;

impl ResourceLoader for Assets {
    fn load<'a>(&'a self, url: &'a str, _method: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Intercept> + Send + 'a>> {
        Box::pin(async move {
            if url.ends_with("/late.js") {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let body = b"document.body.dataset.late = 'yes';".to_vec();
                return Intercept::Fulfill(Resource { status: 200, content_type: "text/javascript".into(), body });
            }
            Intercept::Fail
        })
    }
}

fn config() -> Option<BrowserConfig> {
    let cfg = BrowserConfig { idle_timeout: Duration::from_millis(800), max_pages: 2, ..BrowserConfig::default() };
    kinora_browser::find_executable(&cfg).is_some().then_some(cfg)
}

const DECK: &str = r#"<!doctype html><html><head><style>
@page { size: 1280px 720px; margin: 0 }
html, body { margin: 0 }
.s { width: 1280px; height: 720px; break-after: page; background: #123456; color: white; font: 48px sans-serif }
.s:last-child { break-after: auto }
</style><script src="/late.js" defer></script></head>
<body><div class="s">One <img src="https://example.invalid/blocked.png"></div><div class="s">Two</div><div class="s">Three</div></body></html>"#;

#[tokio::test(flavor = "multi_thread")]
async fn render_print_snapshot_idle_and_recover() {
    let Some(cfg) = config() else {
        eprintln!("no Chromium found; skipping");
        return;
    };
    let browser = Browser::new(cfg);
    let mut page = browser.new_page(Arc::new(Assets), (1280, 720)).await.expect("page");
    page.set_content("http://kinora.export/deck", DECK.to_owned()).await.expect("load");
    page.settle(&SettleOptions { ready_when: Some("document.body.dataset.late === 'yes'".into()), ..SettleOptions::default() }).await.expect("settle");
    let n: usize = page.evaluate_as("document.querySelectorAll('.s').length").await.expect("eval");
    assert_eq!(n, 3);
    assert_eq!(page.evaluate("location.href").await.expect("href"), "http://kinora.export/deck");

    let pdf = page.print_pdf().await.expect("pdf");
    assert!(pdf.starts_with(b"%PDF"));
    let text = String::from_utf8_lossy(&pdf);
    assert_eq!(text.matches("/Type /Page\n").count() + text.matches("/Type /Page ").count() + text.matches("/Type /Page/").count(), 3, "three pages");
    assert!(text.contains("/MediaBox [0 0 960 540]"));

    let png = page.screenshot_png(Clip { x: 0.0, y: 720.0, width: 1280.0, height: 720.0, scale: 1.0 }).await.expect("png");
    assert!(png.starts_with(b"\x89PNG"));

    let err = page.evaluate("(() => { throw new Error('boom') })()").await.expect_err("script error");
    assert!(err.to_string().contains("boom"), "{err}");
    page.close().await;

    // Idle: stopped after the timeout, restarted on demand.
    let pid = browser.pid().await.expect("running");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(browser.pid().await, None, "idle browser stopped");
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "process gone");

    // Crash recovery: kill the browser under an idle page set, then open again.
    let page = browser.new_page(Arc::new(Assets), (1280, 720)).await.expect("relaunch");
    let pid = browser.pid().await.expect("running again");
    drop(page);
    let mut kill = std::process::Command::new(if cfg!(windows) { "taskkill" } else { "kill" });
    kill.args(if cfg!(windows) { ["/F", "/PID"].as_slice() } else { &["-9"] }).arg(pid.to_string());
    assert!(kill.status().expect("kill").success());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut page = browser.new_page(Arc::new(Assets), (1280, 720)).await.expect("recovered");
    page.set_content("http://kinora.export/x", "<p>ok</p>".into()).await.expect("load after crash");
    assert_eq!(page.evaluate("document.querySelector('p').textContent").await.expect("eval"), "ok");
    assert_eq!(browser.launches(), 3);
    page.close().await;
    browser.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_are_bounded() {
    let Some(cfg) = config() else { return };
    let browser = Browser::new(BrowserConfig { max_pages: 1, ..cfg });
    let first = browser.new_page(Arc::new(Assets), (800, 600)).await.expect("first");
    let b2 = browser.clone();
    let second = tokio::spawn(async move { b2.new_page(Arc::new(Assets), (800, 600)).await.map(drop) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "second page waits for a slot");
    first.close().await;
    tokio::time::timeout(Duration::from_secs(20), second).await.expect("released").expect("join").expect("second page");
    browser.shutdown().await;
}

/// Counts what is asked for.
#[derive(Default)]
struct Asked(std::sync::Mutex<Vec<String>>);

impl ResourceLoader for Asked {
    fn load<'a>(&'a self, url: &'a str, _method: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Intercept> + Send + 'a>> {
        self.0.lock().expect("lock").push(url.to_owned());
        Box::pin(async { Intercept::Fulfill(Resource { status: 200, content_type: "text/html".into(), body: b"<h1>secret</h1>".to_vec() }) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_frames_and_sockets() {
    let Some(cfg) = config() else {
        eprintln!("no Chromium found; skipping");
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let html = format!(
        r#"<iframe src="http://inside.example/frame"></iframe><object data="http://inside.example/object"></object><embed src="http://inside.example/embed">
        <img src="http://inside.example/image"><script>try {{ new WebSocket("ws://127.0.0.1:{port}/") }} catch {{}}
        const f = document.createElement("iframe"); f.srcdoc = '<iframe src="http://inside.example/inner"></iframe>'; document.body.append(f);
        window.open("http://127.0.0.1:{port}/window");
        const a = document.createElement("a"); a.href = "http://127.0.0.1:{port}/link"; a.target = "_blank"; document.body.append(a); a.click();
        const e = document.createElement("iframe"); document.body.append(e);
        document.title = [window, e.contentWindow].map((w) => w && typeof w.RTCPeerConnection).join();</script>"#
    );
    let browser = Browser::new(cfg);
    let asked = Arc::new(Asked::default());
    let mut page = browser.new_page(asked.clone(), (1280, 720)).await.expect("page");
    page.set_content("http://kinora.export/deck", html).await.expect("load");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let inside: Vec<String> = asked.0.lock().expect("lock").iter().filter(|u| u.contains("inside")).cloned().collect();
    assert_eq!(inside, ["http://inside.example/image"]);
    assert!(listener.accept().is_err(), "no connection past the loader");
    let title = page.call("Runtime.evaluate", serde_json::json!({ "expression": "document.title" })).await.expect("title");
    assert!(!title.to_string().contains("function"), "WebRTC: {title}");
    page.close().await;
}
