//! The Presenton server on a loopback port of its own.

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use presenton_server::auth::desktop::{self, Session};
use presenton_server::config::{Config, Dirs};
use presenton_server::state::AppState;
use presenton_server::{routes, ui_proxy};
use tauri::async_runtime::{self, JoinHandle};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};

use crate::data;

/// How long open requests may keep a closed app running. Event streams never end by themselves.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Server {
    pub state: AppState,
    pub session: Arc<Session>,
    running: Mutex<Option<Running>>,
}

struct Running {
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

/// Start the server on the data directory `data` with the files of `resources`.
pub async fn start(resources: &Path, data: &Path) -> Result<Server> {
    let listener = bind(data).await?;
    let address = listener.local_addr()?;
    let session = Arc::new(Session::new(address));
    let state = presenton_server::start(config(resources, data), bootstrap_env).await?;
    if let Some(ui) = web_ui(resources, &session) {
        ui_proxy::init(ui, address);
    }
    let app = desktop::protect(routes::app(state.clone()), Arc::clone(&session));
    let (stop, stopped) = oneshot::channel();
    let task = async_runtime::spawn(presenton_server::serve(listener, app, async {
        let _ = stopped.await;
    }));
    Ok(Server { state, session, running: Mutex::new(Some(Running { stop, task })) })
}

impl Server {
    /// Finish the requests under way and stop.
    pub async fn stop(&self) {
        let Some(Running { stop, task }) = self.running.lock().await.take() else { return };
        let _ = stop.send(());
        if tokio::time::timeout(STOP_TIMEOUT, task).await.is_err() {
            ui_proxy::shutdown().await;
        }
    }
}

/// The last launch's port, or any other.
async fn bind(data: &Path) -> Result<TcpListener> {
    let port = data::Port::new(data);
    let last = port.read();
    if let Some(last) = last
        && let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, last)).await
    {
        return Ok(listener);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.context("no free port")?;
    port.write(listener.local_addr()?.port());
    Ok(listener)
}

/// Everything set here and nothing taken from the environment, which on a desktop may have a
/// `DATABASE_URL` of some other program.
fn config(resources: &Path, data: &Path) -> Config {
    Config {
        listen: String::new(),
        app_data_dir: data.into(),
        temp_dir: data.join("temp"),
        user_config_path: None,
        database_url: None,
        disable_auth: login_disabled(),
        templates_dir: resources.join("templates"),
        static_dir: resources.join("static"),
        icon_store: resources.join("icons-vectorstore.bin"),
        icon_model_dir: resources.join("icon-model"),
        public_dir: Some(resources.join("ui/public")),
        font_dirs: Some(Dirs(vec![resources.join("fonts")])),
        desktop: true,
    }
}

/// Electron's `isAuthDisabledForDesktop`: no login unless one of the variables asks for it.
fn login_disabled() -> bool {
    let value = ["ELECTRON_DISABLE_AUTH", "DISABLE_AUTH"].into_iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()));
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
}

/// The environment with settings taken over from it on, as in the Electron app
/// (`syncUserConfigFromEnv`).
fn bootstrap_env(name: &str) -> Option<String> {
    if name == "PRESENTON_USER_CONFIG_FROM_ENV" { Some("true".to_owned()) } else { std::env::var(name).ok() }
}

/// The Next.js UI, which needs Node, until the UI is static files.
fn web_ui(resources: &Path, session: &Session) -> Option<ui_proxy::Settings> {
    let dir = resources.join("ui");
    dir.join("server.js").is_file().then(|| ui_proxy::Settings {
        node: resources.join(if cfg!(windows) { "node.exe" } else { "node" }),
        dir,
        idle: Some(ui_proxy::DEFAULT_IDLE),
        eager: true,
        // Its port is open to other programs too: it checks the session itself (`lib/desktop-auth.ts`).
        env: [
            ("PRESENTON_ELECTRON", "true"),
            ("PRESENTON_DESKTOP_TOKEN", session.token()),
            ("PRESENTON_DESKTOP_ORIGINS", session.origin()),
            ("DISABLE_AUTH", if login_disabled() { "true" } else { "false" }),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into(),
    })
}
