//! The text of an inline formatting context after white-space processing (css-text-3 §4), with
//! what is in it besides characters: atomic inlines, edges of inline boxes, forced breaks,
//! floats and the places of absolutely positioned boxes.

use super::boxstyle::Display;
use super::dom::NodeData;
use super::engine::{Engine, Gap, Lu};

/// Stands for an object in the text; parley puts an inline box there.
pub const EDGE: char = '\u{fffc}';
/// Forbids a line break where there would be one only because of an object.
const JOIN: char = '\u{2060}';
/// Allows one.
const SPLIT: char = '\u{200b}';

/// A character of a text node: offset in the paragraph and where it comes from.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub start: usize,
    pub end: usize,
    pub node: usize,
    pub byte: usize,
}

/// Text of one text node, styled by `el`.
#[derive(Debug, Clone, Copy)]
pub struct Range {
    pub start: usize,
    pub end: usize,
    pub node: usize,
    pub el: usize,
    /// Innermost inline box around it, as an index into [`Para::inlines`].
    pub inline: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct InlineSpan {
    pub el: usize,
    pub start: usize,
    pub end: usize,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Object {
    /// Inline block, image, …
    Atomic,
    /// Margin, border and padding at the start of an inline box.
    Open,
    Close,
}

#[derive(Debug, Clone, Copy)]
pub struct Placed {
    pub kind: Object,
    pub el: usize,
    pub at: usize,
    pub parent: Option<usize>,
    pub width: Lu,
    pub height: Lu,
    /// Baseline from the margin box top.
    pub baseline: Lu,
}

/// A forced break, a float or an absolutely positioned box.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    pub el: usize,
    pub at: usize,
    pub parent: Option<usize>,
    /// Inline-level before it was positioned.
    pub inline: bool,
}

#[derive(Debug, Default)]
pub struct Para {
    pub text: String,
    sources: Vec<Source>,
    pub ranges: Vec<Range>,
    pub inlines: Vec<InlineSpan>,
    pub objects: Vec<Placed>,
    pub breaks: Vec<Mark>,
    pub floats: Vec<Mark>,
    pub marks: Vec<Mark>,
    /// Text nodes that took part (all of them, even fully collapsed).
    pub nodes: Vec<usize>,
    /// Characters that are not from the document.
    controls: Vec<usize>,
    /// A line exists although nothing is on it: a lone preserved newline.
    pub forced_line: bool,
}

/// State of white-space collapsing.
struct Collect<'a, 'r> {
    e: &'a mut Engine<'r>,
    p: Para,
    /// A collapsible space here would be removed: after another one, or at a line start.
    after_space: bool,
    /// The last collapsible space, while nothing but edges follows it.
    trailing: Option<usize>,
    /// Last character of the document's text.
    last: Option<char>,
    /// Whether the next letter starts a word (`capitalize`).
    word_start: bool,
}

impl Para {
    pub fn collect(e: &mut Engine<'_>, root: usize) -> Self {
        let mut c = Collect { e, p: Self::default(), after_space: true, trailing: None, last: None, word_start: true };
        c.children(root, None);
        c.drop_trailing_space();
        let mut p = c.p;
        // The line after a final break does not exist.
        if p.text.ends_with('\n') {
            p.text.pop();
            let n = p.text.len();
            p.sources.retain(|s| s.start < n);
            for r in &mut p.ranges {
                r.end = r.end.min(n);
            }
            for i in &mut p.inlines {
                i.end = i.end.min(n);
                i.start = i.start.min(n);
            }
            p.ranges.retain(|r| r.start < r.end);
            p.forced_line = true;
        }
        p
    }

    pub fn is_control(&self, at: usize) -> bool {
        self.controls.binary_search(&at).is_ok()
    }

    /// Where the character at `at` comes from.
    pub fn source(&self, at: usize) -> Option<Source> {
        let k = self.sources.partition_point(|s| s.end <= at);
        self.sources.get(k).copied()
    }

    pub fn sources(&self, start: usize, end: usize) -> &[Source] {
        let lo = self.sources.partition_point(|s| s.start < start);
        let hi = lo + self.sources[lo..].partition_point(|s| s.start < end);
        &self.sources[lo..hi]
    }
}

impl Collect<'_, '_> {
    fn children(&mut self, el: usize, inline: Option<usize>) {
        for c in self.e.kids[el].clone() {
            if let NodeData::Text(t) = &self.e.dom.nodes[c].data {
                let t = t.clone();
                // Through `display: contents`, whose styles count although it has no box.
                let styled = self.e.dom.nodes[c].parent.filter(|&p| self.e.has_box(p)).unwrap_or(el);
                self.text(c, styled, inline, &t);
                continue;
            }
            if !self.e.has_box(c) {
                continue;
            }
            let b = &self.e.bs[c];
            let mark = Mark { el: c, at: self.p.text.len(), parent: inline, inline: b.was_inline };
            if b.is_abs() {
                self.p.marks.push(mark);
                continue;
            }
            if b.is_floating() {
                self.p.floats.push(mark);
                continue;
            }
            let display = b.display;
            let tag = self.e.dom.element(c).map(|x| x.tag.clone()).unwrap_or_default();
            match tag.as_str() {
                "br" => {
                    self.drop_trailing_space();
                    self.p.breaks.push(Mark { at: self.p.text.len(), ..mark });
                    self.control('\n');
                    self.after_space = true;
                    self.last = None;
                }
                "wbr" => {
                    self.p.breaks.push(mark);
                    self.control(SPLIT);
                }
                _ if display == Display::Inline && !self.e.is_replaced_box(c) => self.inline_box(c, inline),
                _ => self.object(Object::Atomic, c, inline),
            }
        }
    }

    fn inline_box(&mut self, c: usize, parent: Option<usize>) {
        let k = self.p.inlines.len();
        self.p.inlines.push(InlineSpan { el: c, start: self.p.text.len(), end: 0, parent });
        // The edges depend on the containing block only through percentages.
        let b = &self.e.bs[c];
        let (f, m) = (b.frame(6400), b.margin_px(6400));
        let (left, right) = (f.left != 0 || m.left != 0, f.right != 0 || m.right != 0);
        let (open, close) = if b.rtl { (right, left) } else { (left, right) };
        let isolate = self.e.styles[c].as_ref().map_or("normal", |s| s.get("unicode-bidi")).to_owned();
        let rtl = b.rtl;
        if open {
            self.object(Object::Open, c, Some(k));
        }
        let (start, end) = match (isolate.as_str(), rtl) {
            ("isolate", false) => ("\u{2066}", "\u{2069}"),
            ("isolate", true) => ("\u{2067}", "\u{2069}"),
            ("plaintext", _) => ("\u{2068}", "\u{2069}"),
            ("embed", false) => ("\u{202a}", "\u{202c}"),
            ("embed", true) => ("\u{202b}", "\u{202c}"),
            ("bidi-override", false) => ("\u{202d}", "\u{202c}"),
            ("bidi-override", true) => ("\u{202e}", "\u{202c}"),
            ("isolate-override", false) => ("\u{2068}\u{202d}", "\u{202c}\u{2069}"),
            ("isolate-override", true) => ("\u{2068}\u{202e}", "\u{202c}\u{2069}"),
            _ => ("", ""),
        };
        start.chars().for_each(|c| self.control(c));
        self.children(c, Some(k));
        end.chars().for_each(|c| self.control(c));
        if close {
            self.object(Object::Close, c, Some(k));
        }
        self.p.inlines[k].end = self.p.text.len();
    }

    /// A character of our own.
    fn control(&mut self, c: char) {
        self.p.controls.push(self.p.text.len());
        self.p.text.push(c);
    }

    fn object(&mut self, kind: Object, el: usize, parent: Option<usize>) {
        if kind == Object::Close {
            // Never at the start of a line.
            self.control(JOIN);
        }
        self.p.objects.push(Placed { kind, el, at: self.p.text.len(), parent, width: 0, height: 0, baseline: 0 });
        self.p.text.push(EDGE);
        match kind {
            Object::Atomic => {
                self.after_space = false;
                self.trailing = None;
                self.last = Some(EDGE);
                self.word_start = true;
            }
            Object::Open => self.control(JOIN),
            // Whether a line may end here is up to the characters around; see `push`.
            Object::Close => {}
        }
    }

    /// Remove a collapsible space at the end of a line.
    fn drop_trailing_space(&mut self) {
        let Some(at) = self.trailing.take() else { return };
        let p = &mut self.p;
        p.text.remove(at);
        p.sources.retain(|s| s.start != at);
        let fix = |v: &mut usize| {
            if *v > at {
                *v -= 1;
            }
        };
        for s in &mut p.sources {
            fix(&mut s.start);
            fix(&mut s.end);
        }
        for r in &mut p.ranges {
            fix(&mut r.start);
            fix(&mut r.end);
        }
        p.ranges.retain(|r| r.start < r.end);
        for i in &mut p.inlines {
            fix(&mut i.start);
            fix(&mut i.end);
        }
        p.objects.iter_mut().for_each(|o| fix(&mut o.at));
        p.controls.iter_mut().for_each(fix);
        for m in p.breaks.iter_mut().chain(&mut p.floats).chain(&mut p.marks) {
            fix(&mut m.at);
        }
    }

    fn text(&mut self, node: usize, el: usize, inline: Option<usize>, t: &str) {
        self.p.nodes.push(node);
        let b = &self.e.bs[el];
        let (collapse, keep_newlines, no_wrap) = (b.collapse_spaces, b.keep_newlines, b.nowrap);
        let case = self.e.styles[el].as_ref().map_or("none", |s| s.get("text-transform")).to_owned();
        // Tabs, soft hyphens that do nothing or right to left, and scripts whose words only a dictionary tells apart.
        let undivided = |c: char| matches!(u32::from(c), 0xe00..=0xeff | 0x1000..=0x109f | 0x1780..=0x17ff);
        let undivided_word = t.contains(super::hyphen::SOFT_HYPHEN) && (self.e.bs[el].rtl || self.e.styles[el].as_ref().is_some_and(|s| s.get("hyphens") == "none"));
        if undivided_word || t.chars().any(undivided) || !collapse && t.contains('\t') {
            self.e.note_gap(el, Gap::TextFeature);
        }
        let start = self.p.text.len();
        let mut buf = String::new();
        let skip = self.e.letter_of.get(&node).map_or(0, |l| l.1);
        for (byte, ch) in t.char_indices().skip_while(|c| c.0 < skip) {
            buf.clear();
            if matches!(ch, '\r') && !collapse {
                continue;
            }
            if collapse && matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                if ch == '\n' && keep_newlines {
                    self.drop_trailing_space();
                    self.push(node, byte, "\n");
                    self.after_space = true;
                } else if !self.after_space {
                    self.trailing = Some(self.p.text.len());
                    self.push(node, byte, " ");
                    self.after_space = true;
                }
                self.word_start = true;
                continue;
            }
            match case.as_str() {
                "uppercase" => buf.extend(ch.to_uppercase()),
                "lowercase" => buf.extend(ch.to_lowercase()),
                "capitalize" if self.word_start && ch.is_alphanumeric() => buf.extend(ch.to_uppercase()),
                "math-auto" if ch.len_utf8() == t.len() => buf.push(super::math::italic(ch)),
                _ => buf.push(ch),
            }
            self.word_start = !(ch.is_alphanumeric() || matches!(ch, '\'' | '\u{2019}' | '_') || !ch.is_whitespace() && !self.word_start && !matches!(ch, '-' | '/' | '('));
            let text = std::mem::take(&mut buf);
            self.edge_break(text.chars().next(), no_wrap);
            self.push(node, byte, &text);
            self.after_space = false;
            self.trailing = None;
            buf = text;
        }
        let end = self.p.text.len();
        let start = start.min(end);
        if end > start {
            self.p.ranges.push(Range { start, end, node, el, inline });
        }
    }

    fn push(&mut self, node: usize, byte: usize, s: &str) {
        let start = self.p.text.len();
        self.p.text.push_str(s);
        self.last = s.chars().next_back();
        self.p.sources.push(Source { start, end: self.p.text.len(), node, byte });
    }

    /// After the closing edge of an inline box, allow or forbid a break before `next` as if the
    /// edge were not there; likewise before an opening edge.
    fn edge_break(&mut self, next: Option<char>, no_wrap: bool) {
        let n = self.p.text.len();
        let Some(o) = self.p.objects.last().filter(|o| o.kind != Object::Atomic) else { return };
        let tail = o.at + EDGE.len_utf8() + if o.kind == Object::Open { JOIN.len_utf8() } else { 0 };
        if tail != n {
            return;
        }
        // The run of edges since the last character.
        let mut k = self.p.objects.len();
        let mut from = n;
        let mut opens_only = true;
        while k > 0 {
            let o = &self.p.objects[k - 1];
            let len = EDGE.len_utf8() + if o.kind == Object::Open { JOIN.len_utf8() } else { 0 };
            if o.kind == Object::Atomic || o.at + len != from {
                break;
            }
            opens_only &= o.kind == Object::Open;
            from = o.at - if o.kind == Object::Close { JOIN.len_utf8() } else { 0 };
            k -= 1;
        }
        let allowed = !no_wrap && breaks_between(self.last, next);
        if opens_only {
            // Break before the first edge or nowhere.
            if !allowed && from > 0 && self.last.is_some() {
                self.insert_control(from, JOIN);
            }
        } else {
            self.control(if allowed { SPLIT } else { JOIN });
        }
    }

    fn insert_control(&mut self, at: usize, c: char) {
        let len = c.len_utf8();
        let p = &mut self.p;
        p.text.insert(at, c);
        let fix = |v: &mut usize| {
            if *v >= at {
                *v += len;
            }
        };
        p.objects.iter_mut().for_each(|o| fix(&mut o.at));
        p.controls.iter_mut().for_each(fix);
        let k = p.controls.partition_point(|&v| v < at);
        p.controls.insert(k, at);
        for i in &mut p.inlines {
            fix(&mut i.start);
            if i.end > at {
                i.end += len;
            }
        }
        for m in p.breaks.iter_mut().chain(&mut p.floats).chain(&mut p.marks) {
            fix(&mut m.at);
        }
        // Text ranges and sources all end before `at`.
    }
}

/// Whether a line may break between two characters (the common cases of UAX 14).
fn breaks_between(a: Option<char>, b: Option<char>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return true };
    let ideographic = |c: char| matches!(u32::from(c), 0x2e80..=0x2fff | 0x3040..=0x30ff | 0x3400..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff | 0x20000..=0x3ffff);
    let closing = |c: char| matches!(c, ')' | ']' | '}' | ',' | '.' | '!' | '?' | ':' | ';' | '\u{3001}' | '\u{3002}' | '\u{300d}' | '\u{ff09}' | '\u{ff0c}' | '\u{2019}' | '\u{201d}' | '%');
    let opening = |c: char| matches!(c, '(' | '[' | '{' | '\u{300c}' | '\u{ff08}' | '\u{2018}' | '\u{201c}');
    if b.is_whitespace() {
        return false;
    }
    if a == ' ' || a == SPLIT {
        return true;
    }
    if a == '\u{a0}' || b == '\u{a0}' || closing(b) || opening(a) {
        return false;
    }
    if a == EDGE || b == EDGE {
        return true;
    }
    ideographic(a) || ideographic(b) || matches!(a, '\u{2014}' | '\u{2013}') || a == '-' && b.is_alphabetic()
}
