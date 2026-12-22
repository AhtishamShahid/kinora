//! Outbound-request diffing: the LLM and third-party requests a stack made
//! while running each scenario, compared with the old stack's recording.
//!
//! The mock appends every request to `requests.jsonl` (LLM) and
//! `ext-requests.jsonl` (third-party hosts). `run --rec-dir` writes
//! `marks.jsonl` next to them: one line per scenario with the line ranges
//! (`[start, end)`) that scenario produced. The goldens keep the same file
//! as `request-marks.jsonl` beside `llm-requests.jsonl`/`ext-requests.jsonl`.
//!
//! Requests are compared per scenario as multisets (concurrent requests can
//! arrive in any order) after masking: `seq` is dropped, the snapshot masks
//! apply, object keys are sorted, mock-assigned ids and calendar dates are
//! masked, and the `--redact` literals are replaced as in snapshots.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::{Value, json};

use crate::mask;

pub const LLM_FILE: &str = "requests.jsonl";
pub const EXT_FILE: &str = "ext-requests.jsonl";
pub const MARKS_FILE: &str = "marks.jsonl";
pub const GOLDEN_LLM_FILE: &str = "llm-requests.jsonl";
pub const GOLDEN_MARKS_FILE: &str = "request-marks.jsonl";

/// Request-only volatility on top of the snapshot masks.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        // Ids the mock derives from its global request counter.
        (r"\b(chatcmpl-mock-|resp_mock_|msg_|fc_|call_)\d+(_\d+)?\b", "${1}<seq>"),
        // Random probe suffixes (`__presenton_auth_check_<uuid4 hex>`).
        (r"_[0-9a-f]{32}\b", "_<hex32>"),
        // Dates in prompts ("current date").
        (r"\b\d{4}-\d{2}-\d{2}\b", "<date>"),
    ]
    .into_iter()
    .map(|(re, rep)| (Regex::new(re).expect("static regex"), rep))
    .collect()
});

fn mask_value(v: &Value) -> Value {
    match mask::mask(v) {
        Value::String(s) => {
            let mut out = s;
            for (re, rep) in RULES.iter() {
                out = re.replace_all(&out, *rep).into_owned();
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(mask_value).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), mask_value(x))).collect()),
        other => other,
    }
}

fn count_lines(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |s| s.lines().count())
}

/// Line counts of the two recordings in `dir`.
#[must_use]
pub fn counts(dir: &Path) -> (usize, usize) {
    (count_lines(&dir.join(LLM_FILE)), count_lines(&dir.join(EXT_FILE)))
}

/// Append a scenario's request ranges to `<dir>/marks.jsonl`.
pub fn write_mark(dir: &Path, scenario: &str, start: (usize, usize), end: (usize, usize)) -> Result<()> {
    use std::io::Write as _;
    let line = json!({ "scenario": scenario, "llm": [start.0, end.0], "ext": [start.1, end.1] });
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(MARKS_FILE))?;
    writeln!(f, "{line}")?;
    Ok(())
}

/// `[start, end)` line ranges of (LLM, ext) requests.
type Ranges = ((usize, usize), (usize, usize));

struct Recording {
    llm: Vec<String>,
    ext: Vec<String>,
    marks: BTreeMap<String, Ranges>,
}

fn range(v: &Value, key: &str) -> Option<(usize, usize)> {
    let a = v.get(key)?.as_array()?;
    Some((usize::try_from(a.first()?.as_u64()?).ok()?, usize::try_from(a.get(1)?.as_u64()?).ok()?))
}

fn load(dir: &Path, llm_file: &str, marks_file: &str, redact: &[(String, String)]) -> Result<Recording> {
    let read = |name: &str| -> Vec<String> {
        let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        text.lines()
            .map(|l| {
                let mut l = l.to_owned();
                for (token, literal) in redact {
                    l = l.replace(literal.as_str(), token);
                }
                l
            })
            .collect()
    };
    let mut marks = BTreeMap::new();
    for line in read(marks_file) {
        let v: Value = serde_json::from_str(&line).with_context(|| format!("bad mark in {}: {line}", dir.display()))?;
        let name = v.get("scenario").and_then(Value::as_str).unwrap_or_default().to_owned();
        if let (Some(l), Some(e)) = (range(&v, "llm"), range(&v, "ext")) {
            marks.insert(name, (l, e));
        }
    }
    Ok(Recording { llm: read(llm_file), ext: read(EXT_FILE), marks })
}

/// The masked, canonical form of each request line in `[start, end)`.
fn slice(lines: &[String], (start, end): (usize, usize)) -> Vec<String> {
    let mut out: Vec<String> = lines
        .get(start..end.min(lines.len()))
        .unwrap_or_default()
        .iter()
        .map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap_or_else(|_| Value::String(l.clone()));
            if let Value::Object(o) = &mut v {
                o.remove("seq");
            }
            serde_json::to_string(&mask_value(&v)).unwrap_or_default()
        })
        .collect();
    out.sort();
    out
}

/// Multiset difference: (only in golden, only in actual).
fn difference(golden: &[String], actual: &[String]) -> (Vec<String>, Vec<String>) {
    let mut only_actual: Vec<String> = actual.to_vec();
    let mut only_golden = Vec::new();
    for g in golden {
        match only_actual.iter().position(|a| a == g) {
            Some(i) => {
                only_actual.remove(i);
            }
            None => only_golden.push(g.clone()),
        }
    }
    (only_golden, only_actual)
}

fn pretty(line: &str) -> String {
    let s = serde_json::from_str::<Value>(line).map_or_else(|_| line.to_owned(), |v| serde_json::to_string_pretty(&v).unwrap_or_default());
    s.lines().map(|l| format!("      {l}")).collect::<Vec<_>>().join("\n")
}

/// `reqdiff`: compare the requests of `scenarios` (default: every scenario
/// with marks on both sides).
pub fn reqdiff(golden_dir: &Path, actual_dir: &Path, redact: &[String], scenarios: &[String]) -> Result<()> {
    let redact: Vec<(String, String)> = redact
        .iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (format!("<{k}>"), v.to_owned())))
        .collect();
    let golden = load(golden_dir, GOLDEN_LLM_FILE, GOLDEN_MARKS_FILE, &[])?;
    let actual = load(actual_dir, LLM_FILE, MARKS_FILE, &redact)?;
    let names: Vec<String> = if scenarios.is_empty() { actual.marks.keys().cloned().collect() } else { scenarios.to_vec() };
    let mut differing = 0;
    for name in &names {
        let Some((a_llm, a_ext)) = actual.marks.get(name) else {
            println!("requests {name}: not recorded in this run");
            differing += 1;
            continue;
        };
        let Some((g_llm, g_ext)) = golden.marks.get(name) else {
            println!("requests {name}: skipped (no golden attribution in {GOLDEN_MARKS_FILE})");
            continue;
        };
        let mut lines = Vec::new();
        for (kind, g_lines, a_lines, g_range, a_range) in
            [("llm", &golden.llm, &actual.llm, g_llm, a_llm), ("ext", &golden.ext, &actual.ext, g_ext, a_ext)]
        {
            let (g, a) = (slice(g_lines, *g_range), slice(a_lines, *a_range));
            let (missing, extra) = difference(&g, &a);
            for m in &missing {
                lines.push(format!("  - {kind} request missing (golden):\n{}", pretty(m)));
            }
            for e in &extra {
                lines.push(format!("  + {kind} request not in golden:\n{}", pretty(e)));
            }
        }
        let (n_llm, n_ext) = (a_llm.1 - a_llm.0, a_ext.1 - a_ext.0);
        if lines.is_empty() {
            println!("requests {name}: identical ({n_llm} llm, {n_ext} ext)");
        } else {
            differing += 1;
            println!("requests {name}: DIFF");
            for l in lines {
                println!("{l}");
            }
        }
    }
    if differing > 0 {
        bail!("{differing} scenario(s) made different outbound requests");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_and_multiset() {
        let v = json!({"seq": 3, "body": {"id": "call_12_0", "date": "Today is 2026-01-02.", "b": 1, "a": 2}});
        let masked = serde_json::to_string(&mask_value(&v)).expect("json");
        assert_eq!(masked, r#"{"body":{"a":2,"b":1,"date":"Today is <date>.","id":"call_<seq>"},"seq":3}"#);
        let (g, a) = difference(&["x".into(), "y".into()], &["y".into(), "z".into()]);
        assert_eq!((g, a), (vec!["x".to_owned()], vec!["z".to_owned()]));
    }
}
