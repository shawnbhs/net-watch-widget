//! Dock / tab / screen geometry — pure ports of main.js:785-1007 and
//! 1685-1702. Everything is plain rects in ONE unit (the Rust shell uses
//! physical px; Electron used DIPs — the arithmetic is unit-free).
//!
//! A dock is an edge plus a stop along it: 4 edges × 3 stops = 12 docks.
//! Every dock is measured against a display's *work area*, so the tab sits
//! above the taskbar; only the `TAB_BLEED` overhang crosses an edge, and only
//! where no neighbouring monitor lies beyond it.

use serde::{Deserialize, Serialize};

use crate::validate::js_round;

/// main.js:785
pub const FULL_SIZE: Size = Size {
    width: 380,
    height: 560,
};
/// main.js:800-801 — tab overhang past an outer edge / inset from a corner.
pub const TAB_BLEED: i32 = 10;
pub const TAB_INSET: i32 = 16;
/// main.js:836 — edge hysteresis, fraction of the work area.
pub const EDGE_STICK: f64 = 0.03;
/// main.js:858-861 — first-run inset from the primary work area's top-right.
pub const DEFAULT_INSET: i32 = 24;
/// main.js:88-91 — first-frame tab size guesses (row / column).
pub const TAB_GUESS_ROW: Size = Size {
    width: 330,
    height: 62,
};
pub const TAB_GUESS_COLUMN: Size = Size {
    width: 66,
    height: 300,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
    pub fn right(&self) -> i32 {
        self.x + self.width
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }
    pub fn size(&self) -> Size {
        Size {
            width: self.width,
            height: self.height,
        }
    }
    pub fn pos(&self) -> Pos {
        Pos {
            x: self.x,
            y: self.y,
        }
    }
    pub fn at(pos: Pos, size: Size) -> Self {
        Self::new(pos.x, pos.y, size.width, size.height)
    }
    /// main.js:953 `overlaps` (open intervals: a shared edge is not overlap).
    pub fn overlaps(&self, b: &Rect) -> bool {
        self.x < b.right() && b.x < self.right() && self.y < b.bottom() && b.y < self.bottom()
    }
    /// main.js:877-881 `anchor`: the window centre, rounded like JS.
    pub fn anchor(&self) -> Point {
        Point {
            x: f64::from(self.x) + js_round(f64::from(self.width) / 2.0),
            y: f64::from(self.y) + js_round(f64::from(self.height) / 2.0),
        }
    }
    /// main.js:1080 — the unrounded centre `snapTab` falls back to.
    pub fn centre(&self) -> Point {
        Point {
            x: f64::from(self.x) + f64::from(self.width) / 2.0,
            y: f64::from(self.y) + f64::from(self.height) / 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub x: i32,
    pub y: i32,
}

impl Pos {
    pub fn point(self) -> Point {
        Point {
            x: f64::from(self.x),
            y: f64::from(self.y),
        }
    }
}

/// A screen point. f64 because `snapTab`'s fallback is an unrounded centre.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// One attached display. `id` is the native monitor identity the shell picks
/// (device name / DISPLAYCONFIG id — F4 §12.6); `label` the friendly name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Display {
    pub id: String,
    pub label: String,
    pub primary: bool,
    pub bounds: Rect,
    pub work_area: Rect,
}

/// main.js:821
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    /// `EDGES` order — also the tie-break order of `resolveEdge`.
    pub const ALL: [Edge; 4] = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];
    /// main.js:829 `HORIZONTAL_EDGES` — the tab lies along it as a row.
    pub fn horizontal(self) -> bool {
        matches!(self, Edge::Top | Edge::Bottom)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Bottom => "bottom",
            Edge::Left => "left",
            Edge::Right => "right",
        }
    }
    /// `EDGES.includes(s)` — exact, case-sensitive.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }
    /// First-frame guess for a tab with no remembered size (main.js:88-91).
    pub fn tab_guess(self) -> Size {
        if self.horizontal() {
            TAB_GUESS_ROW
        } else {
            TAB_GUESS_COLUMN
        }
    }
}

/// main.js:837
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Along {
    Start,
    Center,
    #[default]
    End,
}

impl Along {
    pub const ALL: [Along; 3] = [Along::Start, Along::Center, Along::End];
    pub fn as_str(self) -> &'static str {
        match self {
            Along::Start => "start",
            Along::Center => "center",
            Along::End => "end",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// C-ALONG: continuous position along an edge, 0 = start corner, 1 = end corner,
/// as a fraction of the free travel (work area minus tab minus both insets).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AlongF(f64);

impl Default for AlongF {
    fn default() -> Self {
        AlongF(1.0)
    }
}

impl AlongF {
    pub const START: AlongF = AlongF(0.0);
    pub const CENTER: AlongF = AlongF(0.5);
    pub const END: AlongF = AlongF(1.0);
    /// Clamps to 0..=1; NaN becomes the end corner (old default).
    pub fn new(f: f64) -> Self {
        if f.is_nan() {
            AlongF(1.0)
        } else {
            AlongF(f.clamp(0.0, 1.0))
        }
    }
    pub fn get(self) -> f64 {
        self.0
    }
    /// Old saved strings: start=0, center=0.5, end=1.
    pub fn from_along(a: Along) -> Self {
        match a {
            Along::Start => Self::START,
            Along::Center => Self::CENTER,
            Along::End => Self::END,
        }
    }
    /// Nearest of the 3 legacy stops (for the old `along` key).
    pub fn nearest_along(self) -> Along {
        if self.0 < 0.25 {
            Along::Start
        } else if self.0 < 0.75 {
            Along::Center
        } else {
            Along::End
        }
    }
}

/// All 12 docks, edge-major.
pub fn all_docks() -> impl Iterator<Item = (Edge, Along)> {
    Edge::ALL
        .into_iter()
        .flat_map(|e| Along::ALL.into_iter().map(move |a| (e, a)))
}

fn sq_dist(b: &Rect, p: Point) -> f64 {
    let dx = (f64::from(b.x) - p.x)
        .max(0.0)
        .max(p.x - f64::from(b.right()));
    let dy = (f64::from(b.y) - p.y)
        .max(0.0)
        .max(p.y - f64::from(b.bottom()));
    dx * dx + dy * dy
}

fn contains(b: &Rect, p: Point) -> bool {
    p.x >= f64::from(b.x)
        && p.x < f64::from(b.right())
        && p.y >= f64::from(b.y)
        && p.y < f64::from(b.bottom())
}

/// `screen.getDisplayNearestPoint`: the display containing `p`, else the one
/// with the smallest squared distance (first wins a tie). `None` only when
/// the list is empty.
pub fn display_nearest_point(displays: &[Display], p: Point) -> Option<&Display> {
    displays
        .iter()
        .find(|d| contains(&d.bounds, p))
        .or_else(|| {
            displays
                .iter()
                .fold(None, |best: Option<&Display>, d| match best {
                    Some(b) if sq_dist(&b.bounds, p) <= sq_dist(&d.bounds, p) => Some(b),
                    _ => Some(d),
                })
        })
}

/// `screen.getPrimaryDisplay`: the flagged one, else the first.
pub fn primary_display(displays: &[Display]) -> Option<&Display> {
    displays
        .iter()
        .find(|d| d.primary)
        .or_else(|| displays.first())
}

/// main.js:883-886 `workAreaAt`: the work area of the display nearest `at`
/// (primary when `at` is None). An empty display list yields an empty rect.
pub fn work_area_at(displays: &[Display], at: Option<Point>) -> Rect {
    let d = match at {
        Some(p) => display_nearest_point(displays, p),
        None => primary_display(displays),
    };
    d.map(|d| d.work_area).unwrap_or_default()
}

/// main.js:858-861 `defaultFree`: primary work area, top right, inset 24.
pub fn default_free(displays: &[Display], size: Size) -> Pos {
    let a = work_area_at(displays, None);
    Pos {
        x: a.x + a.width - size.width - DEFAULT_INSET,
        y: a.y + DEFAULT_INSET,
    }
}

/// main.js:868-874 `clampToScreen`: force `pos` into the work area of the
/// display nearest it. `max` then `min`, exactly as JS: a widget larger than
/// the work area ends flush with the far edge.
pub fn clamp_to_screen(displays: &[Display], pos: Pos, size: Size) -> Pos {
    let a = work_area_at(displays, Some(pos.point()));
    Pos {
        x: pos.x.max(a.x).min(a.x + a.width - size.width),
        y: pos.y.max(a.y).min(a.y + a.height - size.height),
    }
}

/// Keep the whole of `r` inside the work area of the display nearest `at`
/// (cursor or window centre, NOT the top-left: a widget carried mostly onto
/// the next monitor must stay there). Larger than the work area: the top-left
/// wins, so the title card stays reachable. No displays known: unchanged.
pub fn keep_on_screen(displays: &[Display], r: Rect, at: Point) -> Rect {
    let Some(a) = display_nearest_point(displays, at).map(|d| d.work_area) else {
        return r;
    };
    let pos = Pos {
        x: r.x.min(a.right() - r.width).max(a.x),
        y: r.y.min(a.bottom() - r.height).max(a.y),
    };
    Rect::at(pos, r.size())
}

/// main.js:889-893 `alongStop`: inset from a corner, or centred.
pub fn along_stop(along: Along, origin: i32, extent: i32, size: i32) -> i32 {
    match along {
        Along::Start => origin + TAB_INSET,
        Along::End => origin + extent - size - TAB_INSET,
        Along::Center => origin + js_round(f64::from(extent - size) / 2.0) as i32,
    }
}

/// main.js:945-957 `bleedFor`: `TAB_BLEED`, or 0 when another display (one
/// that does not hold the tab) overlaps the strip just beyond `edge`.
pub fn bleed_for(edge: Edge, rect: Rect, displays: &[Rect]) -> i32 {
    let strip = match edge {
        Edge::Top => Rect::new(rect.x, rect.y - TAB_BLEED, rect.width, TAB_BLEED),
        Edge::Bottom => Rect::new(rect.x, rect.bottom(), rect.width, TAB_BLEED),
        Edge::Left => Rect::new(rect.x - TAB_BLEED, rect.y, TAB_BLEED, rect.height),
        Edge::Right => Rect::new(rect.right(), rect.y, TAB_BLEED, rect.height),
    };
    let neighbour = displays
        .iter()
        .any(|d| !d.overlaps(&rect) && d.overlaps(&strip));
    if neighbour { 0 } else { TAB_BLEED }
}

/// C-ALONG `alongStop` for a continuous fraction: always inside
/// `origin..origin+extent` (inset kept; centred when it cannot fit).
pub fn along_stop_f(along: AlongF, origin: i32, extent: i32, size: i32) -> i32 {
    let travel = extent - size - 2 * TAB_INSET;
    if travel <= 0 {
        return origin + js_round(f64::from(extent - size) / 2.0) as i32;
    }
    origin + TAB_INSET + js_round(f64::from(travel) * along.get()) as i32
}

/// C-ALONG: fraction for `point` on `edge` of the monitor under the pointer.
pub fn resolve_along_f(displays: &[Display], edge: Edge, point: Point, size: Size) -> AlongF {
    let a = work_area_at(displays, Some(point));
    let h = edge.horizontal();
    let pos = if h { point.x } else { point.y };
    let origin = f64::from(if h { a.x } else { a.y });
    let extent = f64::from(if h { a.width } else { a.height });
    let sz = f64::from(if h { size.width } else { size.height });
    let travel = extent - sz - 2.0 * f64::from(TAB_INSET);
    if travel <= 0.0 {
        return AlongF::CENTER;
    }
    AlongF::new((pos - (origin + f64::from(TAB_INSET) + sz / 2.0)) / travel)
}

/// C-ALONG: [`tab_bounds`] at a continuous fraction.
pub fn tab_bounds_f(
    displays: &[Display],
    edge: Edge,
    along: AlongF,
    size: Size,
    point: Option<Point>,
) -> Rect {
    tab_bounds_with(displays, edge, size, point, |o, e, s| {
        along_stop_f(along, o, e, s)
    })
}

/// main.js:909-930 `tabBounds`: the tab hard against `edge` of the work area
/// of the display nearest `at` (primary when None), at its stop, pushed out
/// by `bleed_for`.
pub fn tab_bounds(
    displays: &[Display],
    edge: Edge,
    along: Along,
    size: Size,
    at: Option<Point>,
) -> Rect {
    tab_bounds_with(displays, edge, size, at, |o, e, s| {
        along_stop(along, o, e, s)
    })
}

fn tab_bounds_with(
    displays: &[Display],
    edge: Edge,
    size: Size,
    at: Option<Point>,
    along_stop: impl Fn(i32, i32, i32) -> i32,
) -> Rect {
    let area = work_area_at(displays, at);
    let all: Vec<Rect> = displays.iter().map(|d| d.bounds).collect();
    let Size { width, height } = size;
    match edge {
        Edge::Top => {
            let r = Rect::new(along_stop(area.x, area.width, width), area.y, width, height);
            Rect {
                y: r.y - bleed_for(Edge::Top, r, &all),
                ..r
            }
        }
        Edge::Bottom => {
            let r = Rect::new(
                along_stop(area.x, area.width, width),
                area.bottom() - height,
                width,
                height,
            );
            Rect {
                y: r.y + bleed_for(Edge::Bottom, r, &all),
                ..r
            }
        }
        Edge::Left => {
            let r = Rect::new(
                area.x,
                along_stop(area.y, area.height, height),
                width,
                height,
            );
            Rect {
                x: r.x - bleed_for(Edge::Left, r, &all),
                ..r
            }
        }
        Edge::Right => {
            let r = Rect::new(
                area.right() - width,
                along_stop(area.y, area.height, height),
                width,
                height,
            );
            Rect {
                x: r.x + bleed_for(Edge::Right, r, &all),
                ..r
            }
        }
    }
}

/// main.js:966-987 `resolveEdge`: nearest edge by FRACTION of the pointer's
/// work area, with `EDGE_STICK` hysteresis toward `current`.
pub fn resolve_edge(displays: &[Display], point: Point, current: Edge) -> Edge {
    let a = work_area_at(displays, Some(point));
    let (ax, ay, aw, ah) = (
        f64::from(a.x),
        f64::from(a.y),
        f64::from(a.width),
        f64::from(a.height),
    );
    let near = |e: Edge| match e {
        Edge::Top => (point.y - ay) / ah,
        Edge::Bottom => (ay + ah - point.y) / ah,
        Edge::Left => (point.x - ax) / aw,
        Edge::Right => (ax + aw - point.x) / aw,
    };
    // reduce from 'top' with strict `<`: earlier edges win ties (NaN never wins).
    let best = Edge::ALL
        .into_iter()
        .fold(Edge::Top, |b, e| if near(e) < near(b) { e } else { b });
    if best != current && near(best) > near(current) - EDGE_STICK {
        return current;
    }
    best
}

/// main.js:990-1007 `resolveAlong`: nearest of the three stops on `edge`.
pub fn resolve_along(displays: &[Display], edge: Edge, point: Point, size: Size) -> Along {
    let a = work_area_at(displays, Some(point));
    let h = edge.horizontal();
    let pos = if h { point.x } else { point.y };
    let origin = f64::from(if h { a.x } else { a.y });
    let extent = f64::from(if h { a.width } else { a.height });
    let sz = f64::from(if h { size.width } else { size.height });
    let inset = f64::from(TAB_INSET);
    let stop = |k: Along| match k {
        Along::Start => origin + inset + sz / 2.0,
        Along::Center => origin + extent / 2.0,
        Along::End => origin + extent - inset - sz / 2.0,
    };
    // reduce from 'center' over [start, center, end], strict `<`.
    Along::ALL.into_iter().fold(Along::Center, |best, k| {
        if (stop(k) - pos).abs() < (stop(best) - pos).abs() {
            k
        } else {
            best
        }
    })
}

/// main.js:1697-1702 `onSomeDisplay`: is the window's centre on any display?
pub fn on_some_display(displays: &[Display], b: Rect) -> bool {
    let c = b.centre();
    displays.iter().any(|d| contains(&d.bounds, c))
}

/// Where the widget was put, kept apart from the free position so a forced
/// move while a monitor is unplugged never becomes the remembered spot
/// (main.js:1673-1680). `id` is kept as raw JSON: Electron wrote a number,
/// the Rust shell writes a string, and a legacy number simply never matches
/// (F4 §12.6) — the label then decides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Home {
    pub id: serde_json::Value,
    pub label: String,
    pub x: i32,
    pub y: i32,
}

/// main.js:1685-1688 `validHome`: finite x and y, label coerced to a string.
pub fn valid_home(h: Option<&serde_json::Value>) -> Option<Home> {
    let h = h?.as_object()?;
    let num = |k: &str| {
        h.get(k)
            .and_then(serde_json::Value::as_f64)
            .filter(|f| f.is_finite())
    };
    let (x, y) = (num("x")?, num("y")?);
    if x.abs() > crate::validate::MAX_COORD || y.abs() > crate::validate::MAX_COORD {
        return None; // stricter than JS: an absurd coordinate is not a home
    }
    Some(Home {
        id: h.get("id").cloned().unwrap_or(serde_json::Value::Null),
        label: h
            .get("label")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        x: js_round(x) as i32,
        y: js_round(y) as i32,
    })
}

/// main.js:1690-1694 `findDisplay`: match by id, then by (non-empty) label.
pub fn find_display<'a>(displays: &'a [Display], h: Option<&Home>) -> Option<&'a Display> {
    let h = h?;
    let by_id =
        h.id.as_str()
            .and_then(|id| displays.iter().find(|d| d.id == id));
    by_id.or_else(|| {
        (!h.label.is_empty())
            .then(|| displays.iter().find(|d| d.label == h.label))
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    //! Port of tests/tab_bleed_regression.mjs (18 checks) + dock tables.
    use super::*;

    fn mk(id: &str, x: i32, y: i32, w: i32, h: i32, taskbar: i32) -> Display {
        Display {
            id: id.into(),
            label: format!("DISPLAY{id}"),
            primary: false,
            bounds: Rect::new(x, y, w, h),
            work_area: Rect::new(x, y, w, h - taskbar),
        }
    }
    fn primary() -> Display {
        Display {
            primary: true,
            ..mk("1", 0, 0, 2560, 1600, 48)
        }
    }
    fn left() -> Display {
        mk("5", -1920, 0, 1920, 1080, 48)
    }
    fn right() -> Display {
        mk("6", 2560, 0, 1920, 1080, 48)
    }
    fn left_low() -> Display {
        mk("7", -1920, 1600, 1920, 1080, 48)
    }
    fn above() -> Display {
        mk("8", 0, -1080, 1920, 1080, 48)
    }
    const ON_PRIMARY: Point = Point {
        x: 1280.0,
        y: 800.0,
    };
    const ON_LEFT: Point = Point {
        x: -960.0,
        y: 500.0,
    };
    const B: i32 = TAB_BLEED;

    fn dock(ds: &[Display], edge: Edge, along: Along, at: Point) -> Rect {
        tab_bounds(ds, edge, along, edge.tab_guess(), Some(at))
    }

    #[test]
    fn left_edge() {
        let p = primary();
        assert_eq!(
            dock(&[primary(), left()], Edge::Left, Along::Start, ON_PRIMARY).x,
            p.work_area.x,
            "neighbour on the left: flush"
        );
        assert_eq!(
            dock(&[primary()], Edge::Left, Along::Start, ON_PRIMARY).x,
            p.work_area.x - B,
            "nothing to the left: bleeds"
        );
        assert_eq!(
            dock(&[primary(), left()], Edge::Left, Along::Start, ON_LEFT).x,
            left().work_area.x - B,
            "leftmost display bleeds"
        );
        assert_eq!(
            dock(&[primary(), left()], Edge::Left, Along::End, ON_PRIMARY).x,
            -B,
            "neighbour vertically disjoint: bleeds"
        );
        assert_eq!(
            dock(
                &[primary(), left_low()],
                Edge::Left,
                Along::Start,
                ON_PRIMARY
            )
            .x,
            -B,
            "neighbour entirely below: bleeds"
        );
    }

    #[test]
    fn right_edge() {
        let r = dock(&[primary(), left()], Edge::Right, Along::Start, ON_LEFT);
        assert_eq!(
            r.right(),
            left().work_area.right(),
            "right edge of DISPLAY5: flush"
        );
        assert_eq!(
            dock(&[primary(), right()], Edge::Right, Along::Start, ON_PRIMARY).right(),
            2560,
            "neighbour on the right: flush"
        );
        assert_eq!(
            dock(&[primary(), left()], Edge::Right, Along::Start, ON_PRIMARY).right(),
            2560 + B,
            "nothing to the right: bleeds"
        );
    }

    #[test]
    fn bottom_edge_bleeds_behind_taskbar() {
        assert_eq!(
            dock(&[primary()], Edge::Bottom, Along::End, ON_PRIMARY).bottom(),
            1552 + B
        );
        assert_eq!(
            dock(&[primary(), left()], Edge::Bottom, Along::Start, ON_PRIMARY).bottom(),
            1552 + B
        );
        assert_eq!(
            dock(&[primary(), left()], Edge::Bottom, Along::Start, ON_LEFT).bottom(),
            1032 + B
        );
    }

    #[test]
    fn top_edge() {
        assert_eq!(
            dock(&[primary(), left()], Edge::Top, Along::End, ON_PRIMARY).y,
            -B,
            "nothing above: bleeds"
        );
        assert_eq!(
            dock(&[primary(), above()], Edge::Top, Along::Start, ON_PRIMARY).y,
            0,
            "neighbour above: flush"
        );
        assert_eq!(
            dock(&[primary(), above()], Edge::Top, Along::End, ON_PRIMARY).y,
            -B,
            "above but horizontally disjoint: bleeds"
        );
    }

    #[test]
    fn bleed_for_pure() {
        let all = [primary().bounds, left().bounds];
        assert_eq!(bleed_for(Edge::Left, Rect::new(0, 16, 66, 300), &all), 0);
        assert_eq!(bleed_for(Edge::Left, Rect::new(0, 1236, 66, 300), &all), B);
        assert_eq!(
            bleed_for(Edge::Bottom, Rect::new(16, 1490, 330, 62), &all),
            B
        );
        // "bleedFor exists" check of the JS harness is the type system here.
    }

    // ---- own: 12-dock table on a lone 1920x1080 display with a 40px taskbar

    #[test]
    fn twelve_docks_single_display() {
        let d = [Display {
            primary: true,
            ..mk("1", 0, 0, 1920, 1080, 40)
        }];
        let at = Some(Point { x: 960.0, y: 500.0 });
        let row = Size {
            width: 330,
            height: 62,
        };
        let col = Size {
            width: 66,
            height: 300,
        };
        let want = [
            (Edge::Top, Along::Start, row, Rect::new(16, -10, 330, 62)),
            (Edge::Top, Along::Center, row, Rect::new(795, -10, 330, 62)),
            (Edge::Top, Along::End, row, Rect::new(1574, -10, 330, 62)),
            (Edge::Bottom, Along::Start, row, Rect::new(16, 988, 330, 62)),
            (
                Edge::Bottom,
                Along::Center,
                row,
                Rect::new(795, 988, 330, 62),
            ),
            (Edge::Bottom, Along::End, row, Rect::new(1574, 988, 330, 62)),
            (Edge::Left, Along::Start, col, Rect::new(-10, 16, 66, 300)),
            (Edge::Left, Along::Center, col, Rect::new(-10, 370, 66, 300)),
            (Edge::Left, Along::End, col, Rect::new(-10, 724, 66, 300)),
            (Edge::Right, Along::Start, col, Rect::new(1864, 16, 66, 300)),
            (
                Edge::Right,
                Along::Center,
                col,
                Rect::new(1864, 370, 66, 300),
            ),
            (Edge::Right, Along::End, col, Rect::new(1864, 724, 66, 300)),
        ];
        assert_eq!(all_docks().count(), 12);
        for (e, a, s, r) in want {
            assert_eq!(tab_bounds(&d, e, a, s, at), r, "{e:?}/{a:?}");
        }
    }

    #[test]
    fn along_f_continuous_and_inside() {
        let d = [Display {
            id: "a".into(),
            label: "a".into(),
            primary: true,
            bounds: Rect::new(0, 0, 1920, 1080),
            work_area: Rect::new(0, 0, 1920, 1040),
        }];
        let s = Size {
            width: 330,
            height: 62,
        };
        for px in [0.0, 1.0, 333.0, 777.0, 1919.0] {
            let f = resolve_along_f(&d, Edge::Top, Point { x: px, y: 5.0 }, s);
            let r = tab_bounds_f(&d, Edge::Top, f, s, Some(Point { x: px, y: 5.0 }));
            assert!(r.x >= 16 && r.x + r.width <= 1920 - 16, "{px} {r:?}");
        }
        let a = resolve_along_f(&d, Edge::Top, Point { x: 500.0, y: 5.0 }, s).get();
        let b = resolve_along_f(&d, Edge::Top, Point { x: 700.0, y: 5.0 }, s).get();
        assert!(a > 0.0 && b > a && b < 1.0);
        assert_eq!(AlongF::from_along(Along::End).get(), 1.0);
        assert_eq!(AlongF::new(f64::NAN).get(), 1.0);
    }

    #[test]
    fn along_stop_rounds_half_up() {
        assert_eq!(along_stop(Along::Center, 0, 101, 0), 51); // Math.round(50.5)
        assert_eq!(along_stop(Along::Center, 0, 100, 101), 0); // Math.round(-0.5) = -0
    }

    #[test]
    fn resolve_edge_fraction_and_stick() {
        let d = [primary()];
        // wa 2560x1552. Near the top in fractional terms.
        assert_eq!(
            resolve_edge(&d, Point { x: 1280.0, y: 50.0 }, Edge::Right),
            Edge::Top
        );
        assert_eq!(
            resolve_edge(
                &d,
                Point {
                    x: 2500.0,
                    y: 776.0
                },
                Edge::Top
            ),
            Edge::Right
        );
        // Corner at equal fractions: stick keeps the current edge.
        let p = Point {
            x: 2560.0 * 0.05,
            y: 1552.0 * 0.06,
        };
        assert_eq!(
            resolve_edge(&d, p, Edge::Top),
            Edge::Top,
            "left nearer by <3% → stay top"
        );
        let p = Point {
            x: 2560.0 * 0.01,
            y: 1552.0 * 0.06,
        };
        assert_eq!(
            resolve_edge(&d, p, Edge::Top),
            Edge::Left,
            "left nearer by 5% → move"
        );
        // exact tie, no stick needed: earlier edge in EDGES order wins
        let p = Point {
            x: 1280.0,
            y: 776.0,
        };
        assert_eq!(resolve_edge(&d, p, Edge::Bottom), Edge::Bottom);
        assert_eq!(resolve_edge(&d, p, Edge::Left), Edge::Left);
    }

    #[test]
    fn resolve_along_nearest_stop() {
        let d = [primary()];
        let s = Size {
            width: 330,
            height: 62,
        };
        assert_eq!(
            resolve_along(&d, Edge::Top, Point { x: 10.0, y: 5.0 }, s),
            Along::Start
        );
        assert_eq!(
            resolve_along(&d, Edge::Top, Point { x: 1300.0, y: 5.0 }, s),
            Along::Center
        );
        assert_eq!(
            resolve_along(&d, Edge::Top, Point { x: 2550.0, y: 5.0 }, s),
            Along::End
        );
        let c = Size {
            width: 66,
            height: 300,
        };
        assert_eq!(
            resolve_along(&d, Edge::Left, Point { x: 5.0, y: 1500.0 }, c),
            Along::End
        );
        // tie between start and center keeps center (reduce starts at center)
        // start stop = 16+165 = 181, center = 1280 → midpoint 730.5
        assert_eq!(
            resolve_along(&d, Edge::Top, Point { x: 730.5, y: 0.0 }, s),
            Along::Center
        );
    }

    #[test]
    fn nearest_display_and_clamp() {
        let d = [primary(), left()];
        assert_eq!(
            display_nearest_point(&d, Point { x: -5.0, y: 5.0 }).map(|d| d.id.as_str()),
            Some("5")
        );
        assert_eq!(
            display_nearest_point(&d, Point { x: -5.0, y: 2000.0 }).map(|d| d.id.as_str()),
            Some("1")
        );
        assert_eq!(display_nearest_point(&[], Point::default()), None);
        // a monitor unplugged since the last run: pulled back on screen
        assert_eq!(
            clamp_to_screen(&d, Pos { x: 9000, y: -400 }, FULL_SIZE),
            Pos { x: 2180, y: 0 }
        );
        assert_eq!(
            clamp_to_screen(&d, Pos { x: -3000, y: 900 }, FULL_SIZE),
            Pos { x: -1920, y: 472 }
        );
        // larger than the work area: flush with the far edge (min after max)
        assert_eq!(
            clamp_to_screen(
                &d,
                Pos { x: 0, y: 0 },
                Size {
                    width: 3000,
                    height: 100
                }
            ),
            Pos { x: -440, y: 0 }
        );
        assert_eq!(
            default_free(&d, FULL_SIZE),
            Pos {
                x: 2560 - 380 - 24,
                y: 24
            }
        );
        assert_eq!(work_area_at(&[], None), Rect::default());
    }

    #[test]
    fn home_and_find_display() {
        use serde_json::json;
        let d = [primary(), left()];
        assert_eq!(
            valid_home(Some(&json!({"id": "5", "label": 7, "x": 1.4, "y": 2}))),
            Some(Home {
                id: json!("5"),
                label: String::new(),
                x: 1,
                y: 2
            })
        );
        assert_eq!(valid_home(Some(&json!({"x": "1", "y": 2}))), None);
        assert_eq!(valid_home(Some(&json!({"x": 1}))), None);
        assert_eq!(valid_home(Some(&json!(null))), None);
        assert_eq!(valid_home(None), None);
        let by_id = Home {
            id: json!("5"),
            label: "nope".into(),
            x: 0,
            y: 0,
        };
        assert_eq!(
            find_display(&d, Some(&by_id)).map(|d| d.id.as_str()),
            Some("5")
        );
        // legacy Electron numeric id never matches; label decides
        let legacy = Home {
            id: json!(2779098405u64),
            label: "DISPLAY1".into(),
            x: 0,
            y: 0,
        };
        assert_eq!(
            find_display(&d, Some(&legacy)).map(|d| d.id.as_str()),
            Some("1")
        );
        let gone = Home {
            id: json!("9"),
            label: String::new(),
            x: 0,
            y: 0,
        };
        assert_eq!(find_display(&d, Some(&gone)), None);
        assert!(on_some_display(&d, Rect::new(-100, 10, 66, 300)));
        assert!(!on_some_display(&d, Rect::new(5000, 10, 66, 300)));
    }

    #[test]
    fn edge_along_parse_and_serde() {
        assert_eq!(Edge::parse("left"), Some(Edge::Left));
        assert_eq!(Edge::parse("Left"), None);
        assert_eq!(Along::parse("center"), Some(Along::Center));
        assert_eq!(serde_json::to_string(&Edge::Bottom).unwrap(), "\"bottom\"");
        assert_eq!(serde_json::to_string(&Along::End).unwrap(), "\"end\"");
        assert_eq!(Edge::Top.tab_guess(), TAB_GUESS_ROW);
        assert_eq!(Edge::Right.tab_guess(), TAB_GUESS_COLUMN);
    }
}
