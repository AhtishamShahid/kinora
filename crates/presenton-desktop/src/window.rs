//! The app's window and what its web content may do.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::Result;
use serde_json::json;
use tauri::ipc::CapabilityBuilder;
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::window::Color;
use tauri::{App, AppHandle, Manager, State, Url, Webview, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

use crate::server::Server;

const LABEL: &str = "main";
/// Shown until the page has drawn: the UI's background.
const BACKGROUND: Color = Color(0xf3, 0xf5, 0xff, 0xff);

pub fn open(app: &App, server: &Server) -> Result<()> {
    let origin = server.session.origin();
    let login = !server.state.config.disable_auth;
    let capability = CapabilityBuilder::new("window").local(false).remote(format!("{origin}/*")).window(LABEL).permission("allow-zoom").permission("allow-newer-version");
    app.add_capability(if login { capability } else { capability.permission("allow-export-presentation") })?;
    app.manage(Zoom(Mutex::new(ZOOM_100)));
    let first = server.session.entry_path(if login { "/" } else { "/upload" });
    let own = origin.to_owned();
    let handle = app.handle().clone();
    let new_window = handle.clone();
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(format!("{origin}{first}").parse()?))
        .title("Presenton")
        .inner_size(1280.0, 720.0)
        .min_inner_size(800.0, 500.0)
        .background_color(BACKGROUND)
        .visible(false)
        // Otherwise files dropped on the page do not reach it.
        .disable_drag_drop_handler()
        .initialization_script(bridge(origin, login, &app.package_info().version.to_string()))
        .on_navigation(move |url| {
            let stays = stays(&own, url);
            if !stays {
                open_outside(&handle, url);
            }
            stays
        })
        .on_new_window(move |url, _| {
            open_outside(&new_window, &url);
            NewWindowResponse::Deny
        })
        .on_download(download)
        .on_page_load(|window, page| {
            if page.event() == PageLoadEvent::Finished {
                let _ = window.show();
            }
        })
        .build()?;
    #[cfg(target_os = "linux")]
    draw_without_gpu(&window)?;
    #[cfg(not(target_os = "linux"))]
    let _ = window;
    Ok(())
}

/// Without WebKitGTK's accelerated compositing the web view needs about half the memory
/// (measured without a graphics card, docs/desktop.md). `PRESENTON_GPU=1` keeps it on.
#[cfg(target_os = "linux")]
fn draw_without_gpu(window: &WebviewWindow) -> tauri::Result<()> {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    if std::env::var("PRESENTON_GPU").is_ok_and(|v| v == "1") {
        return Ok(());
    }
    window.with_webview(|view| {
        if let Some(settings) = view.inner().settings() {
            settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
        }
    })
}

/// The browser's steps.
const ZOOMS: [f64; 12] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];
const ZOOM_100: usize = 5;

/// Index in [`ZOOMS`].
pub struct Zoom(Mutex<usize>);

/// One step larger or smaller, or, with 0, back to 100 %.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // as Tauri passes them
pub fn zoom(window: WebviewWindow, level: State<'_, Zoom>, step: i8) {
    let mut level = level.0.lock().unwrap_or_else(PoisonError::into_inner);
    *level = zoomed(*level, step);
    if let Err(e) = window.set_zoom(ZOOMS[*level]) {
        tracing::warn!("zoom: {e}");
    }
}

fn zoomed(level: usize, step: i8) -> usize {
    match step {
        0 => ZOOM_100,
        1.. => (level + 1).min(ZOOMS.len() - 1),
        _ => level.saturating_sub(1),
    }
}

/// The keys of Electron's default menu that web views do not have by themselves.
const KEYS: &str = "addEventListener('keydown', (e) => {
  if (e.defaultPrevented || e.altKey) return;
  const zoom = { '+': 1, '=': 1, '-': -1, '_': -1, '0': 0 }[e.key];
  if (e.key === 'F5' || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'r')) location.reload();
  else if ((e.ctrlKey || e.metaKey) && zoom !== undefined) window.__TAURI_INTERNALS__.invoke('zoom', { step: zoom });
  else return;
  e.preventDefault();
});";

pub fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// What the UI expects from the desktop app (`types/global.d.ts`). Files are read and, with
/// login, exports saved through the server.
fn bridge(origin: &str, login: bool, version: &str) -> String {
    let env = json!({ "NEXT_PUBLIC_FAST_API": origin, "APP_VERSION": version, "DISABLE_AUTH": (!login).to_string() });
    let export = if login {
        ""
    } else {
        ", exportPresentation: (id, title, format) => window.__TAURI_INTERNALS__.invoke('export_presentation', { id, title, format })"
    };
    let electron = format!("{{ newerVersion: () => window.__TAURI_INTERNALS__.invoke('newer_version'){export} }}");
    format!("if (location.origin === {origin:?}) {{ window.env = {env}; window.electron = {electron}; {KEYS} }}")
}

fn stays(origin: &str, url: &Url) -> bool {
    match url.scheme() {
        "http" | "https" => url.origin().ascii_serialization() == origin,
        // Frames of the page: `about:srcdoc`, and documents it made.
        "about" | "blob" => true,
        _ => false,
    }
}

/// Web links open in the user's browser; links to anything else do nothing.
fn open_outside(app: &AppHandle, url: &Url) {
    if matches!(url.scheme(), "http" | "https")
        && let Err(e) = app.opener().open_url(url.as_str(), None::<&str>)
    {
        tracing::warn!("opening {url}: {e}");
    }
}

/// Saves what the page downloads in the user's download directory.
#[allow(clippy::needless_pass_by_value)]
fn download(webview: Webview, event: DownloadEvent<'_>) -> bool {
    if let DownloadEvent::Requested { url, destination } = event {
        let Ok(dir) = webview.path().download_dir().or_else(|_| webview.path().home_dir()) else { return false };
        let suggested = destination.file_name().map(PathBuf::from);
        let name = suggested.or_else(|| url.path_segments()?.next_back().filter(|s| !s.is_empty()).map(PathBuf::from));
        *destination = unused(&dir, &name.unwrap_or_else(|| "download".into()));
    }
    true
}

/// `name` in `dir`, numbered when there is such a file.
pub fn unused(dir: &Path, name: &Path) -> PathBuf {
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let numbered = (1..).map(|n| dir.join(format!("{stem} ({n}){extension}")));
    std::iter::once(dir.join(name)).chain(numbered).find(|path| !path.exists()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_stays_on_its_server() {
        let stays = |url: &str| stays("http://127.0.0.1:40123", &url.parse().expect("url"));
        for url in ["http://127.0.0.1:40123/upload", "about:srcdoc", "blob:http://127.0.0.1:40123/1"] {
            assert!(stays(url), "{url}");
        }
        for url in ["http://127.0.0.1:40124/", "http://localhost:40123/", "https://127.0.0.1:40123/", "http://127.0.0.1:40123@evil.example/", "file:///etc/passwd", "tauri://localhost/"] {
            assert!(!stays(url), "{url}");
        }
    }

    #[test]
    fn zoom_has_ends_and_a_way_back() {
        assert!((ZOOMS[ZOOM_100] - 1.0).abs() < f64::EPSILON);
        assert_eq!([zoomed(5, 1), zoomed(11, 1), zoomed(0, -1), zoomed(9, 0)], [6, 11, 0, 5]);
    }

    #[test]
    fn downloads_do_not_overwrite() {
        let dir = std::env::temp_dir().join(format!("presenton-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directory");
        assert_eq!(unused(&dir, Path::new("a.pdf")), dir.join("a.pdf"));
        std::fs::write(dir.join("a.pdf"), "").expect("file");
        assert_eq!(unused(&dir, Path::new("a.pdf")), dir.join("a (1).pdf"));
        std::fs::remove_dir_all(dir).expect("remove");
    }
}
