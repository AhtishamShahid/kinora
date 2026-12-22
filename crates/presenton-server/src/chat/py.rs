//! Small Python-compatibility helpers the chat port needs: code-point string
//! slicing, `str.split()` whitespace, `json.dumps` text, pydantic's
//! `input_value` repr and the `json.JSONDecodeError` messages of CPython 3.11.

use serde_json::Value;

/// `json.dumps(v, ensure_ascii=False)`.
#[must_use]
pub fn dumps(v: &Value) -> String {
    presenton_llm::pyjson::dumps_unicode(v)
}

/// `json.dumps(v)` (ASCII escapes).
#[must_use]
pub fn dumps_ascii(v: &Value) -> String {
    presenton_llm::pyjson::dumps(v)
}

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)`.
#[must_use]
pub fn dumps_sorted(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&m[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    dumps(&sort(v))
}

/// `len(s)` in code points.
#[must_use]
pub fn len(s: &str) -> usize {
    s.chars().count()
}

/// `s[start:end]` in code points (clamped like Python).
#[must_use]
pub fn slice(s: &str, start: usize, end: usize) -> String {
    if end <= start {
        return String::new();
    }
    s.chars().skip(start).take(end - start).collect()
}

/// `s[:n]`.
#[must_use]
pub fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `str.isspace()` for one character.
#[must_use]
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `" ".join(s.split())`.
#[must_use]
pub fn squash_ws(s: &str) -> String {
    s.split(is_space).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `s.strip()`.
#[must_use]
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `s.strip(chars)`.
#[must_use]
pub fn strip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

/// `s.find(sub)` in code points.
#[must_use]
pub fn find(s: &str, sub: &str) -> Option<usize> {
    s.find(sub).map(|b| s[..b].chars().count())
}

/// pydantic's `input_value`: the repr, cut to `first 25 ... last 24`
/// code points when longer than 50.
#[must_use]
pub fn input_repr(v: &Value) -> String {
    let r = crate::llm::utils::py_repr(v);
    let n = r.chars().count();
    if n <= 50 {
        return r;
    }
    let head: String = r.chars().take(25).collect();
    let tail: String = r.chars().skip(n - 24).collect();
    format!("{head}...{tail}")
}

/// Python type name of a JSON value.
#[must_use]
pub fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `str(json.JSONDecodeError)` of `json.loads(text)`, or `None` when the
/// text parses (CPython 3.11 scanner).
#[must_use]
pub fn json_error(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut p = JsonScan { s: &chars };
    let err = match p.value(p.ws(0)) {
        Ok(end) => {
            let end = p.ws(end);
            if end == chars.len() {
                return None;
            }
            ("Extra data", end)
        }
        Err(e) => e,
    };
    let (msg, pos) = err;
    let lineno = chars[..pos].iter().filter(|c| **c == '\n').count() + 1;
    let colno = match chars[..pos].iter().rposition(|c| *c == '\n') {
        Some(nl) => pos - nl,
        None => pos + 1,
    };
    Some(format!("{msg}: line {lineno} column {colno} (char {pos})"))
}

type ScanResult = Result<usize, (&'static str, usize)>;

struct JsonScan<'a> {
    s: &'a [char],
}

impl JsonScan<'_> {
    fn ws(&self, mut i: usize) -> usize {
        while i < self.s.len() && matches!(self.s[i], ' ' | '\t' | '\n' | '\r') {
            i += 1;
        }
        i
    }

    fn at(&self, i: usize) -> Option<char> {
        self.s.get(i).copied()
    }

    fn starts(&self, i: usize, lit: &str) -> bool {
        lit.chars().enumerate().all(|(k, c)| self.at(i + k) == Some(c))
    }

    fn value(&mut self, i: usize) -> ScanResult {
        match self.at(i) {
            Some('"') => self.string(i + 1),
            Some('{') => self.object(i + 1),
            Some('[') => self.array(i + 1),
            Some('n') if self.starts(i, "null") => Ok(i + 4),
            Some('t') if self.starts(i, "true") => Ok(i + 4),
            Some('f') if self.starts(i, "false") => Ok(i + 5),
            Some('N') if self.starts(i, "NaN") => Ok(i + 3),
            Some('I') if self.starts(i, "Infinity") => Ok(i + 8),
            Some('-') if self.starts(i, "-Infinity") => Ok(i + 9),
            Some(c) if c == '-' || c.is_ascii_digit() => self.number(i).ok_or(("Expecting value", i)),
            _ => Err(("Expecting value", i)),
        }
    }

    fn number(&self, start: usize) -> Option<usize> {
        let mut i = start;
        if self.at(i) == Some('-') {
            i += 1;
        }
        match self.at(i) {
            Some('0') => i += 1,
            Some(c) if c.is_ascii_digit() => {
                while self.at(i).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                }
            }
            _ => return None,
        }
        if self.at(i) == Some('.') && self.at(i + 1).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
            while self.at(i).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
            }
        }
        if matches!(self.at(i), Some('e' | 'E')) {
            let mut j = i + 1;
            if matches!(self.at(j), Some('+' | '-')) {
                j += 1;
            }
            if self.at(j).is_some_and(|c| c.is_ascii_digit()) {
                while self.at(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                i = j;
            }
        }
        Some(i)
    }

    /// `i` is just past the opening quote.
    fn string(&self, i: usize) -> ScanResult {
        let begin = i - 1;
        let mut i = i;
        loop {
            let Some(c) = self.at(i) else { return Err(("Unterminated string starting at", begin)) };
            match c {
                '"' => return Ok(i + 1),
                '\\' => {
                    let Some(e) = self.at(i + 1) else { return Err(("Unterminated string starting at", begin)) };
                    if e == 'u' {
                        let hex: String = (0..4).filter_map(|k| self.at(i + 2 + k)).collect();
                        if hex.chars().count() != 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                            return Err(("Invalid \\uXXXX escape", i + 1));
                        }
                        i += 6;
                    } else if "\"\\/bfnrt".contains(e) {
                        i += 2;
                    } else {
                        return Err(("Invalid \\escape", i));
                    }
                }
                c if (c as u32) < 0x20 => return Err(("Invalid control character at", i)),
                _ => i += 1,
            }
        }
    }

    fn object(&mut self, i: usize) -> ScanResult {
        let mut i = self.ws(i);
        if self.at(i) == Some('}') {
            return Ok(i + 1);
        }
        loop {
            if self.at(i) != Some('"') {
                return Err(("Expecting property name enclosed in double quotes", i));
            }
            i = self.string(i + 1)?;
            i = self.ws(i);
            if self.at(i) != Some(':') {
                return Err(("Expecting ':' delimiter", i));
            }
            i = self.ws(i + 1);
            i = self.value(i)?;
            i = self.ws(i);
            match self.at(i) {
                Some('}') => return Ok(i + 1),
                Some(',') => i = self.ws(i + 1),
                _ => return Err(("Expecting ',' delimiter", i)),
            }
        }
    }

    fn array(&mut self, i: usize) -> ScanResult {
        let mut i = self.ws(i);
        if self.at(i) == Some(']') {
            return Ok(i + 1);
        }
        loop {
            i = self.value(i)?;
            i = self.ws(i);
            match self.at(i) {
                Some(']') => return Ok(i + 1),
                Some(',') => i = self.ws(i + 1),
                _ => return Err(("Expecting ',' delimiter", i)),
            }
        }
    }
}

/// `dirtyjson.loads(text)` falling back to `json.loads(text)`: the parsed
/// value, or the `str()` of the `json.loads` error.
pub fn loads_lenient(text: &str) -> Result<Value, String> {
    if let Some(v) = crate::llm::utils::dirtyjson::loads(text) {
        return Ok(v);
    }
    match serde_json::from_str::<Value>(text) {
        Ok(v) => Ok(v),
        Err(_) => Err(json_error(text).unwrap_or_else(|| "Expecting value: line 1 column 1 (char 0)".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_errors_match_cpython() {
        assert_eq!(json_error("{bad").as_deref(), Some("Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"));
        assert_eq!(json_error("").as_deref(), Some("Expecting value: line 1 column 1 (char 0)"));
        assert_eq!(json_error("[1, 2] x").as_deref(), Some("Extra data: line 1 column 8 (char 7)"));
        assert_eq!(json_error("{\"a\" 1}").as_deref(), Some("Expecting ':' delimiter: line 1 column 6 (char 5)"));
        assert_eq!(json_error("{\"a\": 1,}").as_deref(), Some("Expecting property name enclosed in double quotes: line 1 column 9 (char 8)"));
        assert_eq!(json_error("\n\"abc").as_deref(), Some("Unterminated string starting at: line 2 column 1 (char 1)"));
        assert_eq!(json_error("{\"a\": 1}"), None);
    }

    #[test]
    fn input_repr_truncates() {
        let v = serde_json::json!([1, 2, {"a": "b".repeat(80)}]);
        assert_eq!(input_repr(&v), "[1, 2, {'a': 'bbbbbbbbbbb...bbbbbbbbbbbbbbbbbbbbb'}]");
    }
}
