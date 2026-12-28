//! Smart slides without a browser: the deck document carries each slide's HTML as JSON for
//! `deck-runtime.js`; here it is put into the tree natively. [`SmartDeck::request`] collects what
//! `presenton-smart` needs (Tailwind sources, class names, scripts), [`SmartDeck::apply`] writes its
//! answer back: the generated style sheet, the attributes scripts changed and the charts.

use std::collections::HashMap;

use presenton_export::snapshot::ChartSnapshot;
use presenton_smart::{Node, Request, Response, Slide, Tailwind};
use serde_json::Value;

use super::Gap;
use super::dom::{self, Dom, NodeData};

/// The deck document with its Smart slides' HTML in place.
pub struct SmartDeck {
    pub dom: Dom,
    /// Per Smart slide (deck order) the arena ids of the mount element and its descendants.
    pub slides: Vec<Vec<usize>>,
    /// Mount elements of slides too large to lay out here; they stay empty.
    oversized: Vec<usize>,
    /// Source of the Tailwind style sheet `deck-runtime.js` adds to the page.
    tailwind_style: Option<String>,
}

impl SmartDeck {
    /// Parse a deck document; `None` when it has no Smart slide.
    pub fn parse(html: &str) -> Option<Self> {
        let mut dom = dom::parse(html);
        let deck = deck_json(&dom)?;
        let mut slides = Vec::new();
        let mut oversized = Vec::new();
        for slide in deck.get("smart")?.as_array()? {
            let id = slide.get("instanceId").and_then(Value::as_str)?;
            let markup = slide.get("html").and_then(Value::as_str).unwrap_or("");
            let mount = dom.find(|e| e.attr("data-smart-slide-instance") == Some(id))?;
            let content = dom::parse_fragment(markup);
            if fits(&content, 64, 20_000) {
                dom.graft(mount, &content);
            } else {
                oversized.push(mount);
            }
            let mut nodes = vec![mount];
            nodes.extend(dom.descendants(mount));
            slides.push(nodes);
        }
        let tailwind_style = deck.get("tailwindStyle").and_then(Value::as_str).map(str::to_owned);
        (!slides.is_empty()).then_some(Self { dom, slides, oversized, tailwind_style })
    }

    /// What has to be resolved for this deck.
    pub fn request(&self) -> Request {
        let mut tailwind = Tailwind { styles: self.tailwind_style.iter().cloned().collect(), classes: Vec::new() };
        for i in self.dom.descendants(0) {
            let Some(e) = self.dom.element(i) else { continue };
            if let Some(classes) = e.attr("class") {
                tailwind.classes.extend(classes.split_ascii_whitespace().map(str::to_owned));
            }
        }
        let slides = self
            .slides
            .iter()
            .map(|nodes| {
                let index: HashMap<usize, usize> = nodes.iter().enumerate().map(|(k, &n)| (n, k)).collect();
                let parent = |n: usize| self.dom.nodes[n].parent.and_then(|p| index.get(&p).copied());
                let mut scripts = Vec::new();
                let nodes = nodes
                    .iter()
                    .map(|&n| match &self.dom.nodes[n].data {
                        NodeData::Element(e) => {
                            if e.tag == "script" {
                                let source = self.dom.own_text(n);
                                if !source.trim().is_empty() {
                                    scripts.push(source.trim().to_owned());
                                }
                            }
                            Node::Element { parent: parent(n), tag: e.tag.clone(), attrs: e.attrs.clone() }
                        }
                        NodeData::Text(t) => Node::Text { parent: parent(n), text: t.clone() },
                        NodeData::Document => Node::Text { parent: None, text: String::new() },
                    })
                    .collect();
                Slide { nodes, scripts }
            })
            .collect();
        Request { tailwind, slides, formulas: Vec::new() }
    }

    /// Put `response` into the tree. Returns the document, the charts by canvas element, and
    /// the mount elements of slides that could not be resolved completely.
    pub fn apply(mut self, response: &Response) -> (Dom, HashMap<usize, ChartSnapshot>, Vec<(usize, Gap)>) {
        let mut charts = HashMap::new();
        let mut unresolved: Vec<_> = self.oversized.drain(..).map(|n| (n, Gap::TooLarge)).collect();
        for (k, nodes) in self.slides.iter().enumerate() {
            let Some(result) = response.slides.get(k).filter(|r| r.gaps.is_empty()) else {
                unresolved.push((nodes[0], Gap::SmartScript));
                continue;
            };
            for change in &result.changes {
                if let Some(el) = nodes.get(change.node).and_then(|&n| self.dom.element_mut(n)) {
                    for (name, value) in &change.attrs {
                        el.set_attr(name, value.clone());
                    }
                }
            }
            for canvas in &result.canvases {
                if let Some(&n) = nodes.get(canvas.node) {
                    charts.insert(n, canvas.chart.clone());
                }
            }
        }
        // The Tailwind runtime appends its output to `<head>`.
        let head = self.dom.find(|e| e.tag == "head").unwrap_or(0);
        self.dom.append_style(head, &response.css);
        (self.dom, charts, unresolved)
    }
}

/// Whether markup is small enough for the recursive layout. The limits are far above what fits on
/// a slide.
pub fn fits(content: &Dom, depth: usize, nodes: usize) -> bool {
    const TEXT: usize = 200_000;
    let text: usize = content.nodes.iter().map(|n| if let NodeData::Text(t) = &n.data { t.len() } else { 0 }).sum();
    if content.nodes.len() > nodes || text > TEXT {
        return false;
    }
    let mut level = vec![0usize];
    for _ in 0..depth {
        level = level.iter().flat_map(|&n| content.nodes[n].children.iter().copied()).collect();
        if level.is_empty() {
            return true;
        }
    }
    false
}

/// `window.__PRESENTON_DECK__` of a deck document.
pub fn deck_json(dom: &Dom) -> Option<Value> {
    dom.descendants(0).into_iter().find_map(|i| {
        dom.element(i).filter(|e| e.tag == "script")?;
        let text = dom.own_text(i);
        let json = text.strip_prefix("window.__PRESENTON_DECK__=")?.strip_suffix(';')?;
        serde_json::from_str(json).ok()
    })
}
