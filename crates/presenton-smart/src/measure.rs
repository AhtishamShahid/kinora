//! Widths of canvas text. Chart.js places axes, legends and labels by them, so they have to be
//! those of the fonts the chart is painted in, which only the caller has.

use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Longest text that is asked about, in bytes.
const LONGEST: usize = 1000;
/// Questions of one deck; the script side remembers the answers.
const MOST: usize = 20_000;

/// How wide is `text` in this font?
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    /// A CSS family list.
    pub family: String,
    pub size: f64,
    pub weight: f64,
    pub italic: bool,
    pub text: String,
}

impl Question {
    /// Whether it is worth asking; whoever answers can rely on nothing else.
    #[must_use]
    pub fn sensible(&self) -> bool {
        self.text.len() <= LONGEST && self.family.len() <= LONGEST && self.size > 0.0 && self.size < 2000.0 && (1.0..=1000.0).contains(&self.weight)
    }
}

/// The asking end, on the thread of the engine.
pub(crate) struct Asker {
    pub questions: mpsc::Sender<Question>,
    pub answers: mpsc::Receiver<Option<f64>>,
    asked: Cell<usize>,
    /// Time spent waiting since it was last taken.
    waited: RefCell<Duration>,
}

impl Asker {
    pub fn new(questions: mpsc::Sender<Question>, answers: mpsc::Receiver<Option<f64>>) -> Self {
        Self { questions, answers, asked: Cell::new(0), waited: RefCell::default() }
    }

    pub fn ask(&self, question: Question) -> Option<f64> {
        if self.asked.get() >= MOST || !question.sensible() {
            return None;
        }
        self.asked.set(self.asked.get() + 1);
        let start = Instant::now();
        self.questions.send(question).ok()?;
        let answer = self.answers.recv().ok()?;
        *self.waited.borrow_mut() += start.elapsed();
        answer.filter(|w| w.is_finite() && *w >= 0.0)
    }

    pub fn take_waited(&self) -> Duration {
        std::mem::take(&mut *self.waited.borrow_mut())
    }
}
