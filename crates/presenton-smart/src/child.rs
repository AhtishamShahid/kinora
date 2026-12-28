//! The child process the untrusted scripts run in: a [`Request`] as JSON on standard input, the
//! outcome as JSON on standard output, then exit. In between it may ask how wide texts are: a
//! line with a [`Question`] each, answered with a line on standard input. QuickJS is C code; whatever goes wrong in it
//! ends this process, not the server, and all memory goes back to the system.

use std::io::{BufRead as _, Read as _, Write as _};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::{Limits, Question, Request, Response, resolve_measured};

/// First argument that makes the `presenton` binary run [`main`]. Not a public command.
pub const ARGUMENT: &str = "__resolve-smart-slides";
/// Largest request the child reads.
pub const MAX_INPUT: usize = 32 << 20;
/// Largest outcome the parent reads.
pub const MAX_OUTPUT: usize = 64 << 20;
/// Memory the system lets the child have where it can: address space on Linux, committed memory on
/// Windows (a job object made by the parent). macOS enforces no such limit.
pub const MEMORY: u64 = 1 << 30;

#[derive(Debug, Serialize, Deserialize)]
pub enum Outcome {
    #[serde(rename = "ok")]
    Resolved(Response),
    #[serde(rename = "error")]
    Failed(String),
}

/// Memory, CPU and file limits enforced by the system, behind the engine's own.
/// On Windows the parent sets the one there is.
#[cfg(unix)]
fn confine() {
    use rustix::process::{Resource, Rlimit, setrlimit};
    let set = |resource, value| {
        let _ = setrlimit(resource, Rlimit { current: Some(value), maximum: Some(value) });
    };
    set(Resource::Core, 0);
    set(Resource::Fsize, 0);
    set(Resource::Cpu, 20);
    set(Resource::Nofile, 16);
    #[cfg(target_os = "linux")]
    set(Resource::As, MEMORY);
}
#[cfg(not(unix))]
fn confine() {}

/// Longest answer to a question.
const MAX_ANSWER: u64 = 64;

/// A line on standard output.
#[derive(Debug, Serialize, Deserialize)]
pub enum Line {
    #[serde(rename = "width")]
    Width(Question),
    #[serde(untagged)]
    Outcome(Outcome),
}

fn ask(question: &Question) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(&Line::Width(question.clone()))?;
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&line)?;
    out.flush()
}

/// Run as the child process.
#[must_use]
pub fn main() -> ExitCode {
    confine();
    let mut stdin = std::io::BufReader::new(std::io::stdin().lock());
    let mut input = Vec::new();
    let read = stdin.by_ref().take(MAX_INPUT as u64 + 1).read_until(b'\n', &mut input);
    let outcome = if read.is_err() || input.len() > MAX_INPUT {
        Outcome::Failed("unreadable or too large request".into())
    } else {
        match serde_json::from_slice::<Request>(&input) {
            Ok(request) => {
                drop(input);
                let mut measure = |question: &Question| {
                    ask(question).ok()?;
                    let mut answer = String::new();
                    stdin.by_ref().take(MAX_ANSWER).read_line(&mut answer).ok()?;
                    answer.trim().parse().ok()
                };
                match resolve_measured(&request, &Limits::default(), &mut measure) {
                    Ok(response) => Outcome::Resolved(response),
                    Err(e) => Outcome::Failed(e.to_string()),
                }
            }
            Err(e) => Outcome::Failed(format!("unreadable request: {e}")),
        }
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let written = serde_json::to_writer(&mut out, &outcome).is_ok() && out.flush().is_ok();
    if written { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
