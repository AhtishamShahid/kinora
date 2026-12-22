//! `utils/latex_text.py`: `<latex>` tags in generated text to text runs.
//!
//! Python drives this with `html.parser.HTMLParser`; the tokenizer below
//! follows its rules for the inputs that matter here (tags, comments,
//! declarations, entity and character references), re-emitting everything
//! that is not a `<latex>` tag verbatim.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::text::casefold;

#[allow(clippy::unwrap_used)]
static START_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^<([a-zA-Z][^\t\n\r\f />\x00]*)(?:[\s/]*(?:(?:[^\s/>][^\s/=>]*)(?:\s*=+\s*(?:'[^']*'|"[^"]*"|[^'">\s]+))?)?\s*)*\s*(/?)>"#).unwrap()
});
#[allow(clippy::unwrap_used)]
static END_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^</\s*([a-zA-Z][^\t\n\r\f />\x00]*)[^>]*>").unwrap());
#[allow(clippy::unwrap_used)]
static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^&([a-zA-Z][-.a-zA-Z0-9]*)[^a-zA-Z0-9]").unwrap());
#[allow(clippy::unwrap_used)]
static CHARREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^&#(?:[0-9]+|[xX][0-9a-fA-F]+)[^0-9a-fA-F]").unwrap());
#[allow(clippy::unwrap_used)]
static BOLD: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"(?<!\\)\*\*").unwrap());

fn is_latex(run: &Map<String, Value>) -> bool {
    run.get("type").and_then(Value::as_str) == Some("latex")
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `normalize_latex`.
#[must_use]
pub fn normalize_latex(value: &str) -> String {
    let n = value.trim();
    let len = n.chars().count();
    if len > 4 && ((n.starts_with("$$") && n.ends_with("$$")) || (n.starts_with(r"\[") && n.ends_with(r"\]"))) {
        return take_chars(n[2..n.len() - 2].trim(), 4000);
    }
    take_chars(n, 4000)
}

struct Parser {
    runs: Vec<Map<String, Value>>,
    buffer: String,
    in_latex: bool,
    saw_latex: bool,
    invalid: bool,
}

impl Parser {
    fn flush(&mut self) {
        let content = std::mem::take(&mut self.buffer);
        if content.is_empty() {
            return;
        }
        let mut run = Map::new();
        if self.in_latex {
            let latex = normalize_latex(&content);
            if latex.is_empty() {
                self.invalid = true;
                return;
            }
            run.insert("type".into(), json!("latex"));
            run.insert("latex".into(), json!(latex));
        } else {
            run.insert("text".into(), json!(content));
        }
        if let Some(last) = self.runs.last_mut()
            && is_latex(last) == is_latex(&run)
        {
            let key = if is_latex(&run) { "latex" } else { "text" };
            let joined = format!("{}{}", last[key].as_str().unwrap_or(""), run[key].as_str().unwrap_or(""));
            last.insert(key.into(), json!(joined));
        } else {
            self.runs.push(run);
        }
    }

    fn start(&mut self, tag: &str, raw: &str) {
        if casefold(tag) != "latex" {
            self.buffer.push_str(raw);
            return;
        }
        if self.in_latex {
            self.invalid = true;
            return;
        }
        self.flush();
        self.in_latex = true;
        self.saw_latex = true;
    }

    fn end(&mut self, tag: &str) {
        if casefold(tag) != "latex" {
            self.buffer.push_str("</");
            self.buffer.push_str(tag);
            self.buffer.push('>');
            return;
        }
        if !self.in_latex {
            self.invalid = true;
            return;
        }
        self.flush();
        self.in_latex = false;
    }

    fn feed(&mut self, text: &str) {
        let mut i = 0;
        while i < text.len() {
            let rest = &text[i..];
            let Some(off) = rest.find(['<', '&']) else {
                self.buffer.push_str(rest);
                break;
            };
            self.buffer.push_str(&rest[..off]);
            i += off;
            let rest = &text[i..];
            if rest.starts_with('<') {
                if let Some(c) = START_TAG.captures(rest) {
                    let raw = c.get(0).map_or("", |m| m.as_str());
                    let tag = c[1].to_lowercase();
                    if c.get(2).is_some_and(|m| m.as_str() == "/") {
                        self.buffer.push_str(raw);
                    } else {
                        self.start(&tag, raw);
                    }
                    i += raw.len();
                } else if let Some(c) = END_TAG.captures(rest) {
                    let raw_len = c.get(0).map_or(0, |m| m.len());
                    let tag = c[1].to_lowercase();
                    self.end(&tag);
                    i += raw_len;
                } else if let Some(body) = rest.strip_prefix("<!--") {
                    if let Some(e) = body.find("-->") {
                        self.buffer.push_str(&rest[..4 + e + 3]);
                        i += 4 + e + 3;
                    } else {
                        self.buffer.push_str(rest);
                        break;
                    }
                } else if rest.starts_with("<!") || rest.starts_with("<?") {
                    if let Some(e) = rest.find('>') {
                        self.buffer.push_str(&rest[..=e]);
                        i += e + 1;
                    } else {
                        self.buffer.push_str(rest);
                        break;
                    }
                } else {
                    self.buffer.push('<');
                    i += 1;
                }
            } else if let Some(m) = CHARREF.find(rest).or_else(|| ENTITY.find(rest)) {
                let s = m.as_str();
                let last = s.chars().last().unwrap_or(' ');
                if last == ';' {
                    self.buffer.push_str(s);
                    i += s.len();
                } else {
                    let body = &s[..s.len() - last.len_utf8()];
                    self.buffer.push_str(body);
                    i += body.len();
                }
            } else {
                self.buffer.push('&');
                i += 1;
            }
        }
    }
}

/// `parse_latex_tags`: the runs, or `None` without valid `<latex>` tags.
#[must_use]
pub fn parse_latex_tags(value: &str) -> Option<Vec<Map<String, Value>>> {
    if !casefold(value).contains("latex") {
        return None;
    }
    let mut p = Parser { runs: Vec::new(), buffer: String::new(), in_latex: false, saw_latex: false, invalid: false };
    p.feed(value);
    if p.in_latex {
        p.invalid = true;
    }
    p.flush();
    if p.invalid || !p.saw_latex { None } else { Some(p.runs) }
}

fn apply_fallback_font(run: &mut Map<String, Value>, fallback: Option<&Value>) {
    if let Some(f @ Value::Object(_)) = fallback
        && !run.get("font").is_some_and(Value::is_object)
    {
        run.insert("font".into(), f.clone());
    }
}

fn apply_bold(run: &mut Map<String, Value>) {
    if !run.get("font").is_some_and(Value::is_object) {
        run.insert("font".into(), json!({}));
    }
    if let Some(Value::Object(f)) = run.get_mut("font") {
        f.insert("bold".into(), json!(true));
    }
}

fn replace_single_run(template: Option<&Map<String, Value>>, value: &str, fallback: Option<&Value>, bold: bool) -> Value {
    let mut run = template.cloned().unwrap_or_default();
    apply_fallback_font(&mut run, fallback);
    if is_latex(&run) {
        run.insert("latex".into(), json!(normalize_latex(value)));
        run.remove("text");
    } else {
        run.insert("text".into(), json!(value));
    }
    if bold {
        apply_bold(&mut run);
    }
    Value::Object(run)
}

fn build_parsed_run(parsed: &Map<String, Value>, template: Option<&Map<String, Value>>, fallback: Option<&Value>) -> Value {
    let mut run = template.cloned().unwrap_or_default();
    apply_fallback_font(&mut run, fallback);
    if is_latex(parsed) {
        let was = is_latex(&run);
        run.insert("type".into(), json!("latex"));
        run.insert("latex".into(), parsed["latex"].clone());
        run.remove("text");
        if !was {
            run.insert("display_mode".into(), json!(false));
        }
    } else {
        run.remove("type");
        run.remove("latex");
        run.remove("display_mode");
        run.insert("text".into(), parsed["text"].clone());
    }
    if parsed.get("_bold") == Some(&json!(true)) {
        apply_bold(&mut run);
    }
    Value::Object(run)
}

fn text_of(run: &Map<String, Value>, key: &str) -> String {
    run.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Byte offsets of unescaped `**` markers.
fn bold_markers(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Ok(Some(m)) = BOLD.find_from_pos(text, pos) {
        out.push((m.start(), m.end()));
        pos = m.end();
    }
    out
}

fn pair_has_content(runs: &[Map<String, Value>], open: (usize, usize), close: (usize, usize)) -> bool {
    if open.0 == close.0 {
        let t = text_of(&runs[open.0], "text");
        return t.get(open.1 + 2..close.1).is_some_and(|s| !s.trim().is_empty());
    }
    let first = text_of(&runs[open.0], "text");
    let mut content = first.get(open.1 + 2..).unwrap_or("").to_owned();
    for r in &runs[open.0 + 1..close.0] {
        content.push_str(&if is_latex(r) { text_of(r, "latex") } else { text_of(r, "text") });
    }
    content.push_str(text_of(&runs[close.0], "text").get(..close.1).unwrap_or(""));
    !content.trim().is_empty()
}

fn with_meta(run: &Map<String, Value>, index: usize, bold: Option<bool>) -> Map<String, Value> {
    let mut r = run.clone();
    r.insert("_source_index".into(), json!(index));
    if let Some(b) = bold {
        r.insert("_bold".into(), json!(b));
    }
    r
}

fn parse_markdown_bold(runs: &[Map<String, Value>], original: &str) -> Vec<Map<String, Value>> {
    let mut locations = Vec::new();
    for (ri, r) in runs.iter().enumerate() {
        if is_latex(r) {
            continue;
        }
        locations.extend(bold_markers(&text_of(r, "text")).into_iter().map(|(s, _)| (ri, s)));
    }
    let mut active = std::collections::HashSet::new();
    let mut i = 0;
    while i + 1 < locations.len() {
        if pair_has_content(runs, locations[i], locations[i + 1]) {
            active.insert(locations[i]);
            active.insert(locations[i + 1]);
        }
        i += 2;
    }
    if locations.len() == 1 && original.starts_with("**") && original.chars().count() > 2 {
        active.insert(locations[0]);
    }
    if active.is_empty() {
        return runs.iter().enumerate().map(|(i, r)| with_meta(r, i, None)).collect();
    }
    let mut out = Vec::new();
    let mut bold = false;
    for (ri, r) in runs.iter().enumerate() {
        if is_latex(r) {
            out.push(with_meta(r, ri, Some(bold)));
            continue;
        }
        let text = text_of(r, "text");
        let mut cursor = 0;
        for (s, e) in bold_markers(&text) {
            if !active.contains(&(ri, s)) {
                continue;
            }
            if s > cursor {
                out.push(with_meta(&Map::from_iter([("text".to_owned(), json!(&text[cursor..s]))]), ri, Some(bold)));
            }
            bold = !bold;
            cursor = e;
        }
        if cursor < text.len() {
            out.push(with_meta(&Map::from_iter([("text".to_owned(), json!(&text[cursor..]))]), ri, Some(bold)));
        }
    }
    out
}

fn matching_template<'a>(templates: &[&'a Map<String, Value>], parsed: &Map<String, Value>, index: usize) -> Option<&'a Map<String, Value>> {
    if index < templates.len() && is_latex(templates[index]) == is_latex(parsed) {
        return Some(templates[index]);
    }
    if let Some(t) = templates.iter().find(|t| is_latex(t) == is_latex(parsed)) {
        return Some(t);
    }
    if index < templates.len() {
        return Some(templates[index]);
    }
    templates.first().copied()
}

/// `replace_text_runs`.
#[must_use]
pub fn replace_text_runs(existing: Option<&Value>, value: &str, fallback_font: Option<&Value>, parse_bold: bool) -> Vec<Value> {
    let templates: Vec<&Map<String, Value>> = match existing {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    let Some(parsed) = parse_latex_tags(value) else {
        let plain = vec![Map::from_iter([("text".to_owned(), json!(value))])];
        let expanded = if parse_bold { parse_markdown_bold(&plain, value) } else { plain };
        return expanded
            .iter()
            .map(|r| replace_single_run(templates.first().copied(), &text_of(r, "text"), fallback_font, r.get("_bold") == Some(&json!(true))))
            .collect();
    };
    let expanded = if parse_bold {
        parse_markdown_bold(&parsed, value)
    } else {
        parsed.iter().enumerate().map(|(i, r)| with_meta(r, i, None)).collect()
    };
    expanded
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let idx = r.get("_source_index").and_then(Value::as_u64).map_or(i, |v| usize::try_from(v).unwrap_or(i));
            build_parsed_run(r, matching_template(&templates, r, idx), fallback_font)
        })
        .collect()
}

/// `text_runs_to_tagged_text`.
#[must_use]
pub fn text_runs_to_tagged_text(runs: &Value) -> String {
    let Some(runs) = runs.as_array() else { return String::new() };
    let mut out = String::new();
    for r in runs.iter().filter_map(Value::as_object) {
        let get = |k: &str| match r.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(v) if !crate::llm::utils::py_truthy(v) => String::new(),
            Some(v) => crate::llm::utils::py_str(v),
        };
        if is_latex(r) {
            out.push_str("<latex>");
            out.push_str(&get("latex"));
            out.push_str("</latex>");
        } else {
            out.push_str(&get("text"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latex_runs() {
        let runs = parse_latex_tags("Area <latex>\\pi r^2</latex>.").expect("runs");
        assert_eq!(Value::Array(runs.into_iter().map(Value::Object).collect()), json!([{"text": "Area "}, {"type": "latex", "latex": "\\pi r^2"}, {"text": "."}]));
        assert!(parse_latex_tags("plain").is_none());
        assert!(parse_latex_tags("</latex>").is_none());
    }

    #[test]
    fn bold_runs() {
        let r = replace_text_runs(None, "**Bold** rest", None, true);
        assert_eq!(Value::Array(r), json!([{"text": "Bold", "font": {"bold": true}}, {"text": " rest"}]));
    }
}
