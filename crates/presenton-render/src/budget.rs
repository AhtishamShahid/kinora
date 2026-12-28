//! How much work one picture may take. Snapshots come from pages that are not under our
//! control, and a small page can ask for a lot of work: layers in layers, blurs, tiles.
//!
//! Work is counted rather than timed, so that the same page always gives the same result. A
//! unit is about a nanosecond on a machine of 2025. Once the budget is used up, canvases stop
//! drawing, painters stop early, and the renderer returns [`crate::Error::TooMuchWork`].

use std::cell::Cell;
use std::rc::Rc;

/// Work for one picture or page. The most expensive slide of the parity decks takes a seventh
/// of it at twice its size, and a page of a PDF much less.
pub const PICTURE: u64 = 6_000_000_000;
/// Work for all pictures of one renderer.
pub const RENDERER: u64 = 10 * PICTURE;
/// Pixels of the layers open at one time: 240 MB, or 16 layers of a slide at twice its size.
const LIVE: u64 = 60_000_000;
/// Stacking contexts inside each other, far fewer than fit on the stack.
const DEPTH: u32 = 200;

/// Work per pixel.
pub mod cost {
    /// Filling with one colour, or making a clip.
    pub const FILL: u64 = 1;
    /// A new layer, and drawing it onto the one below.
    pub const LAYER: u64 = 4;
    /// The same with a blend mode.
    pub const BLEND: u64 = 12;
    /// Gradients and pictures.
    pub const SHADE: u64 = 10;
    /// Conic gradients, computed at nine places per pixel.
    pub const CONIC: u64 = 150;
    pub const DECODE: u64 = 10;
    /// A filter function.
    pub const FILTER: u64 = 10;
    /// A blur: three passes both ways.
    pub const BLUR: u64 = 70;
    /// Not a pixel, but a point of a path, a character or a box.
    pub const ITEM: u64 = 200;
}

#[derive(Debug, Default)]
struct State {
    left: Cell<u64>,
    live: Cell<u64>,
    depth: Cell<u32>,
}

/// The work left. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct Budget(Rc<State>);

impl Budget {
    #[must_use]
    pub fn new(units: u64) -> Self {
        let budget = Self::default();
        budget.0.left.set(units);
        budget
    }

    /// Take work out of the budget; `false` if there is not enough left to do it.
    #[must_use]
    pub fn spend(&self, units: u64) -> bool {
        let left = self.0.left.get().saturating_sub(units);
        self.0.left.set(left);
        left > 0
    }

    #[must_use]
    pub fn left(&self) -> u64 {
        self.0.left.get()
    }

    #[must_use]
    pub fn exhausted(&self) -> bool {
        self.left() == 0
    }

    /// Start a picture with `units` of work.
    pub(crate) fn refill(&self, units: u64) {
        self.0.left.set(units);
        self.0.live.set(0);
        self.0.depth.set(0);
    }

    /// Open a layer of `pixels`; `false` if there are too many.
    pub(crate) fn open(&self, pixels: u64) -> bool {
        let live = self.0.live.get() + pixels;
        if live > LIVE {
            self.0.left.set(0);
            return false;
        }
        self.0.live.set(live);
        true
    }

    pub(crate) fn close(&self, pixels: u64) {
        self.0.live.set(self.0.live.get().saturating_sub(pixels));
    }

    /// Go into a stacking context; `false` if that is too deep.
    pub(crate) fn enter(&self) -> bool {
        let depth = self.0.depth.get() + 1;
        self.0.depth.set(depth);
        if depth > DEPTH {
            self.0.left.set(0);
        }
        self.spend(cost::ITEM)
    }

    pub(crate) fn leave(&self) {
        self.0.depth.set(self.0.depth.get().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, DEPTH, LIVE};

    #[test]
    fn clones_share_the_work() {
        let budget = Budget::new(10);
        assert!(budget.clone().spend(9));
        assert_eq!(budget.left(), 1);
        assert!(!budget.spend(1) && budget.exhausted());
    }

    #[test]
    fn layers_and_depth_are_limited() {
        let budget = Budget::new(u64::MAX);
        assert!(budget.open(LIVE));
        budget.close(LIVE);
        assert!(budget.open(LIVE) && !budget.open(1) && budget.exhausted());
        budget.refill(u64::MAX);
        assert!((0..DEPTH).all(|_| budget.enter()));
        assert!(!budget.enter() && budget.exhausted());
    }
}
