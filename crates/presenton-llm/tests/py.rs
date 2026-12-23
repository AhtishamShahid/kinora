//! `presenton_llm::py` and `pyjson` against CPython 3.11 (`tools/py/gen.py`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]

use presenton_llm::py::{
    collapse_ws, py_capitalize, py_casefold, py_decimal, py_eq, py_int_from_str, py_isprintable, py_isspace, py_len, py_repr,
    py_repr_list, py_repr_str, py_round, py_split, py_splitlines, py_str, py_str_or_empty, py_strip, py_truthy, py_type_name,
};
use presenton_llm::pyjson;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("py_data/py.json")).unwrap()
}

/// FNV-1a over `f(c)` + NUL for every character, as `gen.py` computes it.
fn checksum(f: impl Fn(char) -> String) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for c in '\0'..=char::MAX {
        for b in f(c).bytes().chain([0]) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

#[test]
fn strings() {
    let fx = fixture();
    for case in fx["strings"].as_array().unwrap() {
        let s = case["s"].as_str().unwrap();
        assert_eq!(py_strip(s), case["strip"], "strip {s:?}");
        let words: Vec<&str> = py_split(s).collect();
        assert_eq!(json!(words), case["split"], "split {s:?}");
        assert_eq!(collapse_ws(s), words.join(" "));
        assert_eq!(json!(py_splitlines(s)), case["lines"], "splitlines {s:?}");
        assert_eq!(py_casefold(s), case["fold"], "casefold {s:?}");
        assert_eq!(py_repr_str(s), case["repr"], "repr {s:?}");
        assert_eq!(json!(py_len(s)), case["len"]);
        assert_eq!(py_capitalize(s), case["capitalize"], "capitalize {s:?}");
    }
    for case in fx["ints"].as_array().unwrap() {
        let s = case[0].as_str().unwrap();
        assert_eq!(py_int_from_str(s).map(|n| n.to_string()).as_deref(), case[1].as_str(), "int({s:?})");
    }
}

/// Whitespace is where Python, JavaScript and Rust differ.
#[test]
fn whitespace_is_pythons() {
    let expected: Vec<char> = fixture()["space"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().chars().next().unwrap()).collect();
    let ours: Vec<char> = ('\0'..=char::MAX).filter(|&c| py_isspace(c)).collect();
    assert_eq!(ours, expected);
    assert!(py_isspace('\u{1c}') && py_isspace('\u{85}') && !py_isspace('\u{feff}'));
}

#[test]
fn every_character() {
    let fx = fixture();
    assert_eq!(checksum(|c| if py_isprintable(c) { "1".into() } else { "0".into() }), fx["printable_crc"]);
    assert_eq!(checksum(|c| py_decimal(c).map_or_else(String::new, |d| d.to_string())), fx["decimal_crc"]);
    // The table half of casefold: the rest is `to_lowercase`, whose Unicode version is newer than Python's.
    let special = |c: char| {
        let f = py_casefold(&c.to_string());
        if f == c.to_lowercase().collect::<String>() { String::new() } else { f }
    };
    assert_eq!(checksum(special), fx["fold_crc"]);
}

#[test]
fn values() {
    let fx = fixture();
    for case in fx["values"].as_array().unwrap() {
        let v = &case["v"];
        assert_eq!(json!(py_truthy(v)), case["bool"], "bool({v})");
        assert_eq!(py_repr(v), case["repr"], "repr({v})");
        assert_eq!(py_str(v), case["str"], "str({v})");
        assert_eq!(py_str_or_empty(Some(v)), if py_truthy(v) { py_str(v) } else { String::new() });
        assert_eq!(py_type_name(v), case["type"], "type({v})");
        let dumps = [
            pyjson::dumps(v),
            pyjson::dumps_unicode(v),
            pyjson::dumps_indent(v, 2, true),
            pyjson::dumps_compact(v),
        ];
        assert_eq!(json!(dumps), case["dumps"], "dumps({v})");
    }
    assert_eq!(py_str_or_empty(None), "");
    assert_eq!(py_repr_list(&["a", "it's"]), "['a', \"it's\"]");
    for case in fx["eq"].as_array().unwrap() {
        let (a, b) = (&case[0], &case[1]);
        assert_eq!(json!(py_eq(a, b)), case[2], "{a} == {b}");
        assert_eq!(json!(py_eq(b, a)), case[2], "{b} == {a}");
    }
    for case in fx["round"].as_array().unwrap() {
        let digits = usize::try_from(case[1].as_u64().unwrap()).unwrap();
        assert_eq!(Some(py_round(case[0].as_f64().unwrap(), digits)), case[2].as_f64(), "round({}, {digits})", case[0]);
    }
}
