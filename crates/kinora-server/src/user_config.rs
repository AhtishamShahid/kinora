//! `userConfig.json`: the old stack's settings file, still used as the
//! rollback/recovery copy of credentials and provider settings.
//!
//! Same on-disk protocol as `utils/user_config_store.py`: an exclusive
//! `<path>.lock` file (stale after 30 s), atomic replace via a temp file,
//! a `<path>.bak` copy, `0600` permissions, compact JSON.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

pub type Config = Map<String, Value>;

const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_STALE: Duration = Duration::from_secs(30);
const RETRY_DELAY: Duration = Duration::from_millis(50);

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

#[cfg(unix)]
fn chmod_600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn chmod_600(_: &Path) {}

/// `Some(map)` when the file holds a JSON object (or is empty), else `None`.
fn read_valid(path: &Path) -> Option<Config> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.is_empty() {
        return Some(Config::new());
    }
    match serde_json::from_str(text).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn snapshot(path: &Path) -> (Config, bool) {
    if let Some(primary) = read_valid(path) {
        return (primary, true);
    }
    (read_valid(&sibling(path, ".bak")).unwrap_or_default(), false)
}

/// Read the settings file, falling back to its backup; never fails.
#[must_use]
pub fn read(path: &Path) -> Config {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    chmod_600(path);
    chmod_600(&sibling(path, ".bak"));
    snapshot(path).0
}

struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn lock(path: &Path) -> Result<Lock> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let lock_path = sibling(path, ".lock");
    let started = Instant::now();
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&lock_path) {
            Ok(mut f) => {
                let created = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
                let _ = write!(f, r#"{{"pid": {}, "createdAt": "{created}"}}"#, std::process::id());
                return Ok(Lock(lock_path));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::metadata(&lock_path)
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() >= LOCK_STALE);
                if stale {
                    let _ = fs::remove_file(&lock_path);
                }
            }
            Err(e) => return Err(e.into()),
        }
        if started.elapsed() >= LOCK_TIMEOUT {
            bail!("timed out waiting for user config lock: {}", lock_path.display());
        }
        std::thread::sleep(RETRY_DELAY);
    }
}

fn copy_backup(path: &Path, primary_valid: bool) {
    let bak = sibling(path, ".bak");
    if (primary_valid || !bak.exists()) && path.exists() {
        let _ = fs::copy(path, &bak);
    }
    if bak.exists() {
        chmod_600(&bak);
    }
}

fn write_atomic(path: &Path, config: &Config, primary_valid: bool) -> Result<()> {
    copy_backup(path, primary_valid);
    let millis = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    let tmp = sibling(
        path,
        &format!(".{}.{millis}.{}.tmp", std::process::id(), uuid::Uuid::new_v4().simple()),
    );
    let result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(ascii_json(&serde_json::to_string(config)?).as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        chmod_600(path);
        copy_backup(path, false);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Python's `json.dump` default `ensure_ascii=True`: escape non-ASCII as
/// `\uXXXX` (surrogate pairs above the BMP). Non-ASCII only occurs inside
/// JSON strings, so escaping every such char is safe.
fn ascii_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for unit in c.encode_utf16(&mut buf) {
                use std::fmt::Write;
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out
}

/// Read-modify-write under the cross-process lock. Blocking: call from
/// `spawn_blocking` on hot paths.
pub fn update(path: &Path, f: impl FnOnce(Config) -> Config) -> Result<Config> {
    let _guard = lock(path)?;
    let (existing, primary_valid) = snapshot(path);
    let next = f(existing);
    write_atomic(path, &next, primary_valid)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn update_is_atomic_and_backed_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("userConfig.json");
        update(&p, |mut c| {
            c.insert("A".into(), json!(1));
            c
        })
        .expect("first");
        update(&p, |mut c| {
            c.insert("B".into(), json!(2));
            c
        })
        .expect("second");
        assert_eq!(fs::read_to_string(&p).expect("read"), r#"{"A":1,"B":2}"#);
        // The backup is the previous version, as in the old stack.
        assert_eq!(read(&sibling(&p, ".bak")).get("B"), None);
        fs::write(&p, "{broken").expect("corrupt");
        assert_eq!(read(&p).get("A"), Some(&json!(1)), "falls back to .bak");
        assert!(!sibling(&p, ".lock").exists());
        assert_eq!(ascii_json(r#"{"k":"é😀"}"#), r#"{"k":"\u00e9\ud83d\ude00"}"#);
    }
}
