//! Saving a presentation as PPTX or PDF where the user wants it.

use std::path::{Path, PathBuf};

use presenton_server::export::{Format, export_for_desktop};
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;

use crate::server::Server;

const OPEN_FILE: &str = "Open File";
const OPEN_FOLDER: &str = "Open Folder";
const CLOSE: &str = "Close";

/// Electron's answer to `exportPresentation`.
#[derive(Serialize)]
pub struct Outcome {
    success: bool,
    message: Option<String>,
}

// `Result` because Tauri wants one from asynchronous commands that borrow.
#[tauri::command]
pub async fn export_presentation(window: WebviewWindow, server: State<'_, Server>, id: String, title: String, format: String) -> Result<Outcome, ()> {
    Ok(match export(&window, &server, &id, &title, &format).await {
        Ok(path) => {
            offer_to_open(&window, path);
            Outcome { success: true, message: None }
        }
        Err(message) => {
            tracing::warn!("export: {message}");
            Outcome { success: false, message: Some(message) }
        }
    })
}

async fn export(window: &WebviewWindow, server: &Server, id: &str, title: &str, format: &str) -> Result<PathBuf, String> {
    let format = Format::parse(format).ok_or("Unsupported export format")?;
    let (name, bytes) = export_for_desktop(&server.state, id, title, format).await?;
    let path = ask_where(window, &name, format).await.ok_or("Export cancelled")?;
    tokio::fs::write(&path, bytes).await.map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

async fn ask_where(window: &WebviewWindow, name: &str, format: Format) -> Option<PathBuf> {
    let (answer, answered) = oneshot::channel();
    let mut dialog = window
        .dialog()
        .file()
        .set_parent(window)
        .set_title("Save Presentation")
        .set_file_name(name)
        .add_filter(format.ext().to_uppercase(), &[format.ext()]);
    if let Ok(dir) = window.path().download_dir().or_else(|_| window.path().home_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.save_file(move |path| {
        let _ = answer.send(path);
    });
    answered.await.ok().flatten()?.into_path().ok()
}

fn offer_to_open(window: &WebviewWindow, path: PathBuf) {
    let app = window.app_handle().clone();
    window
        .dialog()
        .message(format!("Saved as {}", path.display()))
        .title("Export Complete")
        .parent(window)
        .buttons(MessageDialogButtons::YesNoCancelCustom(OPEN_FILE.into(), OPEN_FOLDER.into(), CLOSE.into()))
        .show_with_result(move |answer| open(&app, &path, &answer));
}

fn open(app: &AppHandle, path: &Path, answer: &MessageDialogResult) {
    let opened = match answer {
        MessageDialogResult::Yes => app.opener().open_path(path.to_string_lossy(), None::<&str>),
        MessageDialogResult::No => app.opener().reveal_item_in_dir(path),
        MessageDialogResult::Custom(button) if button == OPEN_FILE => app.opener().open_path(path.to_string_lossy(), None::<&str>),
        MessageDialogResult::Custom(button) if button == OPEN_FOLDER => app.opener().reveal_item_in_dir(path),
        _ => return,
    };
    if let Err(e) = opened {
        tracing::warn!("opening {}: {e}", path.display());
    }
}
