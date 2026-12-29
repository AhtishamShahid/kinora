//! spaCy's rule-based `Tokenizer` (`spacy/tokenizer.pyx`), loaded from a
//! pipeline's `tokenizer` file: whitespace splitting, special cases
//! (tokenizer exceptions), prefix / suffix / infix / URL rules, and the
//! special-case phrase matcher that re-merges exceptions split by affix
//! rules (`faster_heuristics`).
//!
//! spaCy's per-process token cache is not reproduced: it only memoises the
//! result of tokenizing a span without special cases, which is the same
//! as tokenizing it again.

use std::collections::HashMap;

use anyhow::{Context, Result};
use fancy_regex::Regex;

use super::msgpack::Value;
use crate::py::py_isspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    /// `NORM` set by a tokenizer exception (`token.norm`), if any.
    pub norm: Option<String>,
    /// A single space follows the token (`token.whitespace_`).
    pub spacy: bool,
}

#[derive(Debug, Clone)]
struct Special {
    orth: String,
    norm: Option<String>,
}

pub struct Tokenizer {
    prefix: Option<Regex>,
    suffix: Option<Regex>,
    infix: Option<Regex>,
    url: Option<Regex>,
    specials: HashMap<String, Vec<Special>>,
    /// Special cases the affix rules would split, as the token texts the
    /// split produces, keyed by their first token.
    matcher: HashMap<String, Vec<(Vec<String>, String)>>,
}

/// Python `re` patterns as `fancy_regex` reads them.
fn compile(pattern: &str) -> Result<Regex> {
    // `(?u)` is Python's (default) Unicode flag; fancy-regex is Unicode-aware already.
    let pattern = pattern.strip_prefix("(?u)").unwrap_or(pattern);
    Regex::new(pattern).with_context(|| format!("compiling tokenizer pattern {pattern:.80}…"))
}

impl Tokenizer {
    pub fn from_msgpack(v: &Value) -> Result<Self> {
        let pattern = |key: &str| -> Result<Option<Regex>> {
            match v.get(key) {
                Some(Value::Str(p)) => compile(p).map(Some),
                _ => Ok(None),
            }
        };
        let mut tokenizer = Self {
            prefix: pattern("prefix_search")?,
            suffix: pattern("suffix_search")?,
            infix: pattern("infix_finditer")?,
            url: pattern("url_match")?,
            specials: HashMap::new(),
            matcher: HashMap::new(),
        };
        anyhow::ensure!(
            matches!(v.get("token_match"), None | Some(Value::Nil)),
            "tokenizer token_match is not supported"
        );
        anyhow::ensure!(
            !matches!(v.get("faster_heuristics"), Some(Value::Bool(false))),
            "tokenizer faster_heuristics=false is not supported"
        );
        let exceptions = v.get("exceptions").and_then(Value::as_map).context("tokenizer exceptions")?;
        // spaCy attribute ids: ORTH = 65, NORM = 67.
        for (chunk, substrings) in exceptions {
            let chunk = chunk.as_str().context("exception key")?.to_owned();
            let mut tokens = Vec::new();
            for spec in substrings.as_list().context("exception tokens")? {
                let mut orth = None;
                let mut norm = None;
                for (attr, value) in spec.as_map().context("exception token")? {
                    match attr.as_int() {
                        Some(65) => orth = value.as_str().map(str::to_owned),
                        Some(67) => norm = value.as_str().map(str::to_owned),
                        _ => anyhow::bail!("unsupported exception attribute in {chunk:?}"),
                    }
                }
                tokens.push(Special { orth: orth.context("exception token without ORTH")?, norm });
            }
            tokenizer.specials.insert(chunk, tokens);
        }
        let mut chunks: Vec<String> = tokenizer.specials.keys().cloned().collect();
        chunks.sort();
        for chunk in chunks {
            let needs_matcher = tokenizer.find_prefix(&chunk) > 0
                || tokenizer.find_suffix(&chunk) > 0
                || !tokenizer.find_infix(&chunk).is_empty()
                || chunk.contains(' ');
            if needs_matcher {
                let words: Vec<String> = tokenizer.tokenize_affixes(&chunk, false).into_iter().map(|t| t.text).collect();
                if let Some(first) = words.first() {
                    tokenizer.matcher.entry(first.clone()).or_default().push((words, chunk));
                }
            }
        }
        Ok(tokenizer)
    }

    fn find_prefix(&self, s: &str) -> usize {
        self.prefix.as_ref().and_then(|r| r.find(s).ok().flatten()).map_or(0, |m| m.end() - m.start())
    }

    fn find_suffix(&self, s: &str) -> usize {
        self.suffix.as_ref().and_then(|r| r.find(s).ok().flatten()).map_or(0, |m| m.end() - m.start())
    }

    fn find_infix(&self, s: &str) -> Vec<(usize, usize)> {
        let Some(r) = &self.infix else { return Vec::new() };
        #[expect(clippy::disallowed_methods, reason = "stops at the first error")]
        r.find_iter(s).map_while(Result::ok).map(|m| (m.start(), m.end())).collect()
    }

    fn url_match(&self, s: &str) -> bool {
        self.url.as_ref().is_some_and(|r| r.find(s).ok().flatten().is_some_and(|m| m.start() == 0))
    }

    /// `Tokenizer.__call__`.
    pub fn tokenize(&self, text: &str) -> Vec<Token> {
        let tokens = self.tokenize_affixes(text, true);
        self.apply_special_cases(tokens)
    }

    fn push_special(&self, key: &str, out: &mut Vec<Token>, with_special_cases: bool) -> bool {
        if !with_special_cases {
            return false;
        }
        let Some(special) = self.specials.get(key) else { return false };
        out.extend(special.iter().map(|s| Token { text: s.orth.clone(), norm: s.norm.clone(), spacy: false }));
        true
    }

    fn tokenize_affixes(&self, text: &str, with_special_cases: bool) -> Vec<Token> {
        let mut out: Vec<Token> = Vec::new();
        let Some(first) = text.chars().next() else { return out };
        let mut in_ws = py_isspace(first);
        let mut start = 0;
        for (i, c) in text.char_indices() {
            if py_isspace(c) != in_ws {
                if start < i {
                    let span = &text[start..i];
                    if !self.push_special(span, &mut out, with_special_cases) {
                        self.tokenize_span(span, &mut out, with_special_cases);
                    }
                }
                if c == ' ' {
                    if let Some(last) = out.last_mut() {
                        last.spacy = true;
                    }
                    start = i + 1;
                } else {
                    start = i;
                }
                in_ws = !in_ws;
            }
        }
        if start < text.len() {
            let span = &text[start..];
            if !self.push_special(span, &mut out, with_special_cases) {
                self.tokenize_span(span, &mut out, with_special_cases);
            }
            if let Some(last) = out.last_mut() {
                last.spacy = text.ends_with(' ') && !in_ws;
            }
        }
        out
    }

    /// `_tokenize`: `_split_affixes` then `_attach_tokens`.
    fn tokenize_span(&self, span: &str, out: &mut Vec<Token>, with_special_cases: bool) {
        let is_special = |s: &str| with_special_cases && self.specials.contains_key(s);
        let mut prefixes: Vec<&str> = Vec::new();
        let mut suffixes: Vec<&str> = Vec::new();
        let mut string = span;
        let mut last_size = usize::MAX;
        // Python compares lengths in code points; any change in the string changes both.
        while !string.is_empty() && string.len() != last_size {
            if is_special(string) {
                break;
            }
            last_size = string.len();
            let pre_len = self.find_prefix(string);
            let (prefix, minus_pre) = string.split_at(pre_len);
            if pre_len != 0 && !minus_pre.is_empty() && is_special(minus_pre) {
                string = minus_pre;
                prefixes.push(prefix);
                break;
            }
            let suf_len = self.find_suffix(minus_pre);
            let (minus_suf, suffix) = string.split_at(string.len() - suf_len);
            if suf_len != 0 && !minus_suf.is_empty() && is_special(minus_suf) {
                string = minus_suf;
                suffixes.push(suffix);
                break;
            }
            if pre_len != 0 && suf_len != 0 && pre_len + suf_len <= string.len() {
                string = &string[pre_len..string.len() - suf_len];
                prefixes.push(prefix);
                suffixes.push(suffix);
            } else if pre_len != 0 {
                string = minus_pre;
                prefixes.push(prefix);
            } else if suf_len != 0 {
                string = minus_suf;
                suffixes.push(suffix);
            }
        }
        let plain = |s: &str| Token { text: s.to_owned(), norm: None, spacy: false };
        out.extend(prefixes.iter().map(|p| plain(p)));
        if !string.is_empty() && !self.push_special(string, out, with_special_cases) {
            if self.url_match(string) {
                out.push(plain(string));
            } else {
                let matches = self.find_infix(string);
                if matches.is_empty() {
                    out.push(plain(string));
                } else {
                    let mut start = 0;
                    for (infix_start, infix_end) in matches {
                        if infix_start == 0 {
                            continue;
                        }
                        if infix_start != start {
                            out.push(plain(&string[start..infix_start]));
                        }
                        if infix_start != infix_end {
                            out.push(plain(&string[infix_start..infix_end]));
                        }
                        start = infix_end;
                    }
                    if start < string.len() {
                        out.push(plain(&string[start..]));
                    }
                }
            }
        }
        out.extend(suffixes.iter().rev().map(|s| plain(s)));
    }

    /// `_apply_special_cases`: find special cases split by the affix rules
    /// (phrase matcher on token texts), keep the longest non-overlapping
    /// ones, and replace each by the exception's tokens when the matched
    /// text (with its inner whitespace) is the exception itself.
    fn apply_special_cases(&self, tokens: Vec<Token>) -> Vec<Token> {
        if self.matcher.is_empty() {
            return tokens;
        }
        let mut matches: Vec<(usize, usize)> = Vec::new();
        for start in 0..tokens.len() {
            let Some(patterns) = self.matcher.get(&tokens[start].text) else { continue };
            for (words, _) in patterns {
                let end = start + words.len();
                if end <= tokens.len() && tokens[start..end].iter().zip(words).all(|(t, w)| &t.text == w) {
                    matches.push((start, end));
                }
            }
        }
        if matches.is_empty() {
            return tokens;
        }
        // len_start_cmp, then taken from the back: longest first, then leftmost.
        matches.sort_by(|a, b| (a.1 - a.0).cmp(&(b.1 - b.0)).then(b.0.cmp(&a.0)));
        let mut seen = vec![false; tokens.len()];
        let mut filtered = Vec::new();
        for &(start, end) in matches.iter().rev() {
            if !seen[start] && !seen[end - 1] {
                filtered.push((start, end));
            }
            for s in &mut seen[start..end] {
                *s = true;
            }
        }
        filtered.sort_by_key(|m| m.0);
        filtered.dedup_by_key(|m| m.0);
        let mut out = Vec::with_capacity(tokens.len());
        let mut i = 0;
        let mut next = filtered.into_iter().peekable();
        while i < tokens.len() {
            let Some(&(start, end)) = next.peek().filter(|m| m.0 == i) else {
                out.push(tokens[i].clone());
                i += 1;
                continue;
            };
            next.next();
            let mut text = String::new();
            for t in &tokens[start..end - 1] {
                text.push_str(&t.text);
                if t.spacy {
                    text.push(' ');
                }
            }
            text.push_str(&tokens[end - 1].text);
            if let Some(special) = self.specials.get(&text) {
                let n = out.len();
                out.extend(special.iter().map(|s| Token { text: s.orth.clone(), norm: s.norm.clone(), spacy: false }));
                if let Some(last) = out[n..].last_mut() {
                    last.spacy = tokens[end - 1].spacy;
                }
            } else {
                out.extend(tokens[start..end].iter().cloned());
            }
            i = end;
        }
        out
    }
}
