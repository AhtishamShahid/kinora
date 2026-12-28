//! Running the JavaScript: two QuickJS runtimes one after the other (Tailwind, then the chart
//! scripts), each with its own heap limit and a deadline checked by the interrupt handler.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use presenton_export::mapper::css;
use presenton_export::snapshot::{CanvasDrawing, CanvasOp, chart_capture_js};
use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt as _, CaughtError, Context, Ctx, Function, Object, Runtime, Value};
use serde::Deserialize;
use serde_json::json;

use crate::measure::{Asker, Question};
use crate::{Canvas, Change, Error, Limits, Request, Response, Slide, SlideResult, Tailwind, assets, formulas};

/// The vendored compiler recurses deeper than chart scripts need to.
const TAILWIND_STACK: usize = 4 << 20;
/// Native stack of the thread the engine runs on; well above every [`Runtime`] stack limit.
const THREAD_STACK: usize = 16 << 20;

/// Resolve a deck's Smart slides and formulas. An error means nothing could be resolved; problems of single
/// slides are in their [`SlideResult::gaps`], and formulas may be missing.
///
/// Canvas text is taken to be as wide as in Liberation Sans; [`resolve_measured`] asks.
pub fn resolve(request: &Request, limits: &Limits) -> Result<Response, Error> {
    work(request, limits, None)
}

/// [`resolve`] with the widths of canvas texts from `measure` (`None`: unknown).
pub fn resolve_measured(
    request: &Request,
    limits: &Limits,
    measure: &mut Measure<'_>,
) -> Result<Response, Error> {
    work(request, limits, Some(measure))
}

/// Tells how wide a text is, if it knows.
type Measure<'a> = dyn FnMut(&Question) -> Option<f64> + 'a;

fn work(
    request: &Request,
    limits: &Limits,
    measure: Option<&mut Measure<'_>>,
) -> Result<Response, Error> {
    check_size(request, limits)?;
    let (ask, questions) = mpsc::channel();
    let (answer, answers) = mpsc::channel();
    let asker = measure.is_some().then(|| Asker::new(ask, answers));
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("smart-slides".into())
            .stack_size(THREAD_STACK)
            .spawn_scoped(scope, || {
                let css = tailwind(&request.tailwind, limits)?;
                let slides = charts(&request.slides, limits, asker)?;
                let formulas = formulas::render_all(&request.formulas, limits);
                Ok(Response { css, slides, formulas })
            })
            .map_err(|e| Error::Engine(e.to_string()))?;
        // Until the thread drops its end.
        if let Some(measure) = measure {
            for question in questions {
                if answer.send(measure(&question)).is_err() {
                    break;
                }
            }
        }
        thread
            .join()
            .map_err(|_| Error::Engine("the engine thread panicked".into()))?
    })
}

fn check_size(request: &Request, limits: &Limits) -> Result<(), Error> {
    if request.slides.iter().map(|s| s.nodes.len()).sum::<usize>() > limits.nodes {
        return Err(Error::TooLarge("elements"));
    }
    if request.tailwind.classes.len() > limits.classes {
        return Err(Error::TooLarge("class names"));
    }
    let scripts = request.slides.iter().flat_map(|s| &s.scripts).map(String::len).sum::<usize>();
    if scripts > limits.script_bytes {
        return Err(Error::TooLarge("scripts"));
    }
    formulas::check(&request.formulas, limits)
}

/// A runtime with limits whose deadline can be moved.
pub struct Engine {
    runtime: Runtime,
    pub context: Context,
    deadline: Rc<Cell<Instant>>,
}

fn engine_error(e: impl std::fmt::Display) -> Error {
    Error::Engine(e.to_string())
}

impl Engine {
    pub fn new(memory: usize, stack: usize) -> Result<Self, Error> {
        let runtime = Runtime::new().map_err(engine_error)?;
        runtime.set_memory_limit(memory);
        runtime.set_max_stack_size(stack);
        let deadline = Rc::new(Cell::new(Instant::now() + Duration::from_secs(5)));
        let limit = Rc::clone(&deadline);
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= limit.get())));
        let context = Context::full(&runtime).map_err(engine_error)?;
        Ok(Self { runtime, context, deadline })
    }

    pub fn allow(&self, time: Duration) {
        self.deadline.set(Instant::now() + time);
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline.get()
    }

    /// Run queued jobs until none is left. `false` when one failed or time ran out (the
    /// interrupt handler also stops an endless chain of jobs).
    fn drain(&self) -> bool {
        self.context.with(|ctx| ctx.drain_jobs().is_ok()) && !self.expired()
    }
}

/// Evaluate a classic script (sloppy mode, as `<script>` runs it).
pub fn run<'js, T: rquickjs::FromJs<'js>>(ctx: &Ctx<'js>, source: impl Into<Vec<u8>>, name: &str) -> Result<T, String> {
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some(name.to_owned());
    ctx.eval_with_options(source, options).catch(ctx).map_err(|e| message(&e))
}

pub fn message(e: &CaughtError<'_>) -> String {
    let text = match e {
        CaughtError::Exception(e) => e.message().unwrap_or_default(),
        CaughtError::Value(v) => v.as_string().and_then(|s| s.to_string().ok()).unwrap_or_else(|| "exception".into()),
        CaughtError::Error(e) => e.to_string(),
    };
    text.chars().take(200).collect()
}

// ------------------------------------------------------------------ Tailwind

fn tailwind(input: &Tailwind, limits: &Limits) -> Result<String, Error> {
    if input.styles.is_empty() {
        return Ok(String::new());
    }
    let engine = Engine::new(limits.memory, TAILWIND_STACK)?;
    engine.allow(Duration::from_millis(limits.tailwind_ms));
    let library = assets::unpack(assets::TAILWIND)?;
    engine.context.with(|ctx| {
        ctx.globals()
            .set("__input", serde_json::to_string(input).map_err(engine_error)?)
            .map_err(engine_error)?;
        run::<()>(&ctx, assets::TAILWIND_HOST, "tailwind-host.js").map_err(Error::Tailwind)?;
        run::<()>(&ctx, library, "tailwindcss-browser.js").map_err(Error::Tailwind)
    })?;
    if !engine.drain() {
        return Err(Error::Tailwind("the build did not finish".into()));
    }
    let css = engine
        .context
        .with(|ctx| run::<String>(&ctx, "__output()", "output.js"))
        .map_err(Error::Tailwind)?;
    if css.is_empty() {
        return Err(Error::Tailwind("no style sheet was produced".into()));
    }
    if css.len() > limits.output {
        return Err(Error::TooLarge("style sheet"));
    }
    Ok(css)
}

// ------------------------------------------------------------------ chart scripts

/// A slide's result as `chart-host.js` serialises it.
#[derive(Deserialize)]
struct Raw {
    gaps: Vec<String>,
    changes: Vec<Change>,
    canvases: Vec<RawCanvas>,
}

#[derive(Deserialize)]
struct RawCanvas {
    #[serde(flatten)]
    canvas: Canvas,
    drawing: Vec<CanvasOp>,
}

fn charts(slides: &[Slide], limits: &Limits, asker: Option<Asker>) -> Result<Vec<SlideResult>, Error> {
    let mut results = vec![SlideResult::default(); slides.len()];
    if slides.iter().all(|s| s.scripts.is_empty()) {
        return Ok(results);
    }
    let engine = Engine::new(limits.memory, limits.stack)?;
    // A rejected promise nobody handles is an error of the slide whose jobs are running.
    let rejected = Rc::new(RefCell::new(None::<String>));
    let seen = Rc::clone(&rejected);
    engine.runtime.set_host_promise_rejection_tracker(Some(Box::new(move |_, _, reason, handled| {
        *seen.borrow_mut() = (!handled).then(|| {
            let text = reason.as_object().and_then(|o| o.get::<_, String>("message").ok());
            text.unwrap_or_default().chars().take(200).collect()
        });
    })));
    let asker = asker.map(Rc::new);
    let host = Host { engine: &engine, rejected: &rejected, limits, asker };
    host.load(slides)?;
    let end = Instant::now() + Duration::from_millis(limits.scripts_ms);
    let mut spent = vec![Duration::ZERO; slides.len()];

    for (i, slide) in slides.iter().enumerate() {
        host.timed(i, &mut results[i], &mut spent[i], end, |call| {
            for k in 0..slide.scripts.len() {
                call("run", Some(k), None)?;
            }
            Ok(())
        });
    }
    for (i, slide) in slides.iter().enumerate() {
        if slide.scripts.is_empty() {
            continue;
        }
        host.timed(i, &mut results[i], &mut spent[i], end, |call| {
            // `DOMContentLoaded` listeners are microtasks behind every slide's scripts.
            call("turn", None, Some("ready"))?;
            // A few rounds of `setTimeout(…, 0)`.
            for _ in 0..8 {
                if call("turn", None, Some("timer"))? != Some(true) {
                    return Ok(());
                }
            }
            Err("keeps setting timers".into())
        });
    }
    for (i, slide) in slides.iter().enumerate() {
        if slide.scripts.is_empty() {
            continue;
        }
        host.timed(i, &mut results[i], &mut spent[i], end, |call| {
            call("settle", None, None)?;
            for _ in 0..4 {
                if call("turn", None, Some("frame"))? != Some(true) {
                    return Ok(());
                }
            }
            Err("keeps animating".into())
        });
    }
    for (i, slide) in slides.iter().enumerate() {
        if !slide.scripts.is_empty() {
            host.collect(i, &mut results[i]);
        }
    }
    Ok(results)
}

/// Calls into `globalThis.__smart`; the arguments are script index and timer kind.
type Call<'a> = dyn Fn(&str, Option<usize>, Option<&str>) -> Result<Option<bool>, String> + 'a;

struct Host<'a> {
    engine: &'a Engine,
    rejected: &'a RefCell<Option<String>>,
    limits: &'a Limits,
    asker: Option<Rc<Asker>>,
}

/// Time for the host's own bookkeeping after a script used up its share.
const GRACE: Duration = Duration::from_millis(500);

impl Host<'_> {
    fn load(&self, slides: &[Slide]) -> Result<(), Error> {
        let input = json!({
            "slides": slides,
            "metrics": { "regular": &assets::LIBERATION_REGULAR[..], "bold": &assets::LIBERATION_BOLD[..] },
            "limits": { "drawing": self.limits.drawing, "slide_drawing": self.limits.slide_drawing },
        });
        let capture = chart_capture_js().ok_or_else(|| Error::Engine("snapshot.js has no chart section".into()))?;
        let (chart, datalabels) = (assets::unpack(assets::CHART)?, assets::unpack(assets::DATALABELS)?);
        self.engine.allow(Duration::from_millis(self.limits.scripts_ms));
        self.engine.context.with(|ctx| -> Result<(), Error> {
            let failed = |e: String| Error::Engine(e);
            let globals = ctx.globals();
            globals.set("__input", input.to_string()).map_err(engine_error)?;
            let is_color = |s: String| css::authored_color(&s).is_some() || s.eq_ignore_ascii_case("currentcolor");
            globals
                .set("__isColor", Function::new(ctx.clone(), is_color).map_err(engine_error)?)
                .map_err(engine_error)?;
            let install = Object::new(ctx.clone()).map_err(engine_error)?;
            let capture = format!("(function () {{\n{capture}\nreturn chartOf;\n}})()");
            for (name, source) in
                [("intl", assets::INTL), ("dom", assets::DOM), ("canvas", assets::CANVAS), ("chartOf", capture.as_str())]
            {
                install.set(name, run::<Value<'_>>(&ctx, source, name).map_err(failed)?).map_err(engine_error)?;
            }
            if let Some(asker) = self.asker.clone() {
                // Waiting for an answer is not the script's time.
                let deadline = Rc::clone(&self.engine.deadline);
                let width = move |family: String, size: f64, weight: f64, italic: bool, text: String| {
                    let start = Instant::now();
                    let width = asker.ask(Question { family, size, weight, italic, text });
                    deadline.set(deadline.get() + start.elapsed());
                    width
                };
                globals.set("__width", Function::new(ctx.clone(), width).map_err(engine_error)?).map_err(engine_error)?;
            }
            globals.set("__install", install).map_err(engine_error)?;
            run::<()>(&ctx, assets::CHART_HOST, "chart-host.js").map_err(failed)?;
            run::<()>(&ctx, chart, "chart.js").map_err(failed)?;
            run::<()>(&ctx, datalabels, "datalabels.js").map_err(failed)?;
            run::<()>(&ctx, "__smart.start()", "start.js").map_err(failed)
        })
    }

    fn call<'js, T: rquickjs::FromJs<'js>>(
        ctx: &Ctx<'js>,
        name: &str,
        args: (usize, Option<usize>, Option<&str>),
    ) -> Result<T, String> {
        let host: Object<'js> = ctx.globals().get("__smart").catch(ctx).map_err(|e| message(&e))?;
        let function: Function<'js> = host.get(name).catch(ctx).map_err(|e| message(&e))?;
        match args {
            (i, Some(k), _) => function.call((i, k)),
            (i, None, Some(kind)) => function.call((i, kind)),
            (i, None, None) => function.call((i,)),
        }
        .catch(ctx)
        .map_err(|e| message(&e))
    }

    /// Run part of slide `i`'s work within what is left of its time; jobs queued by each call
    /// run before the next one. A failure outside the slide's own code ends the slide.
    fn timed(
        &self,
        i: usize,
        result: &mut SlideResult,
        spent: &mut Duration,
        end: Instant,
        work: impl FnOnce(&Call<'_>) -> Result<(), String>,
    ) {
        if !result.gaps.is_empty() {
            return;
        }
        let start = Instant::now();
        let left = Duration::from_millis(self.limits.slide_ms)
            .saturating_sub(*spent)
            .min(end.saturating_duration_since(start));
        self.engine.allow(left);
        let context = &self.engine.context;
        let outcome = work(&|name, script, kind| {
            let value = context.with(|ctx| Self::call::<Option<bool>>(&ctx, name, (i, script, kind)));
            context.with(|ctx| Self::call::<()>(&ctx, "enter", (i, None, None)))?;
            let drained = self.engine.drain();
            if self.engine.expired() {
                return Err("scripts run too long".into());
            }
            context.with(|ctx| Self::call::<()>(&ctx, "leave", (i, None, None)))?;
            if !drained {
                return Err("script failed in a callback".into());
            }
            value
        });
        let waited = self.asker.as_ref().map_or(Duration::ZERO, |a| a.take_waited());
        *spent += start.elapsed().saturating_sub(waited);
        let failure = if self.engine.expired() {
            Some("scripts run too long".to_owned())
        } else {
            outcome.err().or_else(|| self.rejected.borrow_mut().take().map(|e| format!("script failed: {e}")))
        };
        self.rejected.borrow_mut().take();
        if let Some(what) = failure {
            result.gaps.push(what);
            // Take the slide out of the shared state, so the others go on.
            self.engine.allow(GRACE);
            let _ = context.with(|ctx| Self::call::<()>(&ctx, "leave", (i, None, None)));
            self.engine.drain();
            let _ = context.with(|ctx| Self::call::<()>(&ctx, "fail", (i, None, Some("gave up"))));
        }
    }

    fn collect(&self, i: usize, result: &mut SlideResult) {
        if !result.gaps.is_empty() {
            return;
        }
        self.engine.allow(Duration::from_millis(self.limits.slide_ms));
        let text = self.engine.context.with(|ctx| {
            let value: rquickjs::String<'_> = Self::call(&ctx, "result", (i, None, None))?;
            let text = value.to_string().map_err(|e| e.to_string())?;
            if text.len() > self.limits.output { Err("its charts are too large".into()) } else { Ok(text) }
        });
        let raw = text.and_then(|t| serde_json::from_str::<Raw>(&t).map_err(|e| format!("unreadable chart: {e}")));
        match raw {
            Ok(raw) if raw.gaps.is_empty() => {
                result.changes = raw.changes;
                result.canvases = raw
                    .canvases
                    .into_iter()
                    .map(|c| {
                        let mut canvas = c.canvas;
                        #[allow(clippy::cast_possible_truncation)] // at most 8192
                        let (width, height) = (canvas.width as f32, canvas.height as f32);
                        canvas.chart.drawing = Some(CanvasDrawing { width, height, ops: c.drawing });
                        canvas
                    })
                    .collect();
            }
            Ok(raw) => result.gaps = raw.gaps,
            Err(e) => result.gaps.push(e),
        }
    }
}
