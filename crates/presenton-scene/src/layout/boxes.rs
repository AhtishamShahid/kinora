//! The box tree: which boxes layout walks, and in which order. It differs from the document
//! where CSS says so: `display: contents` vanishes, `::before`, `::after` and markers appear,
//! text among blocks gets anonymous blocks, and tables get the rows and cells their markup
//! leaves out. Generated boxes live in the document's arena but not in its child lists, so
//! selectors and the snapshot never see them.

use super::boxstyle::{BoxStyle, Display, Float};
use super::css::{split_ws, unquote};
use super::dom::{DomNode, Element, NodeData};
use super::engine::{Engine, Gap, Geo, SKIP_TAGS, is_replaced};
use super::sizing::Cache;
use super::style::Style;

/// Tag of generated boxes.
pub const GENERATED_TAG: &str = "presenton-generated";

/// Where a box comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Role {
    /// An element (or text node) of the document.
    #[default]
    Element,
    /// An anonymous box with this `display`.
    Anonymous(&'static str),
    Before,
    After,
    /// `::first-letter` of this block container.
    FirstLetter(usize),
    /// The marker of a list item with `list-style-position: inside`.
    Marker,
}

impl Engine<'_> {
    pub(super) fn build_boxes(&mut self) {
        let n = self.dom.nodes.len();
        self.kids = vec![Vec::new(); n];
        self.up = (0..n).map(|i| self.dom.nodes[i].parent).collect();
        self.role = vec![Role::Element; n];
        // Containers whose children are still to be arranged.
        let mut todo = vec![0];
        while let Some(i) = todo.pop() {
            let mut kids = Vec::new();
            self.gather(i, i, &mut kids);
            for &k in &kids {
                self.up[k] = Some(i);
            }
            self.kids[i] = kids;
            let elements = self.kids[i].iter().copied().filter(|&c| self.dom.element(c).is_some_and(|e| !is_replaced(&e.tag)));
            todo.extend(elements);
        }
        self.split_first_letters();
        self.mark_block_inlines();
        self.arrange_under(0);
        self.abs = self.box_descendants(0).into_iter().filter(|&i| self.has_box(i) && self.bs[i].is_abs()).collect();
        for i in self.box_descendants(0) {
            if self.has_box(i) && self.bs[i].is_floating() {
                let mut root = self.up[i];
                while let Some(r) = root {
                    if self.is_bfc_root(r) {
                        self.float_roots.insert(r);
                        break;
                    }
                    root = self.up[r];
                }
            }
        }
    }

    /// Whether `i` is an element that generates a box.
    pub fn has_box(&self, i: usize) -> bool {
        self.styles[i].is_some()
    }

    pub fn is_text(&self, i: usize) -> bool {
        matches!(self.dom.nodes[i].data, NodeData::Text(_))
    }

    /// Boxes under `i` in pre-order; the document's nodes before the box tree is built.
    pub fn box_descendants(&self, i: usize) -> Vec<usize> {
        if self.kids.is_empty() {
            return self.dom.descendants(i);
        }
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.kids[i].iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.kids[n].iter().rev().copied());
        }
        out
    }

    /// Generated boxes under `root`, outer ones first.
    pub(super) fn generated_under(&self, root: usize) -> Vec<usize> {
        if self.kids.is_empty() {
            return Vec::new();
        }
        self.box_descendants(root).into_iter().filter(|&i| self.role[i] != Role::Element && !self.is_text(i)).collect()
    }

    /// Children of `i` that make boxes, with those of `display: contents` children in place.
    fn gather(&mut self, i: usize, owner: usize, out: &mut Vec<usize>) {
        if self.role[i] == Role::Element && matches!(self.dom.nodes[i].data, NodeData::Element(_)) {
            if self.styles[i].as_ref().is_some_and(|s| self.bs[i].display == Display::ListItem && s.get("list-style-position") == "inside")
                && let Some(text) = self.marker_label(i)
            {
                out.push(self.marker(i, owner, text));
            }
            if let Some(content) = self.before[i].as_ref().map(|s| s.get("content").to_owned()) {
                out.push(self.pseudo(i, owner, Role::Before, &content));
            }
        }
        // Closed `<details>` show their summary only.
        let closed = self.dom.element(i).is_some_and(|e| e.tag == "details" && e.attr("open").is_none());
        for c in if self.role[i] == Role::Element { self.dom.nodes[i].children.clone() } else { self.kids[i].clone() } {
            match &self.dom.nodes[c].data {
                _ if closed && self.dom.element(c).is_none_or(|e| e.tag != "summary") => {}
                NodeData::Text(_) => out.push(c),
                NodeData::Element(e) if self.has_box(c) && !SKIP_TAGS.contains(&e.tag.as_str()) => {
                    if self.bs[c].display == Display::Contents && !is_replaced(&e.tag) {
                        self.up[c] = Some(owner);
                        self.gather(c, owner, out);
                    } else {
                        out.push(c);
                    }
                }
                _ => {}
            }
        }
        if self.role[i] == Role::Element
            && let Some(content) = self.after[i].as_ref().map(|s| s.get("content").to_owned())
        {
            out.push(self.pseudo(i, owner, Role::After, &content));
        }
    }

    fn pseudo(&mut self, element: usize, owner: usize, role: Role, content: &str) -> usize {
        let mut text = String::new();
        for t in split_ws(content) {
            match t {
                "/" => break,
                "open-quote" => text.push('\u{201c}'),
                "close-quote" => text.push('\u{201d}'),
                "no-open-quote" | "no-close-quote" => {}
                _ if t.starts_with(['"', '\'']) => text.push_str(&super::css::css_unescape(unquote(t))),
                _ => {
                    let attr = t.strip_prefix("attr(").and_then(|a| a.strip_suffix(')')).and_then(|a| self.dom.element(element)?.attr(a.trim()));
                    match attr {
                        Some(v) => text.push_str(v),
                        None => self.note_gap(element, Gap::GeneratedContent),
                    }
                }
            }
        }
        // The pseudo-element inherits from `element` even when that is `display: contents`.
        let id = self.generate(owner, role, "inline", (!text.is_empty()).then_some(text));
        self.up[id] = Some(element);
        self.style_generated(id);
        self.up[id] = Some(owner);
        self.made_by.insert((element, role), id);
        id
    }

    /// Give the first letter of each block with `::first-letter` styles a box of its own, in
    /// front of the text it is taken from.
    fn split_first_letters(&mut self) {
        let mut blocks: Vec<usize> = self.first_letter.keys().copied().filter(|&b| self.has_box(b) && self.bs[b].display.is_block_container()).collect();
        blocks.sort_unstable();
        for b in blocks.into_iter().rev() {
            let mut at = b;
            // Down the first in-flow boxes to the first text.
            let text = loop {
                let first = self.kids[at].iter().copied().find(|&c| {
                    if self.is_text(c) { !self.whitespace_only(c, at) } else { self.has_box(c) && self.bs[c].in_flow() }
                });
                match first {
                    Some(c) if self.is_text(c) => break c,
                    Some(c) if !self.is_replaced_box(c) && (self.bs[c].display == Display::Inline || self.bs[c].display.is_block_container()) => at = c,
                    _ => break usize::MAX,
                }
            };
            let Some(NodeData::Text(t)) = self.dom.nodes.get(text).map(|n| &n.data) else { continue };
            let start = t.len() - t.trim_start().len();
            // Punctuation around the letter belongs to it.
            let mark = |c: char| !c.is_alphanumeric() && !c.is_whitespace();
            let rest = &t[start..];
            let letter = rest.find(|c| !mark(c)).unwrap_or(rest.len());
            let after = rest[letter..].chars().next().filter(|c| !c.is_whitespace()).map_or(letter, |c| letter + c.len_utf8());
            let end = start + after + rest[after..].find(|c| !mark(c)).unwrap_or(rest.len() - after);
            if letter == after || self.letter_of.contains_key(&text) {
                continue;
            }
            let own = t[..end].to_owned();
            let id = self.generate(at, Role::FirstLetter(b), "inline", Some(own));
            self.style_generated(id);
            self.letter_of.insert(text, (self.kids[id][0], end));
            if let Some(k) = self.kids[at].iter().position(|&c| c == text) {
                self.kids[at].insert(k, id);
            }
        }
    }

    /// A new box in `owner`, with a text child if there is text.
    fn generate(&mut self, owner: usize, role: Role, display: &'static str, text: Option<String>) -> usize {
        let tag = GENERATED_TAG.to_owned();
        let id = self.push_node(owner, role, NodeData::Element(Element { tag, attrs: Vec::new(), ns: super::dom::Namespace::Html }));
        if let Some(t) = text {
            let t = self.push_node(id, role, NodeData::Text(t));
            self.kids[id].push(t);
        }
        if matches!(role, Role::Anonymous(_) | Role::Marker) {
            self.style_generated(id);
            if role == Role::Marker {
                self.bs[id].display = Display::Inline;
            }
        }
        debug_assert!(!display.is_empty());
        id
    }

    fn push_node(&mut self, up: usize, role: Role, data: NodeData) -> usize {
        let id = self.dom.nodes.len();
        self.dom.nodes.push(DomNode { parent: Some(up), children: Vec::new(), data });
        self.styles.push(None);
        self.before.push(None);
        self.after.push(None);
        self.bs.push(BoxStyle::default());
        self.geo.push(Geo::default());
        self.cache.push(Cache::default());
        self.kids.push(Vec::new());
        self.up.push(Some(up));
        self.role.push(role);
        id
    }

    pub(super) fn anonymous(&mut self, owner: usize, display: &'static str, kids: Vec<usize>) -> usize {
        let id = self.generate(owner, Role::Anonymous(display), display, None);
        for &k in &kids {
            self.up[k] = Some(id);
        }
        self.kids[id] = kids;
        id
    }

    /// The box of an inside marker. Symbols are drawn by the browser: a box as wide as Chromium
    /// makes them, with a margin.
    fn marker(&mut self, li: usize, owner: usize, text: String) -> usize {
        if !text.is_empty() {
            return self.generate(owner, Role::Marker, "inline", Some(text));
        }
        let id = self.generate(owner, Role::Marker, "inline", None);
        let (Some(s), true) = (self.styles[id].clone(), self.bs[id].display == Display::Inline) else { return id };
        let ascent = self.fonts.stack(&s.families(), s.font_weight(), s.italic()).first().map_or(0.0, |&f| self.fonts.faces[f].metrics(s.used_size()).ascent);
        let disclosure = self.styles[li].as_ref().is_some_and(|s| s.get("list-style-type").starts_with("disclosure"));
        let (width, after) = if disclosure {
            ((ascent * 2.0 / 3.0).floor(), (ascent * 0.4).floor())
        } else {
            (f32::midpoint(ascent * 2.0 / 3.0, 1.0).floor() + 2.0, s.font_size.floor() - 1.0)
        };
        self.bs[id].padding.right = super::boxstyle::LenPct { px: width + after, pct: 0.0 };
        id
    }

    /// What the marker of a list item says; empty for symbols.
    pub(super) fn marker_label(&self, li: usize) -> Option<String> {
        let own = self.marker.get(&li).map(|s| s.get("content")).unwrap_or_default();
        match own {
            "none" => None,
            _ if own.starts_with(['"', '\'']) => Some(super::css::css_unescape(unquote(own))),
            _ => self.marker_text(li),
        }
    }

    /// Text of a marker of the list item's style; empty for symbols.
    fn marker_text(&self, li: usize) -> Option<String> {
        let kind = self.styles[li].as_ref()?.get("list-style-type");
        Some(match kind {
            "none" => return None,
            "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed" => String::new(),
            _ if kind.starts_with(['"', '\'']) => unquote(kind).to_owned(),
            _ => format!("{}. ", ordinal(self.list_index(li), kind)),
        })
    }

    /// The number of a list item.
    fn list_index(&self, li: usize) -> i32 {
        let attr = |i: usize, name: &str| self.dom.element(i).and_then(|e| e.attr(name)).and_then(|v| v.trim().parse::<i32>().ok());
        let Some(list) = self.dom.nodes[li].parent else { return 1 };
        let mut n = attr(list, "start").unwrap_or(1).saturating_sub(1);
        for c in self.dom.element_children(list) {
            if self.has_box(c) && self.dom.element(c).is_some_and(|e| e.tag == "li") {
                n = attr(c, "value").unwrap_or(n.saturating_add(1));
            }
            if c == li {
                break;
            }
        }
        n
    }

    /// Inline boxes with blocks inside are laid out as blocks. That puts the blocks and the text
    /// around them where they belong; only the inline box's own edges differ.
    fn mark_block_inlines(&mut self) {
        for i in self.box_descendants(0).into_iter().rev() {
            if !self.has_box(i) || self.bs[i].display != Display::Inline || self.dom.element(i).is_some_and(|e| is_replaced(&e.tag)) {
                continue;
            }
            let block_inside = self.kids[i].iter().any(|&c| self.has_box(c) && self.bs[c].in_flow() && !self.bs[c].display.is_inline_level());
            if block_inside {
                self.block_inlines.insert(i);
                self.bs[i].display = Display::Block;
                let b = &self.bs[i];
                let edges = b.frame(0) != super::boxstyle::Edges::default() || b.margin_px(0) != super::boxstyle::Edges::default();
                // Text beside it would share its first and last line.
                let beside = self.up[i].is_some_and(|p| {
                    self.kids[p].iter().any(|&c| c != i && if self.is_text(c) { !self.whitespace_only(c, p) } else { self.has_box(c) && self.bs[c].in_flow() && self.bs[c].display.is_inline_level() })
                });
                if edges || beside {
                    self.note_gap(i, Gap::AtomicInline);
                }
            }
        }
    }

    /// Wrap children where the container's layout needs it, from the outside in.
    fn arrange_under(&mut self, root: usize) {
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            if self.has_box(i) || i == root {
                self.arrange(i);
            }
            todo.extend(self.kids[i].iter().copied().filter(|&c| !self.is_text(c)));
        }
    }

    fn arrange(&mut self, i: usize) {
        let display = if self.has_box(i) { self.bs[i].display } else { Display::Block };
        if self.dom.element(i).is_some_and(|e| is_replaced(&e.tag)) || display == Display::Inline {
            return;
        }
        if self.arrange_math(i) {
            return;
        }
        let part = |e: &Self, c: usize| if e.has_box(c) && e.bs[c].in_flow() { e.bs[c].display } else { Display::Block };
        if display.is_table() {
            self.wrap_runs(i, "table-row", |e, c| {
                matches!(part(e, c), Display::RowGroup | Display::Row | Display::Caption | Display::Column | Display::ColumnGroup)
            });
            return;
        }
        if display == Display::RowGroup {
            self.wrap_runs(i, "table-row", |e, c| part(e, c) == Display::Row);
            return;
        }
        if display == Display::Row {
            self.wrap_runs(i, "table-cell", |e, c| part(e, c) == Display::Cell);
            return;
        }
        if matches!(display, Display::Column | Display::ColumnGroup) {
            return;
        }
        // Table parts without a table around them.
        if self.kids[i].iter().any(|&c| part(self, c).is_table_part()) {
            self.wrap_runs(i, "table", |e, c| !part(e, c).is_table_part());
        }
        if display.is_flex() || display.is_grid() {
            self.wrap_runs(i, "block", |e, c| !e.is_text(c));
            return;
        }
        let blocks = self.kids[i].iter().any(|&c| self.has_box(c) && self.bs[c].in_flow() && !self.bs[c].display.is_inline_level());
        if blocks {
            self.wrap_runs(i, "block", |e, c| e.has_box(c) && e.bs[c].in_flow() && !e.bs[c].display.is_inline_level());
        }
    }

    /// Wrap each run of children that do not `belong` in an anonymous box. Runs of nothing but
    /// collapsible white space and out-of-flow boxes stay as they are.
    fn wrap_runs(&mut self, i: usize, display: &'static str, belongs: impl Fn(&Self, usize) -> bool) {
        let kids = std::mem::take(&mut self.kids[i]);
        let mut out = Vec::with_capacity(kids.len());
        let mut run: Vec<usize> = Vec::new();
        for c in kids.into_iter().map(Some).chain([None]) {
            if let Some(c) = c.filter(|&c| !belongs(self, c)) {
                run.push(c);
                continue;
            }
            let empty = |e: &Self, k: usize| if e.is_text(k) { e.whitespace_only(k, i) } else { !e.bs[k].in_flow() };
            if run.iter().all(|&k| empty(self, k)) {
                out.extend(run.drain(..).filter(|&k| !self.is_text(k)));
            } else {
                let wrapped = std::mem::take(&mut run);
                out.push(self.anonymous(i, display, wrapped));
            }
            out.extend(c);
        }
        self.kids[i] = out;
    }

    pub fn whitespace_only(&self, text: usize, parent: usize) -> bool {
        let NodeData::Text(t) = &self.dom.nodes[text].data else { return false };
        let collapse = if self.has_box(parent) { self.bs[parent].collapse_spaces } else { true };
        collapse && t.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
    }

    /// Whether `i`'s children are laid out in lines.
    pub fn has_inline_content(&self, i: usize) -> bool {
        self.kids[i].iter().any(|&c| {
            if self.is_text(c) {
                !self.whitespace_only(c, i)
            } else {
                self.has_box(c) && self.bs[c].in_flow() && self.bs[c].display.is_inline_level()
            }
        })
    }

    /// Whether `i` establishes a block formatting context (or another one of its own).
    pub fn is_bfc_root(&self, i: usize) -> bool {
        if !self.has_box(i) {
            return true;
        }
        let b = &self.bs[i];
        let Some(p) = self.up[i].filter(|&p| self.has_box(p)) else { return true };
        let item = self.bs[p].display.is_flex() || self.bs[p].display.is_grid();
        item || b.is_abs()
            || b.float != Float::None
            || b.scrolls
            || b.columns.is_some()
            || b.orthogonal()
            || self.styles[i].as_ref().is_some_and(|s| matches!(s.get("contain"), "layout" | "paint" | "strict" | "content"))
            || !matches!(b.display, Display::Block | Display::ListItem | Display::Inline)
    }
}

/// A list number in the counter style `kind` (decimal when unknown).
fn ordinal(n: i32, kind: &str) -> String {
    let alphabetic = |first: u8| {
        let mut n = u32::try_from(n).unwrap_or(0);
        let mut out = Vec::new();
        while n > 0 {
            n -= 1;
            out.push(first + u8::try_from(n % 26).unwrap_or(0));
            n /= 26;
        }
        out.iter().rev().map(|&b| char::from(b)).collect::<String>()
    };
    let roman = || {
        const DIGITS: [(i32, &str); 13] = [
            (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"),
            (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
        ];
        let mut left = n;
        let mut out = String::new();
        for (value, digit) in DIGITS {
            while left >= value {
                out.push_str(digit);
                left -= value;
            }
        }
        out
    };
    match kind {
        "lower-alpha" | "lower-latin" if n > 0 => alphabetic(b'a'),
        "upper-alpha" | "upper-latin" if n > 0 => alphabetic(b'A'),
        "lower-roman" if (1..4000).contains(&n) => roman(),
        "upper-roman" if (1..4000).contains(&n) => roman().to_uppercase(),
        "decimal-leading-zero" => format!("{n:02}"),
        _ => n.to_string(),
    }
}

impl Style {
    /// The style of an anonymous box: inherited values from `parent`, initial ones otherwise.
    pub fn anonymous(parent: &Self) -> Self {
        let mut s = Self::initial();
        s.inherit_from(parent);
        s
    }
}
