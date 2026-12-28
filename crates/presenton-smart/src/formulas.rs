//! LaTeX to MathML with the KaTeX build the browser route loads.

use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt as _, Function};

use crate::engine::{Engine, message, run};
use crate::{Error, Formula, Limits, assets};

/// KaTeX parses recursively.
const STACK: usize = 4 << 20;

/// The options `deck-runtime.js` renders with. Warnings go nowhere.
const HOST: &str = "globalThis.console = { warn() {}, error() {}, log() {} };
globalThis.__formula = (latex, displayMode) => katex.renderToString(latex, {
  displayMode, output: 'mathml', strict: 'warn', throwOnError: false, trust: false,
});";

fn start(limits: &Limits) -> Result<Engine, Error> {
    let engine = Engine::new(limits.formula_memory, STACK)?;
    let library = assets::unpack(assets::KATEX)?;
    engine.context.with(|ctx| {
        run::<()>(&ctx, HOST, "formula-host.js").map_err(Error::Engine)?;
        run::<()>(&ctx, library, "katex.js").map_err(Error::Engine)
    })?;
    Ok(engine)
}

fn render(engine: &Engine, formula: &Formula, limits: &Limits) -> Result<String, String> {
    engine.context.with(|ctx| {
        let call = || {
            let function: Function<'_> = ctx.globals().get("__formula")?;
            function.call::<_, String>((formula.latex.as_str(), formula.display))
        };
        let markup = call().catch(&ctx).map_err(|e| message(&e))?;
        if markup.len() > limits.formula_output { Err("too much markup".into()) } else { Ok(markup) }
    })
}

/// The markup of each formula; `None` for one that takes too much time, memory or room. KaTeX's
/// own error messages are markup too, as in the browser.
pub fn render_all(formulas: &[Formula], limits: &Limits) -> Vec<Option<String>> {
    let mut results = vec![None; formulas.len()];
    let end = Instant::now() + Duration::from_millis(limits.formulas_ms);
    let mut room = limits.output;
    let mut engine: Option<Engine> = None;
    for (formula, result) in formulas.iter().zip(&mut results) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        // A fresh engine after a failure: running out of memory leaves an uncertain state.
        let ready = match engine.take() {
            Some(e) => e,
            None => match start(limits) {
                Ok(e) => e,
                Err(_) => break,
            },
        };
        ready.allow(left.min(Duration::from_millis(limits.formula_ms)));
        if let Ok(markup) = render(&ready, formula, limits)
            && !ready.expired()
        {
            if markup.len() > room {
                break;
            }
            room -= markup.len();
            *result = Some(markup);
            engine = Some(ready);
        }
    }
    results
}

/// Whether the request is within the limits.
pub fn check(formulas: &[Formula], limits: &Limits) -> Result<(), Error> {
    if formulas.len() > limits.formulas || formulas.iter().map(|f| f.latex.len()).sum::<usize>() > limits.script_bytes {
        return Err(Error::TooLarge("formulas"));
    }
    Ok(())
}
