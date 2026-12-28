//! The desktop app: the Presenton server in this process, shown in a window of the system's web
//! view (docs/desktop.md).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod data;
mod export;
mod server;
mod update;
mod window;

use std::process::ExitCode;

use anyhow::{Context, Result};
use tauri::{App, AppHandle, Manager, RunEvent, async_runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tracing_subscriber::EnvFilter;

use crate::server::Server;

/// As in the server (docs/resources.md).
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
#[cfg(target_os = "linux")]
const _: &str = env!("JEMALLOC_SYS_WITH_MALLOC_CONF", "jemalloc options missing: build inside crates/presenton-desktop");

fn main() -> ExitCode {
    // The child process Smart slides' scripts run in; before anything of the app.
    if std::env::args_os().nth(1).is_some_and(|a| a == presenton_smart::child::ARGUMENT) {
        return presenton_smart::child::main();
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("LOG_LEVEL").unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let app = tauri::Builder::default()
        // First, so that a second start ends before it opens the data directory.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| window::focus(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        .invoke_handler(tauri::generate_handler![export::export_presentation, window::zoom, update::newer_version])
        .setup(|app| {
            if let Err(e) = start(app) {
                fail(app.handle(), &e);
            }
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => {
            let code = app.run_return(|app, event| {
                if let RunEvent::Exit = event
                    && let Some(server) = app.try_state::<Server>()
                {
                    async_runtime::block_on(server.stop());
                }
            });
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn start(app: &App) -> Result<()> {
    let data = data::directory(&app.path().config_dir().context("no directory for application data")?)?;
    let resources = app.path().resource_dir().context("no resource directory")?.join("resources");
    let server = async_runtime::block_on(server::start(&resources, &data))?;
    window::open(app, &server)?;
    app.manage(server);
    #[cfg(unix)]
    exit_on_terminate(app.handle().clone());
    Ok(())
}

/// Log out and `kill` end the app like closing its window.
#[cfg(unix)]
fn exit_on_terminate(app: AppHandle) {
    use tokio::signal::unix::{SignalKind, signal};
    async_runtime::spawn(async move {
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            terminate.recv().await;
            app.exit(0);
        }
    });
}

fn fail(app: &AppHandle, error: &anyhow::Error) {
    tracing::error!("{error:#}");
    let exit = app.clone();
    app.dialog()
        .message(format!("{error:#}"))
        .title("Presenton Could Not Start")
        .kind(MessageDialogKind::Error)
        .show(move |_| exit.exit(1));
}
