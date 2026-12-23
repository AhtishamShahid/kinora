//! The child process the untrusted scripts run in: a [`Request`] as JSON on standard input, the
//! outcome as JSON on standard output, then exit. QuickJS is C code; whatever goes wrong in it
//! ends this process, not the server, and all memory goes back to the system.

use std::io::{Read as _, Write as _};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::{Limits, Request, Response, resolve};

/// First argument that makes the `presenton` binary run [`main`]. Not a public command.
pub const ARGUMENT: &str = "__resolve-smart-slides";
/// Largest request the child reads.
pub const MAX_INPUT: usize = 32 << 20;
/// Largest outcome the parent reads.
pub const MAX_OUTPUT: usize = 64 << 20;

#[derive(Debug, Serialize, Deserialize)]
pub enum Outcome {
    #[serde(rename = "ok")]
    Resolved(Response),
    #[serde(rename = "error")]
    Failed(String),
}

/// Memory, CPU and file limits enforced by the system, behind the engine's own.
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
    set(Resource::As, 1 << 30);
}
#[cfg(not(unix))]
fn confine() {}

/// Run as the child process.
#[must_use]
pub fn main() -> ExitCode {
    confine();
    let mut input = Vec::new();
    let read = std::io::stdin().lock().take(MAX_INPUT as u64 + 1).read_to_end(&mut input);
    let outcome = if read.is_err() || input.len() > MAX_INPUT {
        Outcome::Failed("unreadable or too large request".into())
    } else {
        match serde_json::from_slice::<Request>(&input) {
            Ok(request) => {
                drop(input);
                match resolve(&request, &Limits::default()) {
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
