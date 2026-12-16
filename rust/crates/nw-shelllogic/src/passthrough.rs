//! Click-through hit test — port of app/src/passThrough.js `overNothing`.
//!
//! The window is a transparent rectangle; only the cards are drawn. Empty
//! space is layout glue: the page itself, or an element that holds cards but
//! is not inside one (the gutter around them and the gaps between them).
//! Anything else — a card and all its controls, a pet, a picker — keeps the
//! mouse. The GPUI shell answers `WM_NCHITTEST` with `HTTRANSPARENT` where
//! this returns true (F4 §12.3).

/// What the hit test needs to know about the element under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HitTarget {
    /// It is the document root / body (passThrough.js:10).
    pub is_page: bool,
    /// It, or an ancestor, is a card (`closest('[data-card]')`).
    pub inside_card: bool,
    /// A card lies strictly below it (`querySelector('[data-card]')`).
    pub holds_card: bool,
}

/// passThrough.js:8-13 `overNothing`. `None` = nothing under the pointer.
pub fn over_nothing(t: Option<HitTarget>) -> bool {
    match t {
        None => true,
        Some(t) if t.is_page => true,
        Some(t) => !t.inside_card && t.holds_card,
    }
}

/// A minimal element tree (arena) that derives [`HitTarget`]s — what the
/// GPUI layout tree hands over, and what the regression test builds.
#[derive(Debug, Clone, Default)]
pub struct HitTree {
    nodes: Vec<(Option<usize>, bool)>,
    page: Vec<usize>,
}

impl HitTree {
    pub fn new() -> Self {
        Self::default()
    }
    /// Add a node under `parent`; `card` marks a `data-card` element.
    pub fn add(&mut self, parent: Option<usize>, card: bool) -> usize {
        self.nodes.push((parent, card));
        self.nodes.len() - 1
    }
    /// Mark a node as the document root or body.
    pub fn mark_page(&mut self, id: usize) {
        self.page.push(id);
    }
    fn ancestors_or_self(&self, id: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(id), |n| self.nodes.get(*n).and_then(|x| x.0))
    }
    fn is_descendant(&self, n: usize, of: usize) -> bool {
        self.ancestors_or_self(n).skip(1).any(|a| a == of)
    }
    /// The flags for node `id` (None if out of range).
    pub fn target(&self, id: usize) -> Option<HitTarget> {
        self.nodes.get(id)?;
        Some(HitTarget {
            is_page: self.page.contains(&id),
            inside_card: self.ancestors_or_self(id).any(|a| self.nodes[a].1),
            holds_card: (0..self.nodes.len()).any(|n| self.nodes[n].1 && self.is_descendant(n, id)),
        })
    }
}

#[cfg(test)]
mod tests {
    //! Port of tests/pass_through_regression.mjs (17 checks).
    use super::*;

    #[test]
    fn full_and_compact_layout() {
        let mut t = HitTree::new();
        let html = t.add(None, false);
        let body = t.add(Some(html), false);
        let root = t.add(Some(body), false);
        let shell = t.add(Some(root), false);
        let column = t.add(Some(shell), false);
        let _title = t.add(Some(column), true);
        let mode_box = t.add(Some(column), false);
        let pair = t.add(Some(mode_box), false);
        let ip = t.add(Some(pair), true);
        let ip_btn = t.add(Some(ip), false);
        let _rf = t.add(Some(pair), true);
        let ai = t.add(Some(mode_box), true);
        let ring = t.add(Some(ai), false);
        let foot = t.add(Some(column), true);
        let grip = t.add(Some(foot), false);
        let pet_layer = t.add(Some(body), false);
        let pet = t.add(Some(pet_layer), false);
        t.mark_page(html);
        t.mark_page(body);
        let on = |id| over_nothing(t.target(id));
        assert!(on(html), "page background passes through");
        assert!(on(body), "body passes through");
        assert!(on(root), "#root passes through");
        assert!(on(shell), "gutter beside the cards passes through");
        assert!(
            on(column),
            "gap between title / body / footer passes through"
        );
        assert!(on(mode_box), "gap between cards passes through");
        assert!(on(pair), "gap inside a two-card row passes through");
        assert!(!on(ip), "a card keeps the mouse");
        assert!(!on(ip_btn), "a control inside a card keeps the mouse");
        assert!(!on(ring), "usage meter keeps the mouse");
        assert!(!on(grip), "resize grip keeps the mouse");
        assert!(!on(pet), "a pet keeps the mouse");
        assert!(
            over_nothing(None),
            "nothing under the pointer passes through"
        );
    }

    #[test]
    fn tab_layout() {
        let mut t = HitTree::new();
        let html = t.add(None, false);
        let body = t.add(Some(html), false);
        let root = t.add(Some(body), false);
        let shell = t.add(Some(root), false);
        let tab = t.add(Some(shell), true);
        let ring = t.add(Some(tab), false);
        let picker = t.add(Some(tab), false);
        t.mark_page(html);
        t.mark_page(body);
        let on = |id| over_nothing(t.target(id));
        assert!(on(shell), "tab: space around the tab passes through");
        assert!(!on(tab), "tab: the tab keeps the mouse");
        assert!(!on(ring), "tab: rings keep the mouse");
        assert!(!on(picker), "tab: AI picker keeps the mouse");
    }

    #[test]
    fn out_of_range_is_nothing() {
        assert_eq!(HitTree::new().target(3), None);
        assert!(over_nothing(HitTree::new().target(3)));
    }
}
