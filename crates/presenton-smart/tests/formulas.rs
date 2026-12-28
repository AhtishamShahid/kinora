//! LaTeX to MathML with the embedded KaTeX, and formulas that try to use it up.
#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use presenton_smart::{Error, Formula, Limits, Request, resolve};

fn render(latex: &[&str], limits: &Limits) -> Result<Vec<Option<String>>, Error> {
    let formulas = latex.iter().map(|l| Formula { latex: (*l).to_owned(), display: false }).collect();
    resolve(&Request { formulas, ..Request::default() }, limits).map(|r| r.formulas)
}

#[test]
fn the_markup_of_the_browser() {
    let formulas = vec![
        Formula { latex: "x^2".into(), display: false },
        Formula { latex: "\\frac12".into(), display: true },
        Formula { latex: "\\nope".into(), display: false },
    ];
    let out = resolve(&Request { formulas, ..Request::default() }, &Limits::default()).expect("rendered").formulas;
    let expected = [
        "<span class=\"katex\"><math xmlns=\"http://www.w3.org/1998/Math/MathML\"><semantics><mrow><msup><mi>x</mi><mn>2</mn></msup></mrow>\
         <annotation encoding=\"application/x-tex\">x^2</annotation></semantics></math></span>",
        "<span class=\"katex\"><math xmlns=\"http://www.w3.org/1998/Math/MathML\" display=\"block\"><semantics><mrow><mfrac><mn>1</mn><mn>2</mn></mfrac></mrow>\
         <annotation encoding=\"application/x-tex\">\\frac12</annotation></semantics></math></span>",
    ];
    assert_eq!(out[..2].iter().map(Option::as_deref).collect::<Vec<_>>(), expected.map(Some));
    // An unknown command is shown in KaTeX's error colour.
    assert!(out[2].as_deref().is_some_and(|m| m.contains("mathcolor=\"#cc0000\"") && m.contains("\\nope")));
}

#[test]
fn hostile_formulas_stay_alone() {
    let start = Instant::now();
    let deep = "\\frac{1}{".repeat(20_000);
    // The second doubles its argument for ever.
    let out = render(&["x", "\\gdef\\a#1{\\a{#1#1}}\\a{x}", "\\def\\x{\\x}\\x", &deep, "y"], &Limits::default()).expect("rendered");
    assert!(out[0].is_some() && out[4].is_some());
    assert_eq!(out[1], None);
    // Definitions do not reach the next formula.
    let out = render(&["\\gdef\\z{q}\\z", "\\z"], &Limits::default()).expect("rendered");
    assert!(out[1].as_deref().is_some_and(|m| m.contains("#cc0000")));
    assert!(start.elapsed() < Duration::from_mins(1));
}

#[test]
fn limits_hold() {
    let small = Limits { formula_output: 300, ..Limits::default() };
    let out = render(&["x", "a+b+c+d+e+f+g+h", "y"], &small).expect("rendered");
    assert_eq!(out.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false, true]);
    let none = Limits { formulas_ms: 0, ..Limits::default() };
    assert_eq!(render(&["x"], &none).expect("no time"), [None]);
    assert!(matches!(render(&["x", "y"], &Limits { formulas: 1, ..Limits::default() }), Err(Error::TooLarge(_))));
}
