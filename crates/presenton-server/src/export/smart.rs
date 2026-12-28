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

use presenton_smart::child::{self, Line, Outcome};
use presenton_smart::{Question, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};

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

/// Answers how wide a text is, in px.
pub type Measure = Box<dyn FnMut(&Question) -> Option<f64> + Send>;

/// Resolve `request` in a child process of this binary. `measure` runs on a blocking thread.
pub async fn resolve(request: &Request, measure: Measure) -> Result<Response, Error> {
    // The running file, also after an upgrade has replaced it on disk.
    // Elsewhere the path is an ordinary one, which on Windows any user could create.
    let running = Path::new("/proc/self/exe");
    if cfg!(target_os = "linux") && running.exists() {
        return resolve_with(running, request, measure).await;
    }
    resolve_with(&std::env::current_exe().map_err(Error::Start)?, request, measure).await
}

/// [`resolve`] with the path of the `presenton` binary.
pub async fn resolve_with(binary: &Path, request: &Request, mut measure: Measure) -> Result<Response, Error> {
    let mut input = serde_json::to_vec(request).map_err(|e| Error::Failed(e.to_string()))?;
    input.push(b'\n');
    if input.len() > child::MAX_INPUT {
        return Err(Error::TooLarge);
    }
    let _slot = SLOTS.acquire().await.map_err(|e| Error::Failed(e.to_string()))?;
    let started = Instant::now();
    let mut command = tokio::process::Command::new(binary);
    command
        .arg(child::ARGUMENT)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(not(windows))]
    let mut process = command.spawn().map_err(Error::Start)?;
    #[cfg(windows)]
    let (mut process, _job) = {
        // Windows' own libraries are found through it.
        command.envs(std::env::var_os("SystemRoot").map(|root| ("SystemRoot", root)));
        crate::child_process::hide_window(command.as_std_mut());
        // The child cannot limit itself as it does elsewhere (`child::confine`).
        job_limits::Limits::new().process_memory(child::MEMORY).spawn_tokio(&mut command).map_err(Error::Start)?
    };
    let (Some(mut stdin), Some(stdout)) = (process.stdin.take(), process.stdout.take()) else {
        return Err(Error::Died("no pipes".into()));
    };
    let (ask, mut questions) = mpsc::channel::<Question>(1);
    let (answer, mut answers) = mpsc::channel::<Option<f64>>(1);
    // Ends with the exchange, which drops `ask`.
    tokio::task::spawn_blocking(move || {
        while let Some(question) = questions.blocking_recv() {
            let width = question.sensible().then(|| measure(&question)).flatten();
            if answer.blocking_send(width).is_err() {
                break;
            }
        }
    });
    let exchange = async move {
        // A child that stops reading early still has its answer or exit status read below.
        let send = async {
            let _ = stdin.write_all(&input).await;
            stdin
        };
        let mut lines = BufReader::new(stdout.take(child::MAX_OUTPUT as u64 + 1));
        let mut line = Vec::new();
        let (mut stdin, read) = tokio::join!(send, lines.read_until(b'\n', &mut line));
        read.map_err(|e| Error::Died(e.to_string()))?;
        while let Ok(Line::Width(question)) = serde_json::from_slice(&line) {
            let _ = ask.send(question).await;
            let width = answers.recv().await.flatten();
            let _ = stdin.write_all(format!("{}\n", width.map_or_else(|| "?".to_owned(), |w| w.to_string())).as_bytes()).await;
            line.clear();
            lines.read_until(b'\n', &mut line).await.map_err(|e| Error::Died(e.to_string()))?;
        }
        if lines.get_ref().limit() == 0 {
            return Err(Error::TooLarge);
        }
        drop((lines, stdin));
        let status = process.wait().await.map_err(|e| Error::Died(e.to_string()))?;
        if !status.success() {
            return Err(Error::Died(status.to_string()));
        }
        Ok(line)
    };
    let answer = tokio::time::timeout(TIMEOUT, exchange).await.map_err(|_| Error::Timeout)??;
    tracing::debug!(ms = started.elapsed().as_millis(), bytes = answer.len(), "Smart slides resolved");
    match serde_json::from_slice(&answer) {
        Ok(Outcome::Resolved(response)) => Ok(response),
        Ok(Outcome::Failed(e)) => Err(Error::Failed(e)),
        Err(e) => Err(Error::Died(e.to_string())),
    }
}
