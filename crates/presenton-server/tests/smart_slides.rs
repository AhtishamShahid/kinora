//! Smart slides resolved in a child process of the real binary (`export::smart`).
#![allow(clippy::expect_used)]

use std::path::Path;
use std::time::{Duration, Instant};

use presenton_server::export::smart::{Error, Measure, resolve_with};
use presenton_smart::{Formula, Node, Request, Slide};

const BINARY: &str = env!("CARGO_BIN_EXE_presenton");
const CHART: &str = "new Chart(document.getElementById('c'), {type:'bar', data:{labels:['a','b'], datasets:[{data:[1,2]}]}, options:{responsive:false, animation:false}})";

fn request(scripts: &[&str]) -> Request {
    let el = |parent, tag: &str, attrs: &[(&str, &str)]| Node::Element {
        parent,
        tag: tag.into(),
        attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    };
    let slide = |script: &&str| Slide {
        nodes: vec![el(None, "div", &[]), el(Some(0), "canvas", &[("id", "c"), ("width", "400"), ("height", "200")])],
        scripts: vec![(*script).to_owned()],
    };
    Request { slides: scripts.iter().map(slide).collect(), ..Request::default() }
}

/// Nobody knows how wide anything is.
fn unknown() -> Measure {
    Box::new(|_| None)
}

/// Texts are as wide as the caller says, here and in the child.
#[tokio::test]
async fn the_caller_measures_texts() {
    let wide = |q: &presenton_smart::Question| Some(100.0 * f64::from(u8::try_from(q.text.chars().count()).unwrap_or(0)));
    let request = request(&[CHART]);
    let there = resolve_with(Path::new(BINARY), &request, Box::new(wide)).await.expect("resolved");
    let limits = presenton_smart::Limits::default();
    let here = presenton_smart::resolve_measured(&request, &limits, &mut { wide }).expect("resolved");
    assert_eq!(there, here);
    assert_ne!(there, presenton_smart::resolve(&request, &limits).expect("resolved"));
}

#[tokio::test]
async fn child_gives_the_in_process_result() {
    let request: Request =
        serde_json::from_str(include_str!("../../presenton-smart/tests/fixtures/chart-features.request.json")).expect("request");
    let there = resolve_with(Path::new(BINARY), &request, unknown()).await.expect("resolved");
    let here = presenton_smart::resolve(&request, &presenton_smart::Limits::default()).expect("resolved");
    assert_eq!(there, here);
    assert_eq!(there.css, include_str!("../../presenton-smart/tests/fixtures/chart-features.css"));
}

#[tokio::test]
async fn a_hostile_slide_stays_alone() {
    let out = resolve_with(Path::new(BINARY), &request(&[CHART, "for(;;){}", "let s = 'x'; for(;;) s += s", CHART]), unknown()).await.expect("resolved");
    let gaps: Vec<bool> = out.slides.iter().map(|s| s.gaps.is_empty()).collect();
    assert_eq!(gaps, [true, false, false, true]);
}

/// Loops inside QuickJS itself never look at the engine's deadline: the process is killed.
#[tokio::test]
async fn a_stuck_engine_is_killed() {
    let started = Instant::now();
    let stuck = request(&["Array.prototype.sort.call({length: 2**32 - 1}, () => 0)"]);
    let result = resolve_with(Path::new(BINARY), &stuck, unknown()).await;
    // A faster machine or engine may get to the end of the loop, with a gap.
    match result {
        Err(e) => assert!(matches!(e, Error::Timeout | Error::Died(_)), "{e}"),
        Ok(out) => assert!(!out.slides[0].gaps.is_empty()),
    }
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn failures_are_errors() {
    assert!(matches!(resolve_with(Path::new("/nonexistent"), &request(&[CHART]), unknown()).await, Err(Error::Start(_))));
    // A process that ends without an answer, as a crashed child does.
    let failing = if cfg!(windows) {
        "C:/Windows/System32/where.exe"
    } else if cfg!(target_os = "macos") {
        "/usr/bin/false"
    } else {
        "/bin/false"
    };
    assert!(matches!(resolve_with(Path::new(failing), &request(&[CHART]), unknown()).await, Err(Error::Died(_))));
}

#[tokio::test]
async fn formulas_are_rendered_in_the_child() {
    let formulas = ["x^2", "\\gdef\\a#1{\\a{#1#1}}\\a{x}", "y"].map(|latex| Formula { latex: latex.into(), display: false });
    let out = resolve_with(Path::new(BINARY), &Request { formulas: formulas.into(), ..Request::default() }, unknown()).await.expect("resolved");
    assert_eq!(out.formulas.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false, true]);
    assert!(out.formulas[0].as_deref().is_some_and(|m| m.contains("<msup><mi>x</mi><mn>2</mn></msup>")));
}
