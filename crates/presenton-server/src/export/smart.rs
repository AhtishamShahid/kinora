//! Resolving Smart slides (Tailwind classes, chart scripts) and formulas (KaTeX) for the native
//! export path.
//!
//! The scripts are written by a language model, and the engine that runs them is C code, so
//! the work happens in a short-lived child process: this binary started again with
//! [`child::ARGUMENT`], with an empty environment and system limits of its own. Whatever a
//! script or a formula does, the worst outcome here is an error, and the slides go to the browser.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use presenton_smart::child::{self, Outcome};
use presenton_smart::{Request, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

/// Longest a child may run: its own limits add up to less.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Children at a time; exports beyond that wait.
static SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot start the Smart slide process: {0}")]
    Start(std::io::Error),
    #[error("the Smart slide process took longer than {} s", TIMEOUT.as_secs())]
    Timeout,
    #[error("the Smart slide process ended without an answer ({0})")]
    Died(String),
    #[error("the request or the answer is too large")]
    TooLarge,
    #[error("{0}")]
    Failed(String),
}

/// Resolve `request` in a child process of this binary.
pub async fn resolve(request: &Request) -> Result<Response, Error> {
    // The running file, also after an upgrade has replaced it on disk.
    let running = Path::new("/proc/self/exe");
    if running.exists() {
        return resolve_with(running, request).await;
    }
    resolve_with(&std::env::current_exe().map_err(Error::Start)?, request).await
}

/// [`resolve`] with the path of the `presenton` binary.
pub async fn resolve_with(binary: &Path, request: &Request) -> Result<Response, Error> {
    let input = serde_json::to_vec(request).map_err(|e| Error::Failed(e.to_string()))?;
    if input.len() > child::MAX_INPUT {
        return Err(Error::TooLarge);
    }
    let _slot = SLOTS.acquire().await.map_err(|e| Error::Failed(e.to_string()))?;
    let started = Instant::now();
    let mut process = tokio::process::Command::new(binary)
        .arg(child::ARGUMENT)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(Error::Start)?;
    let (Some(mut stdin), Some(stdout)) = (process.stdin.take(), process.stdout.take()) else {
        return Err(Error::Died("no pipes".into()));
    };
    let exchange = async {
        // A child that stops reading early still has its answer or exit status read below.
        let send = async {
            let _ = stdin.write_all(&input).await;
            drop(stdin);
        };
        let mut answer = Vec::new();
        let mut limited = stdout.take(child::MAX_OUTPUT as u64 + 1);
        let ((), read) = tokio::join!(send, limited.read_to_end(&mut answer));
        drop(limited);
        read.map_err(|e| Error::Died(e.to_string()))?;
        if answer.len() > child::MAX_OUTPUT {
            return Err(Error::TooLarge);
        }
        let status = process.wait().await.map_err(|e| Error::Died(e.to_string()))?;
        if !status.success() {
            return Err(Error::Died(status.to_string()));
        }
        Ok(answer)
    };
    let answer = tokio::time::timeout(TIMEOUT, exchange).await.map_err(|_| Error::Timeout)??;
    tracing::debug!(ms = started.elapsed().as_millis(), bytes = answer.len(), "Smart slides resolved");
    match serde_json::from_slice(&answer) {
        Ok(Outcome::Resolved(response)) => Ok(response),
        Ok(Outcome::Failed(e)) => Err(Error::Failed(e)),
        Err(e) => Err(Error::Died(e.to_string())),
    }
}
