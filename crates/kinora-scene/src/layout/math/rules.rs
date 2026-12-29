//! What Chromium's `mathml.css` and MathML's presentational attributes say about an element,
//! as declarations. Both rank below every author style, like the attributes of HTML; the
//! namespace keeps them away from HTML elements of the same name inside tokens.

use super::super::dom::{Dom, Element, Namespace};

fn is_true(e: &Element, name: &str) -> bool {
    e.attr(name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// Declarations for a MathML element, for [`super::super::hints`].
pub fn declarations(dom: &Dom, el: usize) -> String {
    let Some(e) = dom.element(el).filter(|e| e.ns == Namespace::MathMl) else { return String::new() };
    let mut css = String::from("font-size:math;display:block math;writing-mode:horizontal-tb;");
    css.push_str(own(e));
    if let Some(p) = dom.nodes[el].parent
        && let Some(parent) = dom.element(p).filter(|p| p.ns == Namespace::MathMl)
    {
        let nth = dom.element_children(p).position(|c| c == el).map_or(1, |k| k + 1);
        as_child(parent, nth, &mut css);
    }
    attributes(e, &mut css);
    css
}

fn own(e: &Element) -> &'static str {
    match e.tag.as_str() {
        "math" => {
            let display = e.attr("display").unwrap_or("");
            if display.eq_ignore_ascii_case("block") {
                "direction:ltr;text-indent:0;letter-spacing:normal;line-height:normal;word-spacing:normal;font-family:math;font-size:inherit;\
                 font-style:normal;font-weight:normal;math-shift:normal;math-depth:0;math-style:normal;"
            } else {
                "direction:ltr;text-indent:0;letter-spacing:normal;line-height:normal;word-spacing:normal;font-family:math;font-size:inherit;\
                 font-style:normal;font-weight:normal;math-shift:normal;math-depth:0;math-style:compact;display:math;"
            }
        }
        "merror" => "border:1px solid red;background-color:lightyellow;",
        "mphantom" => "visibility:hidden;",
        "mi" => "text-transform:math-auto;",
        "mtable" => "display:inline-table;math-style:compact;",
        "mtr" => "display:table-row;",
        "mtd" => "display:table-cell;text-align:-webkit-center;padding:.5ex .4em;",
        "mfrac" => "padding-left:1px;padding-right:1px;",
        "mroot" | "msqrt" => "math-shift:compact;",
        _ => "",
    }
}

/// Rules that depend on the parent; `nth` counts from 1.
fn as_child(parent: &Element, nth: usize, css: &mut String) {
    match parent.tag.as_str() {
        "semantics" | "maction" if nth > 1 => css.push_str("display:none;"),
        "mfrac" => {
            css.push_str("math-depth:auto-add;math-style:compact;");
            if nth == 2 {
                css.push_str("math-shift:compact;");
            }
        }
        "mroot" if nth > 1 => css.push_str("math-depth:add(2);math-style:compact;"),
        tag @ ("msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover") => {
            if nth > 1 {
                css.push_str("math-depth:add(1);math-style:compact;");
            }
            let accent = match (tag, nth) {
                ("munder" | "munderover", 2) => is_true(parent, "accentunder"),
                ("mover", 2) | ("munderover", 3) => is_true(parent, "accent"),
                _ => false,
            };
            if accent {
                css.push_str("font-size:inherit;");
            }
            if matches!((tag, nth), ("msub" | "msubsup", 2)) || nth == 1 && matches!(tag, "mover" | "munderover") && is_true(parent, "accent") {
                css.push_str("math-shift:compact;");
            }
        }
        _ => {}
    }
}

/// The value of a length attribute that is one: no `calc()`, no percentage, not negative.
fn length<'a>(e: &'a Element, name: &str) -> Option<&'a str> {
    let v = e.attr(name)?.trim();
    let (number, unit) = split(v)?;
    (unit != "%" && number >= 0.0).then_some(v)
}

/// A CSS dimension; unitless numbers are lengths only when 0.
pub fn split(v: &str) -> Option<(f32, &str)> {
    let v = v.trim();
    let digits = v.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-'))).unwrap_or(v.len());
    let number: f32 = v[..digits].parse().ok()?;
    let unit = &v[digits..];
    (if unit.is_empty() { number == 0.0 } else { unit == "%" || unit.bytes().all(|b| b.is_ascii_alphabetic()) }).then_some((number, unit))
}

fn attributes(e: &Element, css: &mut String) {
    // Attribute text never ends a declaration.
    let mut add = |name: &str, value: &str| {
        if !value.contains([';', '{', '}']) {
            css.extend([name, ":", value, ";"]);
        }
    };
    if let Some(v) = e.attr("dir").filter(|v| v.eq_ignore_ascii_case("ltr") || v.eq_ignore_ascii_case("rtl")) {
        add("direction", v);
    }
    if let Some(v) = e.attr("mathsize").filter(|v| split(v).is_some()) {
        add("font-size", v);
    }
    if let Some(v) = e.attr("mathcolor") {
        add("color", v);
    }
    if let Some(v) = e.attr("mathbackground") {
        add("background-color", v);
    }
    if let Some(v) = e.attr("scriptlevel") {
        // Blink reads the last character of a signed level.
        let signed = v.starts_with(['+', '-']);
        let digits = if signed { v.char_indices().next_back().map_or(v, |(at, _)| &v[at..]) } else { v };
        if digits.parse::<u16>().is_ok() {
            add("math-depth", &if signed { format!("add({v})") } else { v.to_owned() });
        }
    }
    match e.attr("displaystyle").map(str::to_ascii_lowercase).as_deref() {
        Some("true") => add("math-style", "normal"),
        Some("false") => add("math-style", "compact"),
        _ => {}
    }
    if e.tag == "mi" && e.attr("mathvariant").is_some_and(|v| v.eq_ignore_ascii_case("normal")) {
        add("text-transform", "none");
    }
    if matches!(e.tag.as_str(), "mpadded" | "mspace")
        && let Some(v) = length(e, "width")
    {
        add("width", v);
    }
    if e.tag == "mspace" {
        match (length(e, "height"), length(e, "depth")) {
            (Some(h), Some(d)) => add("height", &format!("calc({h} + {d})")),
            (Some(v), None) | (None, Some(v)) => add("height", v),
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::dom::parse_fragment;
    use super::*;

    #[test]
    fn rules_stop_at_html_inside_tokens() {
        let dom = parse_fragment("<math><mover accent=\"true\"><mi>x</mi><mo><mover><mi>y</mi></mover></mo></mover></math>");
        let of = |n: usize| {
            let el = dom.descendants(0).into_iter().filter(|&i| dom.element(i).is_some()).nth(n).expect("element");
            declarations(&dom, el)
        };
        assert!(of(0).contains("display:math"));
        assert!(of(2).contains("math-shift:compact"));
        assert!(of(3).contains("font-size:inherit"));
        // `<mover>` in `<mo>` is an unknown HTML element.
        assert_eq!(of(4), "");
        assert_eq!(of(5), "");
    }

    #[test]
    fn attributes_that_are_not_lengths_are_ignored() {
        assert_eq!(split("+.6em"), Some((0.6, "em")));
        assert_eq!(split("-1width"), Some((-1.0, "width")));
        assert_eq!(split("0"), Some((0.0, "")));
        for bad in ["3", "", "em", "calc(1px)", "1 em", "\u{e9}em"] {
            assert_eq!(split(bad), None, "{bad}");
        }
        let dom = parse_fragment("<math><mpadded width=\"-1em\" scriptlevel=\"\u{e9}\" mathcolor=\"red;x:y\"></mpadded></math>");
        assert!(!declarations(&dom, 2).contains("width"));
        assert!(!declarations(&dom, 2).contains("color"));
    }
}
