//! JavaScript semantics the LiteParse port depends on for byte-identical
//! output: V8's `Array.prototype.sort` (TimSort, observable with the
//! non-transitive comparators LiteParse uses), `Math.round/min/max`, number
//! to property-key conversion and object key order, UTF-16 string lengths and
//! the ECMAScript whitespace set.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp, clippy::many_single_char_names)]

/// `Math.round`: half rounds toward +∞.
#[must_use]
pub fn round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `Math.max(a, b)` (NaN wins).
#[must_use]
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b || (a == 0.0 && b == 0.0 && a.is_sign_positive()) {
        a
    } else {
        b
    }
}

/// `Math.min(a, b)` (NaN wins).
#[must_use]
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b || (a == 0.0 && b == 0.0 && a.is_sign_negative()) {
        a
    } else {
        b
    }
}

/// `Math.max(...values)` (`-Infinity` for none).
pub fn max_of(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(f64::NEG_INFINITY, max)
}

/// `Math.min(...values)` (`Infinity` for none).
pub fn min_of(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(f64::INFINITY, min)
}

/// ECMAScript `WhiteSpace` + `LineTerminator` (`/\s/`, `trim`).
#[must_use]
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{b}'
            | '\u{c}'
            | '\r'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

#[must_use]
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

#[must_use]
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// `str.length` (UTF-16 code units).
#[must_use]
pub fn len16(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `str.length` as a JS number.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn len16f(s: &str) -> f64 {
    len16(s) as f64
}

/// Byte offset of UTF-16 index `idx` (clamped; a split surrogate pair rounds up).
#[must_use]
pub fn byte_at16(s: &str, idx: usize) -> usize {
    let mut units = 0;
    for (b, c) in s.char_indices() {
        if units >= idx {
            return b;
        }
        units += c.len_utf16();
    }
    s.len()
}

/// `str.slice(start)` for a non-negative UTF-16 index.
#[must_use]
pub fn slice_from16(s: &str, start: usize) -> &str {
    &s[byte_at16(s, start)..]
}

/// `" ".repeat(n)` (`n` truncated; NaN and negatives give "").
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn spaces(n: f64) -> String {
    if n.is_nan() || n < 1.0 {
        return String::new();
    }
    " ".repeat(n.trunc().min(1e9) as usize)
}

/// `String(number)`: the property key a number becomes.
#[must_use]
pub fn num_key(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x == 0.0 {
        return "0".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let a = x.abs();
    if (1e-7..1e21).contains(&a) {
        return format!("{x}");
    }
    // Exponent form: shortest round-trip digits, JS layout (`1e+21`, `1.5e-7`).
    let s = format!("{x:e}");
    match s.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
        _ => s,
    }
}

/// `parseFloat(key)` for keys produced by [`num_key`].
#[must_use]
pub fn parse_float(s: &str) -> f64 {
    match s {
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => s.parse().unwrap_or(f64::NAN),
    }
}

/// `parseInt(key)` (radix 10) for keys produced by [`num_key`].
#[must_use]
pub fn parse_int(s: &str) -> f64 {
    let t = trim(s);
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return f64::NAN;
    }
    let v: f64 = digits[..end].parse().unwrap_or(f64::NAN);
    if neg { -v } else { v }
}

/// Whether a property key is an array index (iterated first, ascending).
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|&n| n != u32::MAX)
}

/// A plain JS object used as a map: keys iterate integer-like ascending,
/// then the rest in insertion order.
#[derive(Debug, Clone)]
pub struct Obj<V> {
    entries: Vec<(String, V)>,
}

impl<V> Default for Obj<V> {
    fn default() -> Self {
        Self { entries: Vec::new() }
    }
}

impl<V> Obj<V> {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn pos(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(k, _)| k == key)
    }

    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.pos(key).is_some()
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&V> {
        self.pos(key).map(|i| &self.entries[i].1)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.pos(key).map(|i| &mut self.entries[i].1)
    }

    pub fn set(&mut self, key: String, value: V) {
        match self.pos(&key) {
            Some(i) => self.entries[i].1 = value,
            None => self.entries.push((key, value)),
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<V> {
        self.pos(key).map(|i| self.entries.remove(i).1)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `Object.keys(obj)` / `for (k in obj)` order.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        let mut idx: Vec<(u32, &str)> = Vec::new();
        let mut rest: Vec<&str> = Vec::new();
        for (k, _) in &self.entries {
            match array_index(k) {
                Some(n) => idx.push((n, k)),
                None => rest.push(k),
            }
        }
        idx.sort_by_key(|(n, _)| *n);
        idx.into_iter().map(|(_, k)| k.to_owned()).chain(rest.into_iter().map(str::to_owned)).collect()
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, v)| v)
    }
}

impl<V: Default> Obj<V> {
    /// `obj[key] ||= default` (for array-valued entries).
    pub fn entry(&mut self, key: String) -> &mut V {
        let i = if let Some(i) = self.pos(&key) {
            i
        } else {
            self.entries.push((key, V::default()));
            self.entries.len() - 1
        };
        &mut self.entries[i].1
    }
}

const MIN_GALLOP: usize = 7;

/// `array.sort(comparefn)` exactly as V8 runs it (TimSort): `cmp(a, b) < 0`
/// means `a` sorts first; NaN results behave as in V8.
pub fn sort_by<T: Clone>(v: &mut [T], mut cmp: impl FnMut(&T, &T) -> f64) {
    let n = v.len();
    if n < 2 {
        return;
    }
    let mut s = Sorter { min_gallop: MIN_GALLOP, runs: Vec::new() };
    let min_run = {
        let (mut m, mut r) = (n, 0);
        while m >= 64 {
            r |= m & 1;
            m >>= 1;
        }
        m + r
    };
    let mut low = 0;
    let mut remaining = n;
    while remaining != 0 {
        let mut run = count_and_make_run(v, low, low + remaining, &mut cmp);
        if run < min_run {
            let forced = min_run.min(remaining);
            binary_insertion_sort(v, low, low + run, low + forced, &mut cmp);
            run = forced;
        }
        s.runs.push((low, run));
        s.merge_collapse(v, &mut cmp);
        low += run;
        remaining -= run;
    }
    s.merge_force_collapse(v, &mut cmp);
}

fn count_and_make_run<T: Clone>(v: &mut [T], low_arg: usize, high: usize, cmp: &mut impl FnMut(&T, &T) -> f64) -> usize {
    let low = low_arg + 1;
    if low == high {
        return 1;
    }
    let mut run = 2;
    let order = cmp(&v[low], &v[low - 1]);
    let descending = order < 0.0;
    let mut prev = low;
    for idx in low + 1..high {
        let order = cmp(&v[idx], &v[prev]);
        if descending {
            if order >= 0.0 {
                break;
            }
        } else if order < 0.0 {
            break;
        }
        prev = idx;
        run += 1;
    }
    if descending {
        v[low_arg..low_arg + run].reverse();
    }
    run
}

fn binary_insertion_sort<T: Clone>(v: &mut [T], low: usize, start_arg: usize, high: usize, cmp: &mut impl FnMut(&T, &T) -> f64) {
    let mut start = if low == start_arg { start_arg + 1 } else { start_arg };
    while start < high {
        let (mut left, mut right) = (low, start);
        let pivot = v[start].clone();
        while left < right {
            let mid = left + ((right - left) >> 1);
            if cmp(&pivot, &v[mid]) < 0.0 {
                right = mid;
            } else {
                left = mid + 1;
            }
        }
        let mut p = start;
        while p > left {
            v[p] = v[p - 1].clone();
            p -= 1;
        }
        v[left] = pivot;
        start += 1;
    }
}

/// `GallopLeft(array, key, base, length, hint)`.
#[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
fn gallop_left<T>(a: &[T], key: &T, base: usize, length: usize, hint: usize, cmp: &mut impl FnMut(&T, &T) -> f64) -> usize {
    let (length, hint) = (length as isize, hint as isize);
    let at = |i: isize| &a[(base as isize + i) as usize];
    let mut last_ofs: isize = 0;
    let mut offset: isize = 1;
    if cmp(at(hint), key) < 0.0 {
        let max_ofs = length - hint;
        while offset < max_ofs {
            if cmp(at(hint + offset), key) >= 0.0 {
                break;
            }
            last_ofs = offset;
            offset = (offset << 1) + 1;
        }
        offset = offset.min(max_ofs);
        last_ofs += hint;
        offset += hint;
    } else {
        let max_ofs = hint + 1;
        while offset < max_ofs {
            if cmp(at(hint - offset), key) < 0.0 {
                break;
            }
            last_ofs = offset;
            offset = (offset << 1) + 1;
        }
        offset = offset.min(max_ofs);
        let tmp = last_ofs;
        last_ofs = hint - offset;
        offset = hint - tmp;
    }
    last_ofs += 1;
    while last_ofs < offset {
        let m = last_ofs + ((offset - last_ofs) >> 1);
        if cmp(at(m), key) < 0.0 {
            last_ofs = m + 1;
        } else {
            offset = m;
        }
    }
    offset as usize
}

/// `GallopRight(array, key, base, length, hint)`.
#[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
fn gallop_right<T>(a: &[T], key: &T, base: usize, length: usize, hint: usize, cmp: &mut impl FnMut(&T, &T) -> f64) -> usize {
    let (length, hint) = (length as isize, hint as isize);
    let at = |i: isize| &a[(base as isize + i) as usize];
    let mut last_ofs: isize = 0;
    let mut offset: isize = 1;
    if cmp(key, at(hint)) < 0.0 {
        let max_ofs = hint + 1;
        while offset < max_ofs {
            if cmp(key, at(hint - offset)) >= 0.0 {
                break;
            }
            last_ofs = offset;
            offset = (offset << 1) + 1;
        }
        offset = offset.min(max_ofs);
        let tmp = last_ofs;
        last_ofs = hint - offset;
        offset = hint - tmp;
    } else {
        let max_ofs = length - hint;
        while offset < max_ofs {
            if cmp(key, at(hint + offset)) < 0.0 {
                break;
            }
            last_ofs = offset;
            offset = (offset << 1) + 1;
        }
        offset = offset.min(max_ofs);
        last_ofs += hint;
        offset += hint;
    }
    last_ofs += 1;
    while last_ofs < offset {
        let m = last_ofs + ((offset - last_ofs) >> 1);
        if cmp(key, at(m)) < 0.0 {
            offset = m;
        } else {
            last_ofs = m + 1;
        }
    }
    offset as usize
}

struct Sorter {
    min_gallop: usize,
    runs: Vec<(usize, usize)>,
}

impl Sorter {
    fn invariant(&self, n: usize) -> bool {
        if n < 2 {
            return true;
        }
        self.runs[n - 2].1 > self.runs[n - 1].1 + self.runs[n].1
    }

    fn merge_collapse<T: Clone>(&mut self, v: &mut [T], cmp: &mut impl FnMut(&T, &T) -> f64) {
        while self.runs.len() > 1 {
            let mut n = self.runs.len() - 2;
            if !self.invariant(n + 1) || !self.invariant(n) {
                if self.runs[n - 1].1 < self.runs[n + 1].1 {
                    n -= 1;
                }
                self.merge_at(v, n, cmp);
            } else if self.runs[n].1 <= self.runs[n + 1].1 {
                self.merge_at(v, n, cmp);
            } else {
                break;
            }
        }
    }

    fn merge_force_collapse<T: Clone>(&mut self, v: &mut [T], cmp: &mut impl FnMut(&T, &T) -> f64) {
        while self.runs.len() > 1 {
            let mut n = self.runs.len() - 2;
            if n > 0 && self.runs[n - 1].1 < self.runs[n + 1].1 {
                n -= 1;
            }
            self.merge_at(v, n, cmp);
        }
    }

    fn merge_at<T: Clone>(&mut self, v: &mut [T], i: usize, cmp: &mut impl FnMut(&T, &T) -> f64) {
        let (mut base_a, mut len_a) = self.runs[i];
        let (base_b, mut len_b) = self.runs[i + 1];
        self.runs[i].1 = len_a + len_b;
        self.runs.remove(i + 1);
        let key_right = v[base_b].clone();
        let k = gallop_right(v, &key_right, base_a, len_a, 0, cmp);
        base_a += k;
        len_a -= k;
        if len_a == 0 {
            return;
        }
        let key_left = v[base_a + len_a - 1].clone();
        len_b = gallop_left(v, &key_left, base_b, len_b, len_b - 1, cmp);
        if len_b == 0 {
            return;
        }
        if len_a <= len_b {
            self.merge_low(v, base_a, len_a, base_b, len_b, cmp);
        } else {
            self.merge_high(v, base_a, len_a, base_b, len_b, cmp);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn merge_low<T: Clone>(&mut self, v: &mut [T], base_a: usize, len_a: usize, base_b: usize, len_b: usize, cmp: &mut impl FnMut(&T, &T) -> f64) {
        let (mut len_a, mut len_b) = (len_a, len_b);
        let tmp: Vec<T> = v[base_a..base_a + len_a].to_vec();
        let mut dest = base_a;
        let mut ct = 0;
        let mut cb = base_b;
        v[dest] = v[cb].clone();
        dest += 1;
        cb += 1;
        // 0: succeed, 1: copy B
        let outcome = 'merge: {
            len_b -= 1;
            if len_b == 0 {
                break 'merge 0;
            }
            if len_a == 1 {
                break 'merge 1;
            }
            let mut min_gallop = self.min_gallop;
            loop {
                let mut wins_a = 0;
                let mut wins_b = 0;
                loop {
                    if cmp(&v[cb], &tmp[ct]) < 0.0 {
                        v[dest] = v[cb].clone();
                        dest += 1;
                        cb += 1;
                        wins_b += 1;
                        len_b -= 1;
                        wins_a = 0;
                        if len_b == 0 {
                            break 'merge 0;
                        }
                        if wins_b >= min_gallop {
                            break;
                        }
                    } else {
                        v[dest] = tmp[ct].clone();
                        dest += 1;
                        ct += 1;
                        wins_a += 1;
                        len_a -= 1;
                        wins_b = 0;
                        if len_a == 1 {
                            break 'merge 1;
                        }
                        if wins_a >= min_gallop {
                            break;
                        }
                    }
                }
                min_gallop += 1;
                let mut first = true;
                while wins_a >= MIN_GALLOP || wins_b >= MIN_GALLOP || first {
                    first = false;
                    min_gallop = min_gallop.saturating_sub(1).max(1);
                    self.min_gallop = min_gallop;
                    let key = v[cb].clone();
                    wins_a = gallop_right(&tmp, &key, ct, len_a, 0, cmp);
                    if wins_a > 0 {
                        v[dest..dest + wins_a].clone_from_slice(&tmp[ct..ct + wins_a]);
                        dest += wins_a;
                        ct += wins_a;
                        len_a -= wins_a;
                        if len_a == 1 {
                            break 'merge 1;
                        }
                        if len_a == 0 {
                            break 'merge 0;
                        }
                    }
                    v[dest] = v[cb].clone();
                    dest += 1;
                    cb += 1;
                    len_b -= 1;
                    if len_b == 0 {
                        break 'merge 0;
                    }
                    let key = tmp[ct].clone();
                    wins_b = gallop_left(v, &key, cb, len_b, 0, cmp);
                    if wins_b > 0 {
                        for j in 0..wins_b {
                            v[dest + j] = v[cb + j].clone();
                        }
                        dest += wins_b;
                        cb += wins_b;
                        len_b -= wins_b;
                        if len_b == 0 {
                            break 'merge 0;
                        }
                    }
                    v[dest] = tmp[ct].clone();
                    dest += 1;
                    ct += 1;
                    len_a -= 1;
                    if len_a == 1 {
                        break 'merge 1;
                    }
                }
                min_gallop += 1;
                self.min_gallop = min_gallop;
            }
        };
        if outcome == 0 {
            if len_a > 0 {
                v[dest..dest + len_a].clone_from_slice(&tmp[ct..ct + len_a]);
            }
        } else {
            for j in 0..len_b {
                v[dest + j] = v[cb + j].clone();
            }
            v[dest + len_b] = tmp[ct].clone();
        }
    }

    #[allow(clippy::too_many_lines, clippy::cast_possible_wrap, clippy::cast_sign_loss)]
    fn merge_high<T: Clone>(&mut self, v: &mut [T], base_a: usize, len_a: usize, base_b: usize, len_b: usize, cmp: &mut impl FnMut(&T, &T) -> f64) {
        let (mut len_a, mut len_b) = (len_a as isize, len_b as isize);
        let tmp: Vec<T> = v[base_b..base_b + len_b as usize].to_vec();
        let ix = |i: isize| i as usize;
        let mut dest = base_b as isize + len_b - 1;
        let mut ct = len_b - 1;
        let mut ca = base_a as isize + len_a - 1;
        v[ix(dest)] = v[ix(ca)].clone();
        dest -= 1;
        ca -= 1;
        // 0: succeed, 1: copy A
        let outcome = 'merge: {
            len_a -= 1;
            if len_a == 0 {
                break 'merge 0;
            }
            if len_b == 1 {
                break 'merge 1;
            }
            let mut min_gallop = self.min_gallop;
            loop {
                let mut wins_a: isize = 0;
                let mut wins_b: isize = 0;
                loop {
                    if cmp(&tmp[ix(ct)], &v[ix(ca)]) < 0.0 {
                        v[ix(dest)] = v[ix(ca)].clone();
                        dest -= 1;
                        ca -= 1;
                        wins_a += 1;
                        len_a -= 1;
                        wins_b = 0;
                        if len_a == 0 {
                            break 'merge 0;
                        }
                        if wins_a >= min_gallop as isize {
                            break;
                        }
                    } else {
                        v[ix(dest)] = tmp[ix(ct)].clone();
                        dest -= 1;
                        ct -= 1;
                        wins_b += 1;
                        len_b -= 1;
                        wins_a = 0;
                        if len_b == 1 {
                            break 'merge 1;
                        }
                        if wins_b >= min_gallop as isize {
                            break;
                        }
                    }
                }
                min_gallop += 1;
                let mut first = true;
                while wins_a >= MIN_GALLOP as isize || wins_b >= MIN_GALLOP as isize || first {
                    first = false;
                    min_gallop = min_gallop.saturating_sub(1).max(1);
                    self.min_gallop = min_gallop;
                    let key = tmp[ix(ct)].clone();
                    let k = gallop_right(v, &key, base_a, ix(len_a), ix(len_a - 1), cmp) as isize;
                    wins_a = len_a - k;
                    if wins_a > 0 {
                        dest -= wins_a;
                        ca -= wins_a;
                        for j in (0..wins_a).rev() {
                            v[ix(dest + 1 + j)] = v[ix(ca + 1 + j)].clone();
                        }
                        len_a -= wins_a;
                        if len_a == 0 {
                            break 'merge 0;
                        }
                    }
                    v[ix(dest)] = tmp[ix(ct)].clone();
                    dest -= 1;
                    ct -= 1;
                    len_b -= 1;
                    if len_b == 1 {
                        break 'merge 1;
                    }
                    let key = v[ix(ca)].clone();
                    let k = gallop_left(&tmp, &key, 0, ix(len_b), ix(len_b - 1), cmp) as isize;
                    wins_b = len_b - k;
                    if wins_b > 0 {
                        dest -= wins_b;
                        ct -= wins_b;
                        for j in 0..wins_b {
                            v[ix(dest + 1 + j)] = tmp[ix(ct + 1 + j)].clone();
                        }
                        len_b -= wins_b;
                        if len_b == 1 {
                            break 'merge 1;
                        }
                        if len_b == 0 {
                            break 'merge 0;
                        }
                    }
                    v[ix(dest)] = v[ix(ca)].clone();
                    dest -= 1;
                    ca -= 1;
                    len_a -= 1;
                    if len_a == 0 {
                        break 'merge 0;
                    }
                }
                min_gallop += 1;
                self.min_gallop = min_gallop;
            }
        };
        if outcome == 0 {
            if len_b > 0 {
                let start = dest - (len_b - 1);
                for j in 0..len_b {
                    v[ix(start + j)] = tmp[ix(j)].clone();
                }
            }
        } else {
            dest -= len_a;
            ca -= len_a;
            for j in (0..len_a).rev() {
                v[ix(dest + 1 + j)] = v[ix(ca + 1 + j)].clone();
            }
            v[ix(dest)] = tmp[ix(ct)].clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_like_a_stable_sort_for_consistent_comparators() {
        let mut seed: u64 = 7;
        for n in [0usize, 1, 2, 5, 63, 64, 65, 200, 1000, 5000] {
            let mut v: Vec<(i64, usize)> = (0..n)
                .map(|i| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    #[allow(clippy::cast_possible_wrap)]
                    let k = ((seed >> 33) % 50) as i64;
                    (k, i)
                })
                .collect();
            let mut expected = v.clone();
            expected.sort_by_key(|p| p.0);
            #[allow(clippy::cast_precision_loss)]
            sort_by(&mut v, |a, b| (a.0 - b.0) as f64);
            assert_eq!(v, expected, "n={n}");
        }
    }

    #[test]
    fn keys_and_numbers() {
        assert_eq!(num_key(57.0), "57");
        assert_eq!(num_key(-0.0), "0");
        assert_eq!(num_key(56.75), "56.75");
        assert_eq!(num_key(0.1 + 0.2), "0.30000000000000004");
        assert!((parse_int("56.75") - 56.0).abs() < f64::EPSILON);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(0.499_999_999_999_999_94), 0.0);
        let mut o: Obj<i32> = Obj::new();
        o.set("56.75".into(), 1);
        o.set("57".into(), 2);
        o.set("3".into(), 3);
        assert_eq!(o.keys(), vec!["3", "57", "56.75"]);
        assert!(max(f64::NAN, 1.0).is_nan());
    }
}
