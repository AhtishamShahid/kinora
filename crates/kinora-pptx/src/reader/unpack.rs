//! Reading the parts of an Office file, which can be far larger than the file itself.

use std::io::{self, Read};

/// Most elements (with attributes, where these are kept) read from one part: each takes much more
/// memory than its few bytes of text.
pub const MAX_ELEMENTS: usize = 1_000_000;

/// How much larger than the file its parts may be. Pictures and films, which make decks large, are
/// compressed already; the text of the largest documents stays below this.
const MAX_GROWTH: u64 = 256 << 20;

/// What may still be unpacked from one file.
#[derive(Debug)]
pub struct Budget {
    left: u64,
    exceeded: bool,
}

impl Budget {
    /// For a file of `size` bytes.
    #[must_use]
    pub fn new(size: u64) -> Self {
        Self { left: size.saturating_add(MAX_GROWTH), exceeded: false }
    }

    /// The contents of `part`. The size that the file claims for it is not trusted.
    pub fn read(&mut self, part: impl Read) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        let read = part.take(self.left + 1).read_to_end(&mut data);
        self.spend(data.len() as u64)?;
        read.map(|_| data)
    }

    /// Reads `part` to check it, and keeps nothing.
    pub fn skip(&mut self, part: impl Read) -> io::Result<()> {
        let read = io::copy(&mut part.take(self.left + 1), &mut io::sink())?;
        self.spend(read)
    }

    fn spend(&mut self, size: u64) -> io::Result<()> {
        if let Some(left) = self.left.checked_sub(size) {
            self.left = left;
            return Ok(());
        }
        self.exceeded = true;
        Err(io::Error::other("the parts of the file are too large"))
    }

    /// Whether something was refused for its size.
    #[must_use]
    pub fn exceeded(&self) -> bool {
        self.exceeded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_at_the_limit() {
        let mut budget = Budget { left: 10, exceeded: false };
        assert_eq!(budget.read(&b"1234"[..]).expect("part"), b"1234");
        budget.skip(&b"123456"[..]).expect("part");
        assert!(!budget.exceeded());
        assert!(budget.read(io::repeat(0)).is_err());
        assert!(budget.exceeded());
    }
}
