//! The widget window's mode / dock / position state machine — the pure part
//! of main.js `createWindow` (66-95), `resize` (1546-1615), `drag` (1616-1636),
//! `scale` (1656-1661), `drag-end` (1662-1669), `snapTab` (1076-1091),
//! `savePosition` (1093-1125), `checkDisplay` (620-643), `onWindowMove`
//! (699-720) and `relocate` (1709-1734).
//!
//! Methods never touch a window: they take what the shell measured (bounds,
//! the display list) and return [`Effect`]s to apply IN ORDER. `Effect::Save`
//! means "now call [`ShellState::save_position`] with the window's current
//! position" — it must run after the preceding `SetBounds`, exactly as the JS
//! read `win.getPosition()` after moving the window.

use serde_json::Value;

use crate::geometry::{
    Along, AlongF, Display, Edge, FULL_SIZE, Home, Point, Pos, Rect, Size, clamp_to_screen,
    default_free, display_nearest_point, find_display, keep_on_screen, on_some_display,
    resolve_along_f, resolve_edge, tab_bounds_f,
};
use crate::position::{LoadedPosition, SavedPosition};
use crate::validate::{finite_coord, finite_size, js_round, js_to_number};

/// main.js:1566 — DIP rounding alone is a few px; a dead band is tens.
pub const RESIZE_DEADBAND_PX: i32 = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// `win.setBounds(rect)`
    SetBounds(Rect),
    /// `win.setPosition(x, y)`
    SetPosition(Pos),
    /// main→renderer `dock` (the tab must reshape for a new edge).
    SendDock(Edge),
    /// Call [`ShellState::save_position`] now.
    Save,
    /// `win.restore()` and, unless hidden for full screen, show inactive.
    Restore,
    /// Run [`ShellState::check_display`] now.
    CheckDisplay,
    /// Re-place visible frost panes against the window's origin.
    RepositionPanes,
    /// A day-log line (console.error in Electron).
    Log(String),
    /// A `--trace` line (verb and numbers only, never a payload string).
    Trace(String),
    /// After `timing::RESIZE_CHECK_MS`, unless dragging, compare the window
    /// with this size via [`resize_mismatch`] and log the result.
    ScheduleResizeCheck { width: i32, height: i32, tab: bool },
}

/// Per-display message for the renderer (main.js:639-643).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayReport {
    pub id: String,
    pub width: i32,
    pub height: i32,
}

/// What the window opens as (main.js:66-130).
#[derive(Debug, Clone, PartialEq)]
pub struct Startup {
    pub bounds: Rect,
    /// `--nw-edge=`, `--nw-scale=`, `--nw-tab` equivalents for the UI.
    pub edge: Edge,
    pub scale: f64,
    pub tab: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShellState {
    /// Where the expanded widget lives (also kept while tabbed).
    pub free_pos: Option<Pos>,
    pub tabbed: bool,
    pub edge: Edge,
    /// Deprecated: nearest legacy stop of `along_f`, kept in sync.
    pub along: Along,
    /// C-ALONG continuous position.
    pub along_f: AlongF,
    /// The renderer's own measurement of the tab (main.js:1027-1054).
    pub tab_size: Option<Size>,
    pub scale: f64,
    pub home: Option<Home>,
    /// Home display missing; parked elsewhere, home not overwritten.
    pub displaced: bool,
    /// A hand is dragging (vs code moving the window).
    pub dragging: bool,
    /// Frost hidden for a drag in progress.
    pub moving: bool,
    /// Pointer as of the last drag message (screen coordinates).
    pub pointer: Option<Point>,
    /// Release point while the tab reshapes for a new edge.
    pub drop_point: Option<Point>,
    /// Last display reported to the renderer.
    pub last_display_id: Option<String>,
}

impl ShellState {
    /// main.js:66-95: restore state from `position.json` and choose the
    /// first-frame bounds.
    pub fn startup(saved: Option<&LoadedPosition>, displays: &[Display]) -> (Self, Startup) {
        let mut s = Self {
            scale: 1.0,
            ..Self::default()
        };
        if let Some(p) = saved {
            s.tabbed = p.tab;
            s.edge = p.edge;
            s.along = p.along;
            s.along_f = p.along_f;
            s.tab_size = p.tab_size;
            s.scale = p.scale;
            s.home = p.home.clone();
        } else {
            s.along = Along::End;
            s.along_f = AlongF::END;
        }
        // A saved file with no usable x/y falls back to the first-run spot
        // (JS carried NaN into clampToScreen here; see report).
        let free = match saved.and_then(|p| p.pos) {
            Some(pos) => clamp_to_screen(displays, pos, FULL_SIZE),
            None => default_free(displays, FULL_SIZE),
        };
        s.free_pos = Some(free);
        if let Some(h) = &s.home {
            if find_display(displays, Some(h)).is_some() {
                s.free_pos = Some(clamp_to_screen(displays, Pos { x: h.x, y: h.y }, FULL_SIZE));
            } else {
                s.displaced = true;
            }
        }
        let free = s.free_pos.unwrap_or_default();
        let guess = s.tab_size.unwrap_or_else(|| s.edge.tab_guess());
        let bounds = if s.tabbed {
            tab_bounds_f(displays, s.edge, s.along_f, guess, Some(free.point()))
        } else {
            Rect::at(free, FULL_SIZE)
        };
        let start = Startup {
            bounds,
            edge: s.edge,
            scale: s.scale,
            tab: s.tabbed,
        };
        (s, start)
    }

    /// main.js:1093-1125 `savePosition`. `None` when minimised (a minimised
    /// window reports -32000,-32000). Updates `home` unless displaced.
    pub fn save_position(
        &mut self,
        window_pos: Pos,
        minimized: bool,
        displays: &[Display],
    ) -> Option<SavedPosition> {
        if minimized {
            return None;
        }
        let free = if self.tabbed {
            self.free_pos.unwrap_or(window_pos)
        } else {
            window_pos
        };
        if !self.displaced
            && let Some(d) = display_nearest_point(displays, free.point())
        {
            self.home = Some(Home {
                id: Value::String(d.id.clone()),
                label: d.label.clone(),
                x: free.x,
                y: free.y,
            });
        }
        Some(SavedPosition {
            x: free.x,
            y: free.y,
            tab: self.tabbed,
            edge: self.edge,
            along: self.along_f.nearest_along(),
            along_f: self.along_f,
            scale: self.scale,
            home: self.home.clone(),
            tab_w: self.tab_size.map(|s| s.width),
            tab_h: self.tab_size.map(|s| s.height),
        })
    }

    /// main.js:1546-1615 `resize {width,height,tab}`.
    pub fn resize(&mut self, msg: &Value, window: Rect, displays: &[Display]) -> Vec<Effect> {
        let tab = msg
            .get("tab")
            .is_some_and(|t| crate::validate::js_truthy(Some(t)));
        let (Some(w), Some(h)) = (
            finite_size(msg.get("width")),
            finite_size(msg.get("height")),
        ) else {
            return vec![Effect::Trace("resize dropped".into())];
        };
        let mut fx = vec![
            Effect::Trace(format!(
                "resize {} -> {h}{}",
                window.height,
                if tab { " (tab)" } else { "" }
            )),
            Effect::ScheduleResizeCheck {
                width: w,
                height: h,
                tab,
            },
        ];
        let size = Size {
            width: w,
            height: h,
        };
        if tab {
            let grew = self.tab_size != Some(size);
            self.tab_size = Some(size);
            if !self.tabbed {
                self.free_pos = Some(window.pos());
                self.tabbed = true;
            }
            if grew && !self.dragging {
                fx.push(Effect::Save);
            }
            if let Some(at) = self.drop_point.take() {
                self.along_f = resolve_along_f(displays, self.edge, at, size);
                self.along = self.along_f.nearest_along();
                fx.push(Effect::SetBounds(tab_bounds_f(
                    displays,
                    self.edge,
                    self.along_f,
                    size,
                    Some(at),
                )));
                fx.push(Effect::Save);
                return fx;
            }
            let r = if self.moving {
                Rect::at(window.pos(), size)
            } else {
                tab_bounds_f(
                    displays,
                    self.edge,
                    self.along_f,
                    size,
                    Some(window.anchor()),
                )
            };
            fx.push(Effect::SetBounds(r));
            return fx;
        }
        if self.tabbed {
            self.tabbed = false;
            let from = self.free_pos.unwrap_or_else(|| window.pos());
            fx.push(Effect::SetBounds(Rect::at(
                clamp_to_screen(displays, from, size),
                size,
            )));
            fx.push(Effect::Save);
            return fx;
        }
        let r = Rect::at(window.pos(), size);
        // Content growth must not push the widget past the monitor edge. A
        // widget still in the hand is left alone; drag_end settles it. `moving`
        // outlives the drop, and the new monitor's zoom resizes right then.
        fx.push(Effect::SetBounds(if self.dragging {
            r
        } else {
            keep_on_screen(displays, r, window.centre())
        }));
        fx
    }

    /// main.js:1616-1636 `drag {dx,dy,x?,y?}` → the new window position, or
    /// `None` for a frame with no usable delta.
    pub fn drag(&mut self, msg: &Value, window_pos: Pos) -> Option<Pos> {
        let dx = finite_coord(msg.get("dx"))?;
        let dy = finite_coord(msg.get("dy"))?;
        self.dragging = true;
        if let (Some(px), Some(py)) = (finite_coord(msg.get("x")), finite_coord(msg.get("y"))) {
            self.pointer = Some(Point {
                x: f64::from(px),
                y: f64::from(py),
            });
        }
        Some(Pos {
            x: window_pos.x.saturating_add(dx),
            y: window_pos.y.saturating_add(dy),
        })
    }

    /// main.js:1662-1669 `drag-end`: snap a tab, or pull the free widget back
    /// inside the monitor it was dropped on; stop dragging, save.
    pub fn drag_end(&mut self, window: Rect, displays: &[Display]) -> Vec<Effect> {
        let mut fx = if self.tabbed {
            self.snap_tab(window, displays)
        } else {
            let at = self.pointer.unwrap_or_else(|| window.centre());
            let r = keep_on_screen(displays, window, at);
            if r == window {
                vec![]
            } else {
                vec![Effect::SetBounds(r)]
            }
        };
        self.dragging = false;
        fx.push(Effect::Save);
        fx
    }

    /// main.js:1076-1091 `snapTab`.
    pub fn snap_tab(&mut self, window: Rect, displays: &[Display]) -> Vec<Effect> {
        let size = self.tab_size.unwrap_or_else(|| window.size());
        let point = self.pointer.unwrap_or_else(|| window.centre());
        let before = self.edge;
        self.edge = resolve_edge(displays, point, before);
        if self.edge != before {
            self.drop_point = Some(point);
            return vec![Effect::SendDock(self.edge)];
        }
        self.drop_point = None;
        self.along_f = resolve_along_f(displays, self.edge, point, size);
        self.along = self.along_f.nearest_along();
        vec![Effect::SetBounds(tab_bounds_f(
            displays,
            self.edge,
            self.along_f,
            size,
            Some(point),
        ))]
    }

    /// main.js:1656-1661 `scale`: a finite number is stored and saved.
    pub fn set_scale(&mut self, value: &Value) -> Vec<Effect> {
        let n = js_to_number(value);
        if !n.is_finite() {
            return vec![];
        }
        self.scale = n;
        vec![Effect::Save]
    }

    /// main.js:699-711: a raw move event. Returns true when the frost must be
    /// hidden NOW and the renderer told `moving: true` (first move of a drag).
    pub fn on_window_move(&mut self) -> bool {
        if self.dragging && !self.moving {
            self.moving = true;
            return true;
        }
        false
    }

    /// main.js:713-719: the drag has been still for `MOVE_IDLE_MS`; the shell
    /// tells the renderer `moving: false` and re-syncs the panes.
    pub fn on_move_idle(&mut self) {
        self.moving = false;
    }

    /// main.js:142-157: the window closed; forget gesture state.
    pub fn on_window_closed(&mut self) {
        self.moving = false;
        self.last_display_id = None;
    }

    /// main.js:620-643 `checkDisplay`: report the display under the window's
    /// centre to the renderer when it changed.
    pub fn check_display(&mut self, window: Rect, displays: &[Display]) -> Option<DisplayReport> {
        let d = display_nearest_point(displays, window.anchor())?;
        if self.last_display_id.as_deref() == Some(d.id.as_str()) {
            return None;
        }
        self.last_display_id = Some(d.id.clone());
        Some(DisplayReport {
            id: d.id.clone(),
            width: d.work_area.width,
            height: d.work_area.height,
        })
    }

    /// main.js:1709-1734 `relocate`: after the display set changed, go back to
    /// a returned home display, park when home vanished, or pull an
    /// off-screen window back. Skipped while dragging.
    pub fn relocate(
        &mut self,
        reason: &str,
        window: Rect,
        minimized: bool,
        displays: &[Display],
    ) -> Vec<Effect> {
        if self.dragging {
            return vec![];
        }
        let mut fx = vec![Effect::Log(format!(
            "[relocate] {reason} {}",
            rect_json(window)
        ))];
        if minimized {
            fx.push(Effect::Restore);
        }
        let b = window;
        let back = find_display(displays, self.home.as_ref()).is_some();
        let here = if self.tabbed {
            self.free_pos.unwrap_or(b.pos())
        } else {
            b.pos()
        };
        let target = if self.displaced && back {
            self.displaced = false;
            self.home.as_ref().map(|h| Pos { x: h.x, y: h.y })
        } else if !self.displaced && self.home.is_some() && !back {
            self.displaced = true;
            Some(here)
        } else if !on_some_display(displays, b) {
            Some(here)
        } else {
            None
        };
        let Some(target) = target else { return fx };
        fx.push(Effect::Trace(format!(
            "relocate {reason} {},{} {}",
            target.x, target.y, self.displaced
        )));
        let free = clamp_to_screen(displays, target, FULL_SIZE);
        self.free_pos = Some(free);
        let r = if self.tabbed {
            tab_bounds_f(
                displays,
                self.edge,
                self.along_f,
                b.size(),
                Some(free.point()),
            )
        } else {
            Rect::at(clamp_to_screen(displays, free, b.size()), b.size())
        };
        fx.extend([
            Effect::SetBounds(r),
            Effect::CheckDisplay,
            Effect::RepositionPanes,
            Effect::Save,
        ]);
        fx
    }
}

/// `JSON.stringify(win.getBounds())` for the relocate log line.
fn rect_json(r: Rect) -> String {
    format!(
        r#"{{"x":{},"y":{},"width":{},"height":{}}}"#,
        r.x, r.y, r.width, r.height
    )
}

/// main.js:1562-1569: the deferred dead-band check. `Some(log line)` when the
/// window ended more than 8 px away from what was asked.
pub fn resize_mismatch(window: Rect, width: i32, height: i32, tab: bool) -> Option<String> {
    if (window.width - width).abs() > RESIZE_DEADBAND_PX
        || (window.height - height).abs() > RESIZE_DEADBAND_PX
    {
        let t = if tab { " (tab)" } else { "" };
        return Some(format!(
            "[resize] asked {width}x{height}{t}, window is {}x{}",
            window.width, window.height
        ));
    }
    None
}

// ---------------------------------------------------------------- frost panes

/// One card rectangle reported by the UI (`panes` IPC, main.js:1439-1453).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// main.js:1445-1447: keep rows whose x/y are finite coords and w/h finite
/// sizes; `None` when the payload is not an array. Ids are not needed.
pub fn clean_pane_rects(v: &Value) -> Option<Vec<CardRect>> {
    let rows = v.as_array()?;
    Some(
        rows.iter()
            .filter(|r| r.is_object() || crate::validate::js_truthy(Some(r)))
            .filter_map(|r| {
                finite_coord(r.get("x"))?;
                finite_coord(r.get("y"))?;
                finite_size(r.get("w"))?;
                finite_size(r.get("h"))?;
                let f = |k| crate::validate::js_to_number_opt(r.get(k));
                Some(CardRect {
                    x: f("x"),
                    y: f("y"),
                    w: f("w"),
                    h: f("h"),
                })
            })
            .collect(),
    )
}

/// main.js:457-459 `usableRect`: rounds to at least 1×1.
pub fn usable_rect(r: &CardRect) -> bool {
    js_round(r.w) >= 1.0 && js_round(r.h) >= 1.0
}

/// main.js:462-483 `paneBounds`: absolute pane rect, snapped to the device
/// pixel grid of scale factor `sf` (1 when the shell already works in
/// physical px).
pub fn pane_bounds(origin: Pos, sf: f64, r: &CardRect) -> Rect {
    let sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
    let snap = |v: f64| js_round(v * sf) / sf;
    Rect {
        x: js_round(f64::from(origin.x) + snap(r.x)) as i32,
        y: js_round(f64::from(origin.y) + snap(r.y)) as i32,
        width: (js_round(snap(r.w)) as i32).max(1),
        height: (js_round(snap(r.h)) as i32).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn disp(id: &str, x: i32, y: i32, w: i32, h: i32, primary: bool) -> Display {
        Display {
            id: id.into(),
            label: format!("MON{id}"),
            primary,
            bounds: Rect::new(x, y, w, h),
            work_area: Rect::new(x, y, w, h - 48),
        }
    }
    fn two() -> Vec<Display> {
        vec![
            disp("A", 0, 0, 2560, 1600, true),
            disp("B", -1920, 0, 1920, 1080, false),
        ]
    }
    fn saved(v: Value) -> LoadedPosition {
        crate::position::parse_saved(&v).unwrap()
    }

    #[test]
    fn startup_first_run_and_saved() {
        let ds = two();
        let (s, st) = ShellState::startup(None, &ds);
        assert_eq!(st.bounds, Rect::new(2560 - 380 - 24, 24, 380, 560));
        assert_eq!(
            (st.edge, s.along, st.scale, st.tab),
            (Edge::Top, Along::End, 1.0, false)
        );
        // saved tab on the left edge, no tab size yet → column guess
        let (s, st) = ShellState::startup(
            Some(&saved(
                json!({"x":100,"y":100,"tab":true,"edge":"left","along":"start","scale":1.5}),
            )),
            &ds,
        );
        assert!(s.tabbed && st.tab);
        // DISPLAY B sits to the left over y 0..1080: a seam, so flush (no bleed)
        assert_eq!(st.bounds, Rect::new(0, 16, 66, 300));
        assert_eq!(st.scale, 1.5);
        // remembered tab size is used for the first frame
        let (_, st) = ShellState::startup(
            Some(&saved(
                json!({"x":100,"y":100,"tab":true,"edge":"top","along":"start","tabW":400,"tabH":70}),
            )),
            &ds,
        );
        assert_eq!(st.bounds, Rect::new(16, -10, 400, 70));
        // saved off-screen spot is clamped back
        let (s, _) = ShellState::startup(Some(&saved(json!({"x":9000,"y":9000}))), &ds);
        assert_eq!(
            s.free_pos,
            Some(Pos {
                x: 2180,
                y: 1552 - 560
            })
        );
        // NaN-ish x → first-run spot
        let (s, _) = ShellState::startup(Some(&saved(json!({"x":"bad","y":3}))), &ds);
        assert_eq!(s.free_pos, Some(Pos { x: 2156, y: 24 }));
    }

    #[test]
    fn startup_home_present_vs_missing() {
        let ds = two();
        let p = saved(json!({"x":5,"y":5,"home":{"id":"B","label":"MONB","x":-1500,"y":100}}));
        let (s, st) = ShellState::startup(Some(&p), &ds);
        assert!(!s.displaced);
        assert_eq!(st.bounds.pos(), Pos { x: -1500, y: 100 });
        let (s, st) = ShellState::startup(Some(&p), &ds[..1]);
        assert!(s.displaced, "home display unplugged");
        assert_eq!(st.bounds.pos(), Pos { x: 5, y: 5 });
    }

    #[test]
    fn save_position_shape_rules() {
        let ds = two();
        let mut s = ShellState::startup(None, &ds).0;
        assert_eq!(
            s.save_position(
                Pos {
                    x: -32000,
                    y: -32000
                },
                true,
                &ds
            ),
            None,
            "minimised never saves"
        );
        let p = s
            .save_position(Pos { x: -1000, y: 50 }, false, &ds)
            .unwrap();
        assert_eq!((p.x, p.y, p.tab), (-1000, 50, false));
        assert_eq!(p.home.as_ref().map(|h| h.id.clone()), Some(json!("B")));
        assert_eq!(p.tab_w, None);
        // tabbed: free_pos is what survives, not the dock position
        s.tabbed = true;
        s.free_pos = Some(Pos { x: 700, y: 80 });
        s.tab_size = Some(Size {
            width: 330,
            height: 62,
        });
        let p = s.save_position(Pos { x: 16, y: -10 }, false, &ds).unwrap();
        assert_eq!((p.x, p.y, p.tab_w, p.tab_h), (700, 80, Some(330), Some(62)));
        // displaced: home is not overwritten
        s.displaced = true;
        let before = s.home.clone();
        s.tabbed = false;
        let p = s.save_position(Pos { x: 10, y: 10 }, false, &ds).unwrap();
        assert_eq!(p.home, before);
    }

    #[test]
    fn resize_full_tab_and_back() {
        let ds = two();
        let mut s = ShellState::startup(None, &ds).0;
        let win = Rect::new(2156, 24, 380, 560);
        // bad size dropped, nothing else happens
        assert_eq!(
            s.resize(&json!({"width":"x","height":5}), win, &ds),
            vec![Effect::Trace("resize dropped".into())]
        );
        // full mode: resize in place
        let fx = s.resize(&json!({"width":372.4,"height":600}), win, &ds);
        assert_eq!(
            fx.last(),
            Some(&Effect::SetBounds(Rect::new(2156, 24, 372, 600)))
        );
        assert!(fx.contains(&Effect::ScheduleResizeCheck {
            width: 372,
            height: 600,
            tab: false
        }));
        // collapse to tab (top/end): freePos remembered, saved, docked
        let fx = s.resize(&json!({"width":330,"height":62,"tab":true}), win, &ds);
        assert!(s.tabbed && s.free_pos == Some(Pos { x: 2156, y: 24 }));
        assert!(fx.contains(&Effect::Save));
        assert_eq!(
            fx.last(),
            Some(&Effect::SetBounds(Rect::new(2560 - 330 - 16, -10, 330, 62)))
        );
        // same tab size again: no save
        let fx = s.resize(
            &json!({"width":330,"height":62,"tab":true}),
            Rect::new(2214, -10, 330, 62),
            &ds,
        );
        assert!(!fx.contains(&Effect::Save));
        // expand: back to free pos, clamped, saved
        let fx = s.resize(
            &json!({"width":380,"height":560}),
            Rect::new(2214, -10, 330, 62),
            &ds,
        );
        assert!(!s.tabbed);
        assert_eq!(
            &fx[2..],
            &[
                Effect::SetBounds(Rect::new(2156, 24, 380, 560)),
                Effect::Save
            ]
        );
    }

    #[test]
    fn resize_while_moving_keeps_position() {
        let ds = two();
        let mut s = ShellState {
            tabbed: true,
            dragging: true,
            moving: true,
            scale: 1.0,
            ..Default::default()
        };
        let fx = s.resize(
            &json!({"width":66,"height":300,"tab":true}),
            Rect::new(500, 400, 330, 62),
            &ds,
        );
        assert_eq!(
            fx.last(),
            Some(&Effect::SetBounds(Rect::new(500, 400, 66, 300)))
        );
        assert!(!fx.contains(&Effect::Save), "no save mid-drag");
    }

    #[test]
    fn drag_validation() {
        let mut s = ShellState::default();
        assert_eq!(
            s.drag(&json!({"dx":"NaN","dy":1}), Pos { x: 0, y: 0 }),
            None
        );
        assert!(!s.dragging);
        assert_eq!(s.drag(&json!({"dx":1e7,"dy":1}), Pos { x: 0, y: 0 }), None);
        assert_eq!(
            s.drag(
                &json!({"dx":2.5,"dy":-3,"x":"bad","y":4}),
                Pos { x: 10, y: 10 }
            ),
            Some(Pos { x: 13, y: 7 })
        );
        assert!(
            s.dragging && s.pointer.is_none(),
            "bad pointer does not cost the move"
        );
        s.drag(&json!({"dx":0,"dy":0,"x":100,"y":200}), Pos::default());
        assert_eq!(s.pointer, Some(Point { x: 100.0, y: 200.0 }));
        assert!(s.on_window_move());
        assert!(!s.on_window_move());
        s.on_move_idle();
        assert!(!s.moving);
    }

    #[test]
    fn drag_end_same_edge_snaps_to_stop() {
        let ds = two();
        let mut s = ShellState {
            tabbed: true,
            edge: Edge::Top,
            along: Along::End,
            tab_size: Some(Size {
                width: 330,
                height: 62,
            }),
            scale: 1.0,
            dragging: true,
            pointer: Some(Point { x: 1290.0, y: 20.0 }),
            ..Default::default()
        };
        let fx = s.drag_end(Rect::new(1100, 5, 330, 62), &ds);
        assert_eq!(s.along, Along::Center);
        assert!(s.tabbed, "drag-end never changes mode");
        assert_eq!(
            fx,
            vec![
                Effect::SetBounds(Rect::new(1125, -10, 330, 62)),
                Effect::Save
            ]
        );
        assert!(!s.dragging);
    }

    #[test]
    fn drag_end_new_edge_two_step() {
        let ds = two();
        let mut s = ShellState {
            tabbed: true,
            edge: Edge::Top,
            tab_size: Some(Size {
                width: 330,
                height: 62,
            }),
            scale: 1.0,
            dragging: true,
            pointer: Some(Point {
                x: 2550.0,
                y: 1400.0,
            }),
            ..Default::default()
        };
        let fx = s.drag_end(Rect::new(2300, 1350, 330, 62), &ds);
        assert_eq!(fx, vec![Effect::SendDock(Edge::Right), Effect::Save]);
        assert_eq!(
            s.drop_point,
            Some(Point {
                x: 2550.0,
                y: 1400.0
            })
        );
        // the reshaped size arrives: placed at the drop point's stop
        let fx = s.resize(
            &json!({"width":66,"height":300,"tab":true}),
            Rect::new(2300, 1350, 66, 300),
            &ds,
        );
        assert_eq!(s.along, Along::End);
        assert!(s.drop_point.is_none());
        assert_eq!(
            &fx[fx.len() - 2..],
            &[
                Effect::SetBounds(Rect::new(2560 - 66 + 10, 1552 - 300 - 16, 66, 300)),
                Effect::Save
            ]
        );
    }

    #[test]
    fn drag_end_untabbed_only_saves() {
        let mut s = ShellState {
            dragging: true,
            ..Default::default()
        };
        assert_eq!(
            s.drag_end(Rect::new(0, 0, 380, 560), &two()),
            vec![Effect::Save]
        );
    }

    #[test]
    fn free_widget_stays_inside_one_monitor() {
        let ds = two(); // A: 0..2560, work bottom 1552; B sits left of A
        let drop = |win: Rect, x: f64, y: f64| {
            let mut s = ShellState {
                dragging: true,
                pointer: Some(Point { x, y }),
                ..Default::default()
            };
            s.drag_end(win, &ds)
        };
        // hanging off the bottom right: pulled back, then saved
        assert_eq!(
            drop(Rect::new(2400, 1300, 380, 560), 2450.0, 1310.0),
            vec![
                Effect::SetBounds(Rect::new(2180, 1552 - 560, 380, 560)),
                Effect::Save
            ]
        );
        // straddling A|B with the cursor on B: goes fully onto B, not back to A
        let fx = drop(Rect::new(-100, 100, 380, 560), -50.0, 110.0);
        assert_eq!(
            fx[0],
            Effect::SetBounds(Rect::new(-380, 100, 380, 560)),
            "{fx:?}"
        );
        // same spot, cursor on A: goes fully onto A
        let fx = drop(Rect::new(-100, 100, 380, 560), 50.0, 110.0);
        assert_eq!(fx[0], Effect::SetBounds(Rect::new(0, 100, 380, 560)));

        // content grows near the bottom edge: moves up instead of spilling out
        let mut s = ShellState::default();
        let win = Rect::new(500, 1000, 380, 500);
        let grow = json!({"width":380,"height":900});
        assert_eq!(
            s.resize(&grow, win, &ds).last(),
            Some(&Effect::SetBounds(Rect::new(500, 1552 - 900, 380, 900)))
        );
        // taller than the monitor: the top stays reachable
        assert_eq!(
            s.resize(&json!({"width":380,"height":5000}), win, &ds)
                .last(),
            Some(&Effect::SetBounds(Rect::new(500, 0, 380, 5000)))
        );
        // mid-drag, or no display list (non-Windows stub): position untouched
        assert_eq!(
            s.resize(&grow, win, &[]).last(),
            Some(&Effect::SetBounds(Rect::new(500, 1000, 380, 900)))
        );
        s.dragging = true;
        assert_eq!(
            s.resize(&grow, win, &ds).last(),
            Some(&Effect::SetBounds(Rect::new(500, 1000, 380, 900)))
        );
        // just dropped (frost still hidden): the resize is already clamped
        s.dragging = false;
        s.moving = true;
        assert_eq!(
            s.resize(&grow, win, &ds).last(),
            Some(&Effect::SetBounds(Rect::new(500, 1552 - 900, 380, 900)))
        );
    }

    #[test]
    fn scale_message() {
        let mut s = ShellState {
            scale: 1.0,
            ..Default::default()
        };
        assert_eq!(s.set_scale(&json!("abc")), vec![]);
        assert_eq!(s.set_scale(&json!(1.75)), vec![Effect::Save]);
        assert_eq!(s.scale, 1.75);
        assert_eq!(
            s.set_scale(&json!(null)),
            vec![Effect::Save],
            "Number(null) is 0 in JS"
        );
        assert_eq!(s.scale, 0.0);
    }

    #[test]
    fn check_display_reports_once_per_change() {
        let ds = two();
        let mut s = ShellState::default();
        let r = s.check_display(Rect::new(100, 100, 380, 560), &ds).unwrap();
        assert_eq!(
            r,
            DisplayReport {
                id: "A".into(),
                width: 2560,
                height: 1552
            }
        );
        assert_eq!(s.check_display(Rect::new(200, 100, 380, 560), &ds), None);
        assert_eq!(
            s.check_display(Rect::new(-1000, 100, 380, 560), &ds)
                .map(|r| r.id),
            Some("B".into())
        );
        s.on_window_closed();
        assert!(
            s.check_display(Rect::new(-1000, 100, 380, 560), &ds)
                .is_some()
        );
    }

    #[test]
    fn relocate_rules() {
        let ds = two();
        let home_b = Home {
            id: json!("B"),
            label: "MONB".into(),
            x: -1500,
            y: 100,
        };
        // home display unplugged → displaced, clamped onto what is left
        let mut s = ShellState {
            home: Some(home_b.clone()),
            scale: 1.0,
            ..Default::default()
        };
        let win = Rect::new(-1500, 100, 380, 560);
        let fx = s.relocate("display-removed", win, false, &ds[..1]);
        assert!(s.displaced);
        assert_eq!(
            fx[0],
            Effect::Log(
                r#"[relocate] display-removed {"x":-1500,"y":100,"width":380,"height":560}"#.into()
            )
        );
        assert!(fx.contains(&Effect::SetBounds(Rect::new(0, 100, 380, 560))));
        assert_eq!(
            &fx[fx.len() - 3..],
            &[Effect::CheckDisplay, Effect::RepositionPanes, Effect::Save]
        );
        // it comes back → home again
        let fx = s.relocate("display-added", Rect::new(0, 100, 380, 560), true, &ds);
        assert!(!s.displaced);
        assert_eq!(fx[1], Effect::Restore);
        assert!(fx.contains(&Effect::SetBounds(Rect::new(-1500, 100, 380, 560))));
        // on screen with home present: nothing but the log line
        let fx = s.relocate(
            "display-metrics",
            Rect::new(-1500, 100, 380, 560),
            false,
            &ds,
        );
        assert_eq!(fx.len(), 1);
        // no home and off every display → pulled back
        let mut s = ShellState {
            scale: 1.0,
            ..Default::default()
        };
        let fx = s.relocate("resume", Rect::new(9000, 9000, 380, 560), false, &ds);
        assert!(fx.contains(&Effect::SetBounds(Rect::new(2180, 992, 380, 560))));
        // dragging: skipped entirely
        let mut s = ShellState {
            dragging: true,
            ..Default::default()
        };
        assert!(
            s.relocate("unlock", Rect::new(9000, 9000, 1, 1), false, &ds)
                .is_empty()
        );
    }

    #[test]
    fn relocate_tabbed_redocks_on_parked_display() {
        let ds = two();
        let home_b = Home {
            id: json!("B"),
            label: "MONB".into(),
            x: -1500,
            y: 100,
        };
        let mut s = ShellState {
            home: Some(home_b),
            tabbed: true,
            edge: Edge::Top,
            along: Along::Start,
            along_f: AlongF::START,
            free_pos: Some(Pos { x: -1500, y: 100 }),
            scale: 1.0,
            ..Default::default()
        };
        let fx = s.relocate(
            "display-removed",
            Rect::new(-1904, -10, 330, 62),
            false,
            &ds[..1],
        );
        assert!(fx.contains(&Effect::SetBounds(Rect::new(16, -10, 330, 62))));
        assert_eq!(s.free_pos, Some(Pos { x: 0, y: 100 }));
    }

    #[test]
    fn resize_mismatch_deadband() {
        assert_eq!(
            resize_mismatch(Rect::new(0, 0, 388, 560), 380, 560, false),
            None
        );
        assert_eq!(
            resize_mismatch(Rect::new(0, 0, 671, 560), 372, 560, true),
            Some("[resize] asked 372x560 (tab), window is 671x560".into())
        );
    }

    #[test]
    fn pane_rects() {
        assert_eq!(clean_pane_rects(&json!({"x":1})), None);
        let v = json!([{"id":"ip","x":1.2,"y":2,"w":100.4,"h":40}, {"x":"nan","y":0,"w":1,"h":1}, null, {"x":0,"y":0,"w":-1,"h":5}]);
        let r = clean_pane_rects(&v).unwrap();
        assert_eq!(
            r,
            vec![CardRect {
                x: 1.2,
                y: 2.0,
                w: 100.4,
                h: 40.0
            }]
        );
        assert!(usable_rect(&r[0]));
        assert!(!usable_rect(&CardRect {
            x: 0.0,
            y: 0.0,
            w: 0.4,
            h: 9.0
        }));
        assert_eq!(
            pane_bounds(Pos { x: 100, y: 50 }, 1.0, &r[0]),
            Rect::new(101, 52, 100, 40)
        );
        // 1.5x grid: 0.5 snaps to 2/3 → origin+0.667 rounds to +1
        let c = CardRect {
            x: 0.5,
            y: 0.0,
            w: 10.5,
            h: 0.1,
        };
        assert_eq!(
            pane_bounds(Pos { x: 0, y: 0 }, 1.5, &c),
            Rect::new(1, 0, 11, 1)
        );
        assert_eq!(pane_bounds(Pos { x: 0, y: 0 }, f64::NAN, &c).width, 11);
    }
}
