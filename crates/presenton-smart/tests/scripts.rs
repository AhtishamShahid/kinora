//! Slide scripts: hostile ones end in a gap, the others keep working.
#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use presenton_smart::{Limits, Node, Request, Response, Slide, resolve};

fn slide(scripts: &[&str]) -> Slide {
    let el = |parent, tag: &str, attrs: &[(&str, &str)]| Node::Element {
        parent,
        tag: tag.into(),
        attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    };
    Slide {
        nodes: vec![
            el(None, "div", &[]),
            el(Some(0), "canvas", &[("id", "c"), ("width", "400"), ("height", "200")]),
            el(Some(0), "p", &[("id", "p")]),
            Node::Text { parent: Some(2), text: "text".into() },
        ],
        scripts: scripts.iter().map(|s| (*s).to_owned()).collect(),
    }
}

const CHART: &str = "new Chart(document.getElementById('c'), {type:'bar', data:{labels:['a','b'], datasets:[{data:[1,2]}]}, options:{responsive:false, animation:false}})";

fn run(slides: Vec<Slide>) -> Response {
    resolve(&Request { slides, ..Request::default() }, &Limits::default()).expect("resolved")
}

/// A hostile slide has a gap, stays within the limits and leaves the other slides alone.
fn hostile(script: &str) {
    let started = Instant::now();
    let out = run(vec![slide(&[CHART]), slide(&[script]), slide(&[CHART])]);
    assert!(started.elapsed() < Duration::from_secs(12), "{:?} for {script}", started.elapsed());
    assert!(!out.slides[1].gaps.is_empty(), "no gap for {script}");
    for i in [0, 2] {
        assert_eq!(out.slides[i].gaps, Vec::<String>::new(), "slide {i} next to {script}");
        assert_eq!(out.slides[i].canvases.len(), 1);
    }
}

// Loops inside QuickJS's C code that never look at the deadline (`Array.prototype.sort` over a
// `{length: 2 ** 32 - 1}`) can only be ended with the process: see the child process tests in
// `presenton-server/tests/smart_slides.rs`.
#[test]
fn endless_work() {
    hostile("for(;;){}");
    hostile("try { for(;;){} } catch (e) { for(;;){} } finally { for(;;){} }");
    hostile("(function f(){ Promise.resolve().then(f) })()");
    hostile("setTimeout(function f(){ setTimeout(f, 0) }, 0)");
    hostile("requestAnimationFrame(function f(){ for(;;){} })");
    hostile("/^(a+)+$/.test('a'.repeat(40) + 'b')");
}

#[test]
fn memory_and_stack() {
    hostile("const a = []; for(;;) a.push(new Array(1e5).fill(0))");
    hostile("let s = 'x'; for(;;) s += s");
    hostile("new ArrayBuffer(2 ** 31)");
    hostile("const f = () => f() + f(); f()");
    hostile("let o = {}; for (let i = 0; i < 1e6; i++) o = [o]; JSON.stringify(o)");
    hostile("new Function('['.repeat(1e6))()");
    hostile("new RegExp('('.repeat(1e6))");
}

#[test]
fn large_results() {
    hostile("document.getElementById('p').setAttribute('title', 'x'.repeat(2e7))");
    hostile("const x = document.getElementById('c').getContext('2d'); for (let i = 0; i < 1e7; i++) x.fillRect(i, 0, 1, 1)");
    hostile("new Chart(document.getElementById('c'), {type:'bar', data:{labels:['y'.repeat(2e7)], datasets:[{data:[1]}]}, options:{responsive:false}})");
}

#[test]
fn no_way_out() {
    hostile("fetch('http://localhost/')");
    hostile("new XMLHttpRequest()");
    hostile("import('fs')");
    hostile("import('/etc/passwd')");
    hostile("require('fs')");
    hostile("new WebSocket('ws://localhost')");
    hostile("std.open('/etc/passwd', 'r')");
}

/// Changing shared objects must not change what other slides or the host report.
#[test]
fn sabotage_is_contained() {
    for script in [
        "delete globalThis.__smart; globalThis.__smart = null",
        "Object.freeze(Object.prototype)",
        "globalThis.JSON = null",
        "Object.defineProperty(Object.prototype, 'toJSON', { get() { throw 1 } })",
        "Array.prototype.push = null",
        "Promise.prototype.then = null",
        "throw { get message() { for(;;){} } }",
        "throw { toString() { throw this } }",
    ] {
        let started = Instant::now();
        let r = resolve(&Request { slides: vec![slide(&[script]), slide(&[CHART])], ..Request::default() }, &Limits::default());
        assert!(started.elapsed() < Duration::from_secs(12), "{script}");
        // Either every slide is reported, or the deck as a whole goes to the browser.
        if let Ok(r) = r {
            assert_eq!(r.slides.len(), 2, "{script}");
            let s = &r.slides[1];
            assert!(!s.gaps.is_empty() || s.canvases.len() == 1, "{script}: chart lost silently");
        }
    }
}

#[test]
fn ordinary_scripts() {
    let out = run(vec![slide(&[CHART, "document.getElementById('p').setAttribute('title', 'x'); console.log(Math.PI)"])]);
    let s = &out.slides[0];
    assert_eq!(s.gaps, Vec::<String>::new());
    assert!(s.changes.iter().any(|c| c.node == 2 && c.attrs == [("title".to_owned(), "x".to_owned())]));
    let drawing = s.canvases[0].chart.drawing.as_ref().expect("drawing");
    assert_eq!((drawing.width, drawing.height), (400.0, 200.0));
}

/// Canvas paths are recorded as moves (0), lines (1), curves (2) and ends (3).
#[test]
fn recorded_paths() {
    let draw = "const x = document.getElementById('c').getContext('2d');
        Chart.register({id: 'own', afterDraw() {
            x.save(); x.translate(10, 20);
            x.beginPath(); x.arc(0, 0, 5, 0, Math.PI / 2); x.fill();
            x.beginPath(); x.ellipse(0, 0, 4, 2, 0, 0, 2 * Math.PI); x.fill();
            x.beginPath(); x.roundRect(0, 0, 10, 10, 2); x.fill();
            x.beginPath(); x.moveTo(0, 0); x.arcTo(10, 0, 10, 10, 5); x.quadraticCurveTo(1, 2, 3, 4); x.closePath(); x.fill();
            x.beginPath(); x.rect(1, 2, 3, 4); x.fill('evenodd');
            x.restore();
        }});";
    let out = run(vec![slide(&[&format!("{draw}{CHART}")])]);
    assert_eq!(out.slides[0].gaps, Vec::<String>::new());
    let ops = &out.slides[0].canvases[0].chart.drawing.as_ref().expect("drawing").ops;
    let verbs: Vec<String> = ops
        .iter()
        .rev()
        .take(5)
        .rev()
        .map(|op| {
            let presenton_export::snapshot::CanvasOp::Fill { path, .. } = op else { panic!("{op:?}") };
            let (mut verbs, mut i) = (String::new(), 0);
            while let Some(verb) = path.get(i) {
                verbs.push_str(&verb.to_string());
                i += if *verb < 1.5 { 3 } else if *verb < 2.5 { 7 } else { 1 };
            }
            verbs
        })
        .collect();
    assert_eq!(verbs, ["02", "02222", "01121121121123", "011223", "01113"].map(str::to_owned));
    let presenton_export::snapshot::CanvasOp::Fill { path, .. } = &ops[ops.len() - 5] else { panic!() };
    assert_eq!(path[..3], [0.0, 15.0, 20.0]);
    assert_eq!(path[8..], [10.0, 25.0]);
}

#[test]
fn oversized_requests_are_refused() {
    let limits = Limits { nodes: 2, ..Limits::default() };
    assert!(resolve(&Request { slides: vec![slide(&[])], ..Request::default() }, &limits).is_err());
}
